# Volume MIDI Control

Volume MIDI Control is a native Rust app for the Windows tray. It maps MIDI hardware to Windows master volume and mute, plus Play/Pause, Stop, Next Track, and Previous Track.

![Volume MIDI Control Settings showing MIDI input, mappings, and preferences](assets/settings.png)

## Download

Download the Windows x64 ZIP from [GitHub Releases](https://github.com/SoftKnee/VolumeMIDIControl-public/releases). Extract it to a folder where your user account can write, then run `VolumeMIDIControl.exe`.

## Build from source

On Windows, install stable Rust with the MSVC toolchain and Visual Studio Build Tools with **Desktop development with C++** and a Windows SDK. The SDK supplies the resource compiler used to embed the app icons and manifest.

```powershell
cargo build --release --locked
```

Run `target\release\VolumeMIDIControl.exe` or copy it to a folder where your user account can write. The app saves its settings beside the executable.

## Set up your controller

1. Connect your controller, open **Settings** from the tray icon menu, and choose your device under **MIDI Input**.
2. Click **Learn** beside the volume mapping and move your fader or turn your encoder. Choose **Absolute** for a control that sends its position, or **Relative** for an encoder that sends steps. In relative mode, select the format your encoder sends.
3. Click **Learn** beside any mute or playback action you want to assign and press the corresponding MIDI button.

## How it works

```text
MIDI controller → WinMM window message → Rust mapping → Windows Core Audio or Windows media session → OSD
```

### Win32 message loop

A single Win32 message loop receives MIDI input, Settings commands, tray events, and popup timers. The UI thread owns the windows, MIDI input handle, and Core Audio COM interfaces. It waits for Windows messages while idle. [Win32 application](src/windows_app.rs)

### MIDI input and mapping

The app enumerates MIDI input ports through WinMM and opens the selected port with `midiInOpen` using `CALLBACK_WINDOW`. WinMM sends `MM_MIM_DATA` messages containing a packed MIDI status byte and two data bytes. [WinMM input](src/windows_app.rs)

MIDI Learn records the message type, channel, and controller or note number. Matching input produces an absolute volume value, a signed relative volume adjustment, or a button action. Relative mode decodes the selected encoder format. Each button binding fires once per press. To assign a button, click **Learn** beside its action and press the MIDI button. [MIDI mapping](src/mapping.rs)

### Audio and on-screen display

For volume and mute actions, the app looks up the default playback device and reuses its cached `IAudioEndpointVolume` interface when the device ID matches. Relative adjustments read the current volume, add two percentage points per signed encoder step, and clamp the result to 0–100%. Mute toggles read the current Windows mute state before changing it.

Media actions target the current Windows media session through the System Media Transport Controls API, so compatible players can stay in the background. The popup shows the action when accepted, or reports that it is unavailable. Each player decides which commands it supports. For MPC-HC, enable **Send media commands directly to MPC-HC** in Preferences to use its native playback commands in the background. Next and Previous use MPC-HC’s next-file and previous-file commands. For volume and mute, it shows the state read back from Core Audio. The popup stays on top without taking keyboard focus. Each update resets the 1.2-second hide timer. The native Windows Font dialog configures the popup font. [Audio and popup](src/windows_app.rs) · [OSD font](src/osd_font.rs)

### Settings and startup

Device mappings and the OSD font are saved in `VolumeMIDIControl.settings.tsv` beside the executable. Settings writes use a temporary file followed by a rename. To move a configured copy, keep the executable and the TSV file together. [Settings storage](src/mapping.rs)

The **Start at Windows logon** checkbox creates or removes a Windows shortcut in the current user’s Startup folder. The shortcut launches the app in the tray. [Logon integration](src/startup.rs)

### Testing

The mapping module interprets packed MIDI messages independently of WinMM and Core Audio. Its unit tests can exercise encoder modes, absolute volume, button behavior, and portable media mappings without opening a MIDI port or changing system volume. Run the tests on Windows with `cargo test --locked`. GitHub Actions runs the same tests and builds the release executable. [Mapping tests](src/mapping.rs)

## License

This project is available under the [MIT License](LICENSE).
