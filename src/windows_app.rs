use std::cell::RefCell;
use std::collections::BTreeMap;
use std::mem::size_of;
use std::ptr::null;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    COLOR_WINDOW, CreateFontIndirectW, DEFAULT_GUI_FONT, DeleteObject, GetDC, GetDeviceCaps,
    GetMonitorInfoW, GetStockObject, GetSysColorBrush, GetTextExtentPoint32W, HDC, HFONT, HGDIOBJ,
    LOGPIXELSX, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow, ReleaseDC, SelectObject,
    SetBkMode, TRANSPARENT,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    CALLBACK_WINDOW, HMIDIIN, IMMDeviceEnumerator, MIDIINCAPSW, MMDeviceEnumerator, eMultimedia,
    eRender, midiInClose, midiInGetDevCapsW, midiInGetErrorTextW, midiInGetNumDevs, midiInMessage,
    midiInOpen, midiInStart, midiInStop,
};
use windows::Win32::Media::Multimedia::{DRV_QUERYDEVICEINTERFACE, DRV_QUERYDEVICEINTERFACESIZE};
use windows::Win32::Media::{MM_MIM_CLOSE, MM_MIM_DATA};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, PCWSTR, Result, w};

use crate::mapping::{
    Action, Bindings, ButtonAction, ButtonStates, Config, Message, Target, VolumeMode,
};
use crate::{osd_font::OsdFont, startup};

const TITLE: PCWSTR = w!("Volume MIDI Control");
const SETTINGS_CLASS: PCWSTR = w!("VolumeMIDIControl.Settings");
const TRAY_MESSAGE: u32 = WM_APP + 1;
const MEDIA_RESULT: u32 = WM_APP + 2;
const OSD_TIMER: usize = 1;
const MIDI_TIMER: usize = 2;
const OSD_DURATION_MS: u32 = 1200;
const STATIC_CENTER: WINDOW_STYLE = WINDOW_STYLE(0x0001);
const STATIC_CENTER_IMAGE: WINDOW_STYLE = WINDOW_STYLE(0x0200);
const DEVICE: usize = 100;
const REFRESH: usize = 101;
const LEARN_VOLUME: usize = 102;
const CLEAR_VOLUME: usize = 103;
const LEARN_BUTTON: usize = 113;
const CLEAR_BUTTON: usize = LEARN_BUTTON + ButtonAction::ALL.len();
const LAST_LEARN_BUTTON: usize = CLEAR_BUTTON - 1;
const LAST_CLEAR_BUTTON: usize = CLEAR_BUTTON + ButtonAction::ALL.len() - 1;
const HIDE: usize = 106;
const OPEN: usize = 107;
const EXIT: usize = 108;
const VOLUME_MODE: usize = 109;
const ENCODER_FORMAT: usize = 110;
const START_AT_LOGON: usize = 111;
const OSD_FONT: usize = 112;
const TARGET_MPC_HC: usize = LAST_CLEAR_BUTTON + 1;
const CHECKED: usize = 1;
const VOLUME_PER_STEP: f32 = 0.02;
const APP_ICON: usize = 101;
const DARK_TRAY_ICON: usize = 102;
const LIGHT_TRAY_ICON: usize = 103;

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

pub fn run() {
    // All window handles, MIDI handles, and COM interfaces belong to this UI thread.
    unsafe {
        if let Err(error) = run_ui() {
            let text = wide(&error.to_string());
            MessageBoxW(None, PCWSTR(text.as_ptr()), TITLE, MB_OK | MB_ICONERROR);
        }
    }
}

unsafe fn run_ui() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = run_message_loop();
        CoUninitialize();
        result
    }
}

unsafe fn run_message_loop() -> Result<()> {
    unsafe {
        let at_logon = std::env::args_os()
            .skip(1)
            .any(|arg| arg == startup::LOGON_ARGUMENT);
        if let Ok(existing) = FindWindowW(SETTINGS_CLASS, None) {
            if !at_logon {
                PostMessageW(Some(existing), WM_COMMAND, WPARAM(OPEN), LPARAM(0))?;
            }
            return Ok(());
        }
        let _ = SetProcessDPIAware();
        let mut app = App::new()?;
        let show_settings = !at_logon && (app.config.selected.is_empty() || app.midi.is_none());
        let hwnd = app.hwnd;
        app.has_tray = Shell_NotifyIconW(NIM_ADD, &app.tray).as_bool();
        if show_settings || !app.has_tray {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        APP.with(|state| state.replace(Some(app)));
        let mut message = MSG::default();
        let result = loop {
            match GetMessageW(&mut message, None, 0, 0).0 {
                -1 => break Err(Error::from_thread()),
                0 => break Ok(()),
                _ => {
                    if !IsDialogMessageW(hwnd, &message).as_bool() {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            }
        };
        app = APP.with(|state| state.take()).expect("initialized app");
        drop(app);
        result
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if matches!(message, WM_CTLCOLORSTATIC | WM_CTLCOLORBTN) {
        unsafe {
            let control = HWND(lparam.0 as *mut _);
            if GetWindowLongW(control, GWL_STYLE) as u32 & WS_CHILD.0 != 0 {
                SetBkMode(HDC(wparam.0 as *mut _), TRANSPARENT);
                return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
            }
        }
    }
    if message == WM_COMMAND && wparam.0 == OSD_FONT {
        // The font dialog has its own message loop. Keep MIDI running while it is open.
        choose_osd_font(hwnd);
        return LRESULT(0);
    }
    if message == TRAY_MESSAGE && lparam.0 as u32 == WM_RBUTTONUP {
        // The native menu has a nested message loop, so open it outside the app-state borrow.
        unsafe { tray_menu(hwnd) };
        return LRESULT(0);
    }
    let handled = APP.try_with(|cell| {
        let Ok(mut state) = cell.try_borrow_mut() else {
            return false;
        };
        let Some(app) = state.as_mut() else {
            return false;
        };
        if hwnd != app.hwnd {
            return false;
        }
        unsafe { app.handle_message(message, wparam, lparam) }
    });
    if handled.unwrap_or(false) {
        LRESULT(0)
    } else {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
}

#[derive(PartialEq, Eq)]
struct Device {
    index: u32,
    label: String,
    id: String,
}

struct MidiInput(HMIDIIN);

impl MidiInput {
    fn open(hwnd: HWND, index: u32) -> std::result::Result<Self, String> {
        unsafe {
            let mut handle = HMIDIIN::default();
            let code = midiInOpen(
                &mut handle,
                index,
                Some(hwnd.0 as usize),
                None,
                CALLBACK_WINDOW,
            );
            if code != 0 {
                return Err(midi_error(code));
            }
            let input = Self(handle);
            let code = midiInStart(handle);
            if code != 0 {
                return Err(midi_error(code));
            }
            Ok(input)
        }
    }
}

impl Drop for MidiInput {
    fn drop(&mut self) {
        unsafe {
            midiInStop(self.0);
            midiInClose(self.0);
        }
    }
}

fn midi_error(code: u32) -> String {
    let mut buffer = [0; 160];
    if unsafe { midiInGetErrorTextW(code, &mut buffer) } == 0 {
        from_wide(&buffer)
    } else {
        format!("MIDI error {code}")
    }
}

fn devices() -> Vec<Device> {
    let mut devices = Vec::new();
    let mut name_counts = BTreeMap::new();
    let mut id_counts = BTreeMap::new();
    unsafe {
        for index in 0..midiInGetNumDevs() {
            let mut caps = MIDIINCAPSW::default();
            if midiInGetDevCapsW(index as usize, &mut caps, size_of::<MIDIINCAPSW>() as u32) != 0 {
                continue;
            }
            let (name_buffer, manufacturer, product) = (caps.szPname, caps.wMid, caps.wPid);
            let name = from_wide(&name_buffer);
            let ordinal = name_counts.entry(name.clone()).or_insert(0_u32);
            *ordinal += 1;
            let identity = device_interface(index).unwrap_or_else(|| {
                format!(
                    "port:{manufacturer}:{product}:{}",
                    name.replace(['\t', '\r', '\n'], " ")
                )
            });
            let occurrence = id_counts.entry(identity.clone()).or_insert(0_u32);
            *occurrence += 1;
            let id = format!("{identity}|{occurrence}");
            let label = if *ordinal == 1 {
                name
            } else {
                format!("{name} ({ordinal})")
            };
            devices.push(Device { index, label, id });
        }
    }
    devices
}

unsafe fn device_interface(index: u32) -> Option<String> {
    // WinMM intercepts these queries and interprets the handle argument as a device index.
    unsafe {
        let device = Some(HMIDIIN(index as usize as *mut _));
        let mut bytes = 0u32;
        if midiInMessage(
            device,
            DRV_QUERYDEVICEINTERFACESIZE,
            Some(&mut bytes as *mut u32 as usize),
            None,
        ) != 0
            || bytes == 0
            || !bytes.is_multiple_of(2)
        {
            return None;
        }
        let mut buffer = vec![0u16; bytes as usize / 2];
        if midiInMessage(
            device,
            DRV_QUERYDEVICEINTERFACE,
            Some(buffer.as_mut_ptr() as usize),
            Some(bytes as usize),
        ) != 0
        {
            return None;
        }
        let name = from_wide(&buffer);
        (!name.is_empty()).then_some(name)
    }
}

fn send_mpc_command(button: ButtonAction) -> &'static str {
    // MPC-HC's main window class and playback command IDs are defined upstream
    // in MPC-HC's source. Next/Previous use the file commands.
    let command = match button {
        ButtonAction::PlayPause => 889,
        ButtonAction::Stop => 890,
        ButtonAction::NextTrack => 920,
        ButtonAction::PreviousTrack => 919,
        ButtonAction::Mute => unreachable!("mute is handled through Core Audio"),
    };
    unsafe {
        let Ok(player) = FindWindowW(w!("MediaPlayerClassicW"), None) else {
            return "MPC-HC window not found";
        };
        if PostMessageW(Some(player), WM_COMMAND, WPARAM(command), LPARAM(0)).is_ok() {
            button.label()
        } else {
            "MPC-HC command unavailable"
        }
    }
}

fn start_media_worker(hwnd: HWND) -> std::io::Result<SyncSender<ButtonAction>> {
    let (sender, receiver) = sync_channel(16);
    let window = hwnd.0 as usize;
    thread::Builder::new()
        .name("media-controls".into())
        .spawn(move || {
            let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
            let mut manager = None;
            while let Ok(button) = receiver.recv() {
                if initialized && manager.is_none() {
                    manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                        .and_then(|request| request.join())
                        .ok();
                }
                let session = manager
                    .as_ref()
                    .and_then(|manager| manager.GetCurrentSession().ok());
                let result = if let Some(session) = session {
                    let request = match button {
                        ButtonAction::PlayPause => session.TryTogglePlayPauseAsync(),
                        ButtonAction::Stop => session.TryStopAsync(),
                        ButtonAction::NextTrack => session.TrySkipNextAsync(),
                        ButtonAction::PreviousTrack => session.TrySkipPreviousAsync(),
                        ButtonAction::Mute => continue,
                    };
                    isize::from(request.and_then(|request| request.join()).unwrap_or(false))
                } else if manager.is_some() {
                    -1
                } else {
                    0
                };
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(window as _)),
                        MEDIA_RESULT,
                        WPARAM(button as usize),
                        LPARAM(result),
                    );
                }
            }
            drop(manager);
            if initialized {
                unsafe { RoUninitialize() };
            }
        })?;
    Ok(sender)
}

struct App {
    hwnd: HWND,
    combo: HWND,
    status: HWND,
    volume_label: HWND,
    volume_mode: HWND,
    encoder_format: HWND,
    start_at_logon: HWND,
    target_mpc_hc: HWND,
    volume_learn: HWND,
    button_controls: [(HWND, HWND); ButtonAction::ALL.len()],
    osd: HWND,
    settings_font: HFONT,
    osd_font: HFONT,
    osd_size: SIZE,
    dpi: i32,
    tray: NOTIFYICONDATAW,
    tray_icons: [HICON; 2],
    has_tray: bool,
    taskbar_created: u32,
    enumerator: Option<IMMDeviceEnumerator>,
    endpoint: Option<(Vec<u16>, IAudioEndpointVolume)>,
    config: Config,
    devices: Vec<Device>,
    midi: Option<MidiInput>,
    learning: Option<Target>,
    buttons_held: ButtonStates,
    media_worker: Option<SyncSender<ButtonAction>>,
    hide_at: Option<Instant>,
    midi_status: String,
    config_error: Option<String>,
}

impl App {
    unsafe fn new() -> Result<Self> {
        unsafe {
            let module = GetModuleHandleW(None)?;
            let instance = HINSTANCE(module.0);
            let icon = LoadIconW(Some(instance), PCWSTR(APP_ICON as *const u16))?;
            let small_icon = load_small_icon(instance, APP_ICON)?;
            let tray_icons = [
                load_small_icon(instance, DARK_TRAY_ICON)?,
                load_small_icon(instance, LIGHT_TRAY_ICON)?,
            ];
            let cursor = LoadCursorW(None, IDC_ARROW)?;
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hIcon: icon,
                hIconSm: small_icon,
                hCursor: cursor,
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: SETTINGS_CLASS,
                ..Default::default()
            };
            if RegisterClassExW(&class) == 0 {
                return Err(Error::from_thread());
            }
            let dc = GetDC(None);
            let dpi = GetDeviceCaps(Some(dc), LOGPIXELSX).max(96);
            ReleaseDC(None, dc);
            let px = |value| scale(value, dpi);
            let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
            let mut bounds = RECT {
                right: px(456),
                bottom: px(510),
                ..Default::default()
            };
            AdjustWindowRectEx(&mut bounds, style, false, WINDOW_EX_STYLE(0))?;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                SETTINGS_CLASS,
                TITLE,
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                None,
                None,
                Some(instance),
                None,
            )?;
            let settings_font = settings_message_font();
            let control_font = if settings_font.0.is_null() {
                GetStockObject(DEFAULT_GUI_FONT)
            } else {
                HGDIOBJ(settings_font.0)
            };
            let child = |class, label, style, id, rect: [i32; 4]| {
                let handle = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    label,
                    WS_CHILD | WS_VISIBLE | style,
                    px(rect[0]),
                    px(rect[1]),
                    px(rect[2]),
                    px(rect[3]),
                    Some(hwnd),
                    Some(HMENU(id as *mut _)),
                    Some(instance),
                    None,
                )?;
                set_font(handle, control_font);
                Ok::<_, Error>(handle)
            };
            let label = |text, rect| child(w!("STATIC"), text, WINDOW_STYLE(0), 0, rect);
            let button = |text, id, rect| child(w!("BUTTON"), text, WS_TABSTOP, id, rect);
            let group = |text, top, height| {
                child(
                    w!("BUTTON"),
                    text,
                    WS_GROUP | WINDOW_STYLE(BS_GROUPBOX as u32),
                    0,
                    [16, top, 424, height],
                )
            };
            let dropdown = |id, rect| {
                child(
                    w!("COMBOBOX"),
                    w!(""),
                    WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                    id,
                    rect,
                )
            };

            group(w!("MIDI Input"), 12, 63)?;
            let combo = dropdown(DEVICE, [28, 36, 307, 180])?;
            button(w!("Refresh"), REFRESH, [345, 34, 83, 27])?;

            group(w!("Mappings"), 83, 262)?;
            label(w!("Master Volume"), [28, 112, 110, 20])?;
            let volume_label = label(w!(""), [142, 112, 114, 20])?;
            let volume_learn = button(w!("Learn"), LEARN_VOLUME, [264, 107, 71, 27])?;
            button(w!("Clear"), CLEAR_VOLUME, [345, 107, 83, 27])?;
            label(w!("Volume mode"), [28, 147, 110, 20])?;
            let volume_mode = dropdown(VOLUME_MODE, [142, 144, 84, 100])?;
            combo_add(volume_mode, "Relative");
            combo_add(volume_mode, "Absolute");
            let encoder_format = dropdown(ENCODER_FORMAT, [234, 144, 194, 135])?;
            for (_, label, _) in VolumeMode::ENCODER_OPTIONS {
                combo_add(encoder_format, label);
            }
            let mut button_controls = [(HWND::default(), HWND::default()); ButtonAction::ALL.len()];
            for (index, action) in ButtonAction::ALL.into_iter().enumerate() {
                let top = 177 + index as i32 * 32;
                let name = wide(action.label());
                label(PCWSTR(name.as_ptr()), [28, top + 5, 110, 20])?;
                let binding = label(w!(""), [142, top + 5, 114, 20])?;
                let learn = button(w!("Learn"), LEARN_BUTTON + index, [264, top, 71, 27])?;
                button(w!("Clear"), CLEAR_BUTTON + index, [345, top, 83, 27])?;
                button_controls[index] = (binding, learn);
            }

            group(w!("Preferences"), 353, 94)?;
            let start_at_logon = child(
                w!("BUTTON"),
                w!("Start at Windows logon"),
                WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                START_AT_LOGON,
                [28, 376, 230, 27],
            )?;
            button(w!("OSD Font…"), OSD_FONT, [318, 376, 110, 27])?;

            let target_mpc_hc = child(
                w!("BUTTON"),
                w!("Send media commands directly to MPC-HC"),
                WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                TARGET_MPC_HC,
                [28, 408, 400, 27],
            )?;
            let status = label(w!(""), [16, 461, 328, 40])?;
            button(w!("Hide"), HIDE, [357, 459, 83, 27])?;

            let osd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
                w!("STATIC"),
                w!(""),
                WS_POPUP | WS_BORDER | STATIC_CENTER | STATIC_CENTER_IMAGE,
                0,
                0,
                0,
                0,
                Some(hwnd),
                None,
                Some(instance),
                None,
            )?;
            set_font(osd, GetStockObject(DEFAULT_GUI_FONT));

            let mut tray = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: TRAY_MESSAGE,
                hIcon: tray_icons[usize::from(light_taskbar())],
                ..Default::default()
            };
            let tooltip = wide("Volume MIDI Control");
            tray.szTip[..tooltip.len()].copy_from_slice(&tooltip);
            let (config, config_error) = match Config::load() {
                Ok(config) => (config, None),
                Err(error) => (
                    Config::default(),
                    Some(format!("Couldn't read settings. {error}")),
                ),
            };
            let mut app = Self {
                hwnd,
                combo,
                status,
                volume_label,
                volume_mode,
                encoder_format,
                start_at_logon,
                target_mpc_hc,
                volume_learn,
                button_controls,
                osd,
                settings_font,
                osd_font: HFONT::default(),
                osd_size: SIZE {
                    cx: px(218),
                    cy: px(42),
                },
                dpi,
                tray,
                tray_icons,
                has_tray: false,
                taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                enumerator: CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok(),
                endpoint: None,
                config,
                devices: Vec::new(),
                midi: None,
                learning: None,
                buttons_held: ButtonStates::default(),
                media_worker: None,
                hide_at: None,
                midi_status: String::new(),
                config_error,
            };
            app.refresh(true);
            app.refresh_startup_checkbox();
            if let Some(font) = &app.config.osd_font {
                let font = font.create(app.dpi);
                app.set_osd_font(font);
            }
            Ok(app)
        }
    }

    unsafe fn handle_message(&mut self, message: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
        unsafe {
            match message {
                WM_COMMAND => {
                    let id = wparam.0 & 0xffff;
                    if !matches!(id, DEVICE | VOLUME_MODE | ENCODER_FORMAT)
                        || (wparam.0 >> 16) as u32 == CBN_SELCHANGE
                    {
                        self.command(id);
                    }
                }
                MEDIA_RESULT => {
                    if let Some(button) = ButtonAction::ALL.get(wparam.0) {
                        self.show_osd(match lparam.0 {
                            1 => button.label(),
                            -1 => "No media session",
                            _ => "Media action unavailable",
                        });
                    }
                }
                WM_CLOSE => {
                    self.hide_settings();
                }
                WM_DESTROY => PostQuitMessage(0),
                WM_DEVICECHANGE => {
                    SetTimer(Some(self.hwnd), MIDI_TIMER, 300, None);
                    return false;
                }
                MM_MIM_DATA => {
                    if self
                        .midi
                        .as_ref()
                        .is_some_and(|input| input.0.0 as usize == wparam.0)
                        && let Some(message) = Message::decode(lparam.0 as u32)
                    {
                        self.input(message);
                    }
                }
                MM_MIM_CLOSE => {
                    if self
                        .midi
                        .as_ref()
                        .is_some_and(|input| input.0.0 as usize == wparam.0)
                    {
                        self.close_midi();
                        self.refresh(true);
                    }
                }
                WM_TIMER if wparam.0 == MIDI_TIMER => self.refresh(false),
                WM_TIMER if wparam.0 == OSD_TIMER => {
                    if self
                        .hide_at
                        .is_some_and(|deadline| Instant::now() >= deadline)
                    {
                        let _ = ShowWindow(self.osd, SW_HIDE);
                        let _ = KillTimer(Some(self.hwnd), OSD_TIMER);
                        self.hide_at = None;
                    }
                }
                TRAY_MESSAGE if lparam.0 as u32 == WM_LBUTTONUP => self.command(OPEN),
                WM_SETTINGCHANGE | WM_THEMECHANGED => {
                    let icon = self.tray_icons[usize::from(light_taskbar())];
                    if self.tray.hIcon != icon {
                        self.tray.hIcon = icon;
                        if self.has_tray {
                            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.tray);
                        }
                    }
                    return false;
                }
                _ if message == self.taskbar_created => {
                    self.tray.hIcon = self.tray_icons[usize::from(light_taskbar())];
                    self.has_tray = Shell_NotifyIconW(NIM_ADD, &self.tray).as_bool();
                    if !self.has_tray {
                        let _ = ShowWindow(self.hwnd, SW_SHOW);
                    }
                }
                _ => return false,
            }
            true
        }
    }

    unsafe fn command(&mut self, id: usize) {
        unsafe {
            match id {
                DEVICE => {
                    let row = SendMessageW(self.combo, CB_GETCURSEL, None, None).0;
                    self.config.selected = self
                        .devices
                        .get((row - 1) as usize)
                        .map(|device| device.id.clone())
                        .unwrap_or_default();
                    self.learning = None;
                    self.save();
                    self.refresh(true);
                }
                REFRESH => self.refresh(true),
                VOLUME_MODE | ENCODER_FORMAT => {
                    if !self.config.selected.is_empty() {
                        let absolute =
                            SendMessageW(self.volume_mode, CB_GETCURSEL, None, None).0 == 1;
                        let format = SendMessageW(self.encoder_format, CB_GETCURSEL, None, None).0;
                        let mode = if absolute {
                            VolumeMode::Absolute
                        } else {
                            VolumeMode::ENCODER_OPTIONS
                                .get(format as usize)
                                .map(|&(mode, _, _)| mode)
                                .unwrap_or_default()
                        };
                        self.config
                            .mappings
                            .entry(self.config.selected.clone())
                            .or_default()
                            .volume_mode = mode;
                        self.save();
                    }
                    self.update_ui();
                }
                LEARN_VOLUME => self.learn(Target::Volume),
                LEARN_BUTTON..=LAST_LEARN_BUTTON => {
                    self.learn(Target::Button(ButtonAction::ALL[id - LEARN_BUTTON]));
                }
                CLEAR_VOLUME => self.clear(Target::Volume),
                CLEAR_BUTTON..=LAST_CLEAR_BUTTON => {
                    self.clear(Target::Button(ButtonAction::ALL[id - CLEAR_BUTTON]));
                }
                TARGET_MPC_HC => {
                    self.config.target_mpc_hc =
                        SendMessageW(self.target_mpc_hc, BM_GETCHECK, None, None).0
                            == CHECKED as isize;
                    self.save();
                    self.update_ui();
                }
                START_AT_LOGON => {
                    let checked = SendMessageW(self.start_at_logon, BM_GETCHECK, None, None).0
                        == CHECKED as isize;
                    if let Err(error) = startup::set_enabled(checked) {
                        self.refresh_startup_checkbox();
                        set_text(
                            self.status,
                            &format!("Couldn't update Windows Startup. {error}"),
                        );
                    }
                }
                OPEN => {
                    self.refresh_startup_checkbox();
                    let _ = ShowWindow(self.hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(self.hwnd);
                }
                HIDE => self.hide_settings(),
                EXIT => PostQuitMessage(0),
                _ => {}
            }
        }
    }

    fn refresh_startup_checkbox(&self) {
        match startup::enabled() {
            Ok(enabled) => unsafe {
                SendMessageW(
                    self.start_at_logon,
                    BM_SETCHECK,
                    Some(WPARAM(usize::from(enabled))),
                    None,
                );
            },
            Err(error) => set_text(
                self.status,
                &format!("Couldn't read Windows Startup. {error}"),
            ),
        }
    }

    unsafe fn hide_settings(&mut self) {
        if !self.has_tray {
            unsafe { PostQuitMessage(0) };
            return;
        }
        self.learning = None;
        self.update_ui();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn close_midi(&mut self) {
        self.midi.take();
        self.buttons_held = ButtonStates::default();
        // Discard queued input and close messages from the old handle before WinMM can reuse it.
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(
                &mut message,
                Some(self.hwnd),
                MM_MIM_CLOSE,
                MM_MIM_DATA,
                PM_REMOVE,
            )
            .as_bool()
            {}
        }
    }

    fn refresh(&mut self, force_reopen: bool) {
        let available = devices();
        let changed = available != self.devices;
        if force_reopen || changed {
            self.close_midi();
        }
        self.devices = available;
        unsafe {
            if force_reopen || changed {
                SendMessageW(self.combo, CB_RESETCONTENT, None, None);
                combo_add(self.combo, "Select a MIDI input");
                let mut selected = 0;
                for (index, device) in self.devices.iter().enumerate() {
                    combo_add(self.combo, &device.label);
                    if device.id == self.config.selected {
                        selected = index + 1;
                    }
                }
                if selected == 0 && !self.config.selected.is_empty() {
                    combo_add(self.combo, "Saved input (disconnected)");
                    selected = self.devices.len() + 1;
                }
                SendMessageW(self.combo, CB_SETCURSEL, Some(WPARAM(selected)), None);
            }

            let _ = KillTimer(Some(self.hwnd), MIDI_TIMER);
            if self.config.selected.is_empty() {
                self.midi_status = "Choose a MIDI input to begin.".into();
            } else if let Some(device) = self
                .devices
                .iter()
                .find(|device| device.id == self.config.selected)
            {
                if self.midi.is_none() {
                    match MidiInput::open(self.hwnd, device.index) {
                        Ok(input) => self.midi = Some(input),
                        Err(error) => {
                            self.midi_status = format!("Couldn't open MIDI input. {error}")
                        }
                    }
                }
                if self.midi.is_some() {
                    self.midi_status = format!("Listening to {}.", device.label);
                }
            } else {
                self.midi_status = "Saved MIDI input is disconnected.".into();
            }
            if self.midi.is_none() && !self.config.selected.is_empty() {
                SetTimer(Some(self.hwnd), MIDI_TIMER, 2000, None);
            }
        }
        if self.midi.is_none() {
            self.learning = None;
        }
        self.update_ui();
    }

    fn bindings(&self) -> Bindings {
        self.config
            .mappings
            .get(&self.config.selected)
            .copied()
            .unwrap_or_default()
    }

    fn save(&mut self) {
        self.config_error = self
            .config
            .save()
            .err()
            .map(|error| format!("Couldn't save settings. {error}"));
    }

    fn learn(&mut self, target: Target) {
        if self.midi.is_none() {
            return;
        }
        self.learning = if self.learning == Some(target) {
            None
        } else {
            Some(target)
        };
        self.update_ui();
    }

    fn clear(&mut self, target: Target) {
        if let Some(bindings) = self.config.mappings.get_mut(&self.config.selected) {
            bindings.clear(target);
            if let Target::Button(button) = target {
                self.buttons_held[button as usize] = false;
            }
            self.save();
        }
        self.learning = None;
        self.update_ui();
    }

    fn update_ui(&self) {
        let bindings = self.bindings();
        unsafe {
            SendMessageW(
                self.target_mpc_hc,
                BM_SETCHECK,
                Some(WPARAM(usize::from(self.config.target_mpc_hc))),
                None,
            );
            let absolute = bindings.volume_mode == VolumeMode::Absolute;
            SendMessageW(
                self.volume_mode,
                CB_SETCURSEL,
                Some(WPARAM(usize::from(absolute))),
                None,
            );
            if let Some(row) = VolumeMode::ENCODER_OPTIONS
                .iter()
                .position(|(mode, _, _)| *mode == bindings.volume_mode)
            {
                SendMessageW(self.encoder_format, CB_SETCURSEL, Some(WPARAM(row)), None);
            }
            let _ = ShowWindow(
                self.encoder_format,
                if absolute { SW_HIDE } else { SW_SHOWNA },
            );
        }
        let label = |binding: Option<crate::mapping::Binding>| {
            binding
                .map(|value| value.label())
                .unwrap_or_else(|| "Unassigned".into())
        };
        set_text(self.volume_label, &label(bindings.volume));
        set_text(
            self.volume_learn,
            if self.learning == Some(Target::Volume) {
                "Cancel"
            } else {
                "Learn"
            },
        );
        for (index, &(binding, learn)) in self.button_controls.iter().enumerate() {
            set_text(binding, &label(bindings.buttons[index]));
            let target = Target::Button(ButtonAction::ALL[index]);
            set_text(
                learn,
                if self.learning == Some(target) {
                    "Cancel"
                } else {
                    "Learn"
                },
            );
        }
        let status = match self.learning {
            Some(Target::Volume) => "Turn the MIDI knob or move the fader.",
            Some(Target::Button(_)) => "Press a momentary MIDI button.",
            None => self.config_error.as_deref().unwrap_or(&self.midi_status),
        };
        set_text(self.status, status);
    }

    fn input(&mut self, input: Message) {
        let mut bindings = self.bindings();
        if let Some(target) = self.learning {
            bindings.action(input, &mut self.buttons_held);
            match bindings.learn(target, input) {
                Ok(true) => {
                    self.config
                        .mappings
                        .insert(self.config.selected.clone(), bindings);
                    self.learning = None;
                    if let Target::Button(button) = target {
                        self.buttons_held[button as usize] = true;
                    }
                    self.save();
                    self.update_ui();
                }
                Ok(false) => {}
                Err(error) => set_text(self.status, error),
            }
            return;
        }
        let Some(action) = bindings.action(input, &mut self.buttons_held) else {
            return;
        };
        if let Action::Button(button) = action
            && button != ButtonAction::Mute
        {
            if self.config.target_mpc_hc {
                self.show_osd(send_mpc_command(button));
                return;
            }
            if self.media_worker.is_none() {
                self.media_worker = start_media_worker(self.hwnd).ok();
            }
            match self
                .media_worker
                .as_ref()
                .map(|worker| worker.try_send(button))
            {
                Some(Ok(())) => {}
                Some(Err(TrySendError::Full(_))) => self.show_osd("Media controls busy"),
                Some(Err(TrySendError::Disconnected(_))) | None => {
                    self.media_worker = None;
                    self.show_osd("Media action unavailable");
                }
            }
            return;
        }
        match self.apply_audio(action) {
            Ok((volume, muted)) => {
                let percent = (volume * 100.0).round() as u32;
                let label = if muted {
                    format!("Muted  ·  {percent}%")
                } else {
                    format!("Master Volume  ·  {percent}%")
                };
                self.show_osd(&label);
            }
            Err(_) => {
                self.endpoint = None;
                self.show_osd("Windows audio unavailable");
            }
        }
    }

    fn apply_audio(&mut self, action: Action) -> Result<(f32, bool)> {
        unsafe {
            if self.enumerator.is_none() {
                self.enumerator = Some(CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?);
            }
            let enumerator = self.enumerator.as_ref().expect("initialized enumerator");
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let id = device.GetId()?;
            let change = {
                let id = id.as_wide();
                self.endpoint
                    .as_ref()
                    .is_none_or(|(current, _)| current != id)
                    .then(|| id.to_vec())
            };
            CoTaskMemFree(Some(id.0.cast()));
            if let Some(id) = change {
                self.endpoint = Some((id, device.Activate(CLSCTX_ALL, None)?));
            }
            let (_, endpoint) = self.endpoint.as_ref().expect("activated endpoint");
            match action {
                Action::Volume(volume) => endpoint.SetMasterVolumeLevelScalar(volume, null())?,
                Action::AdjustVolume(steps) => {
                    let current = endpoint.GetMasterVolumeLevelScalar()?;
                    let volume = (current + f32::from(steps) * VOLUME_PER_STEP).clamp(0.0, 1.0);
                    endpoint.SetMasterVolumeLevelScalar(volume, null())?;
                }
                Action::Button(ButtonAction::Mute) => {
                    endpoint.SetMute(!endpoint.GetMute()?.as_bool(), null())?
                }
                Action::Button(_) => unreachable!("media actions are handled before audio"),
            }
            Ok((
                endpoint.GetMasterVolumeLevelScalar()?,
                endpoint.GetMute()?.as_bool(),
            ))
        }
    }

    fn show_osd(&mut self, text: &str) {
        unsafe {
            set_text(self.osd, text);
            if self.hide_at.is_none() {
                let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                    return;
                }
                let area = info.rcWork;
                let width = self.osd_size.cx.min(area.right - area.left);
                let height = self.osd_size.cy.min(area.bottom - area.top);
                let x = area.left + (area.right - area.left - width) / 2;
                let y = (area.bottom - height - scale(24, self.dpi)).max(area.top);
                let _ = SetWindowPos(
                    self.osd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            self.hide_at = Some(Instant::now() + Duration::from_millis(u64::from(OSD_DURATION_MS)));
            SetTimer(Some(self.hwnd), OSD_TIMER, OSD_DURATION_MS, None);
        }
    }

    fn set_osd_font(&mut self, font: HFONT) {
        if font.0.is_null() {
            return;
        }
        unsafe {
            let handle = HGDIOBJ(font.0);
            SendMessageW(
                self.osd,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            let previous = std::mem::replace(&mut self.osd_font, font);
            if !previous.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(previous.0));
            }
            let dc = GetDC(Some(self.osd));
            let old = SelectObject(dc, handle);
            let mut size = SIZE::default();
            for label in [
                "Master Volume  ·  100%",
                "Windows audio unavailable",
                "Media action unavailable",
                "MPC-HC command unavailable",
                "MPC-HC window not found",
            ] {
                let mut extent = SIZE::default();
                let text: Vec<_> = label.encode_utf16().collect();
                let _ = GetTextExtentPoint32W(dc, &text, &mut extent);
                size.cx = size.cx.max(extent.cx);
                size.cy = size.cy.max(extent.cy);
            }
            SelectObject(dc, old);
            ReleaseDC(Some(self.osd), dc);
            self.osd_size.cx = (size.cx + scale(34, self.dpi)).max(scale(218, self.dpi));
            self.osd_size.cy = (size.cy + scale(20, self.dpi)).max(scale(42, self.dpi));
        }
    }
}

fn choose_osd_font(hwnd: HWND) {
    let settings = APP.with(|cell| {
        let state = cell.try_borrow().ok()?;
        let app = state.as_ref().filter(|app| app.hwnd == hwnd)?;
        Some((app.dpi, app.config.osd_font.clone()))
    });
    let Some((dpi, current)) = settings else {
        return;
    };
    let chosen = OsdFont::choose(hwnd, dpi, current.as_ref());
    APP.with(|cell| {
        let mut state = cell.borrow_mut();
        let Some(app) = state.as_mut() else { return };
        match chosen {
            Ok(Some(font)) => {
                let handle = font.create(dpi);
                if handle.0.is_null() {
                    set_text(app.status, "Couldn't load the selected OSD font.");
                    return;
                }
                app.set_osd_font(handle);
                app.config.osd_font = Some(font);
                app.save();
                app.update_ui();
                app.hide_at = None;
                app.show_osd("OSD font preview");
            }
            Ok(None) => {}
            Err(error) => set_text(
                app.status,
                &format!("Couldn't open the Windows Font dialog ({error:#x})."),
            ),
        }
    });
}

unsafe fn tray_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, OPEN, w!("Settings"));
        let _ = AppendMenuW(menu, MF_STRING, EXIT, w!("Exit"));
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            hwnd,
            None,
        )
        .0;
        if command != 0 {
            let _ = PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(command as usize), LPARAM(0));
        }
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.close_midi();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray);
            let _ = DestroyWindow(self.osd);
            if !self.osd_font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.osd_font.0));
            }
            let _ = DestroyWindow(self.hwnd);
            if !self.settings_font.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(self.settings_font.0));
            }
        }
    }
}

fn scale(value: i32, dpi: i32) -> i32 {
    (value * dpi + 48) / 96
}

fn load_small_icon(instance: HINSTANCE, resource: usize) -> Result<HICON> {
    unsafe {
        LoadImageW(
            Some(instance),
            PCWSTR(resource as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        )
        .map(|handle| HICON(handle.0))
    }
}

fn light_taskbar() -> bool {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
        .is_ok()
            && value != 0
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn from_wide(text: &[u16]) -> String {
    let length = text
        .iter()
        .position(|&value| value == 0)
        .unwrap_or(text.len());
    String::from_utf16_lossy(&text[..length])
}

fn set_text(hwnd: HWND, text: &str) {
    let text = wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(text.as_ptr()));
    }
}

fn settings_message_font() -> HFONT {
    let size = size_of::<NONCLIENTMETRICSW>() as u32;
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: size,
        ..Default::default()
    };
    unsafe {
        if SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            size,
            Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            CreateFontIndirectW(&metrics.lfMessageFont)
        } else {
            HFONT::default()
        }
    }
}

unsafe fn set_font(hwnd: HWND, font: HGDIOBJ) {
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
}

unsafe fn combo_add(hwnd: HWND, text: &str) {
    let text = wide(text);
    unsafe {
        SendMessageW(
            hwnd,
            CB_ADDSTRING,
            None,
            Some(LPARAM(text.as_ptr() as isize)),
        );
    }
}
