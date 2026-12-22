use std::fmt::Write;
use std::mem::size_of;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DEFAULT_GUI_FONT, FONT_CHARSET, GetObjectW, GetStockObject, HFONT,
    LOGFONTW,
};
use windows::Win32::UI::Controls::Dialogs::{
    CF_INITTOLOGFONTSTRUCT, CF_SCREENFONTS, CHOOSEFONTW, ChooseFontW, CommDlgExtendedError,
};

#[derive(Clone)]
pub struct OsdFont {
    face: String,
    point_tenths: i32,
    weight: i32,
    italic: bool,
    charset: u8,
}

impl OsdFont {
    pub fn choose(owner: HWND, dpi: i32, current: Option<&Self>) -> Result<Option<Self>, u32> {
        unsafe {
            let mut font = current.map_or_else(default_logfont, |current| current.logfont(dpi));
            let mut dialog = CHOOSEFONTW {
                lStructSize: size_of::<CHOOSEFONTW>() as u32,
                hwndOwner: owner,
                lpLogFont: &mut font,
                Flags: CF_SCREENFONTS | CF_INITTOLOGFONTSTRUCT,
                ..Default::default()
            };
            if !ChooseFontW(&mut dialog).as_bool() {
                return match CommDlgExtendedError().0 {
                    0 => Ok(None),
                    error => Err(error),
                };
            }
            let length = font
                .lfFaceName
                .iter()
                .position(|&char| char == 0)
                .unwrap_or(font.lfFaceName.len());
            Ok(Some(Self {
                face: String::from_utf16_lossy(&font.lfFaceName[..length]),
                point_tenths: dialog.iPointSize.clamp(1, 10_000),
                weight: font.lfWeight,
                italic: font.lfItalic != 0,
                charset: font.lfCharSet.0,
            }))
        }
    }

    pub fn create(&self, dpi: i32) -> HFONT {
        unsafe { CreateFontIndirectW(&self.logfont(dpi)) }
    }

    fn logfont(&self, dpi: i32) -> LOGFONTW {
        let mut font = LOGFONTW {
            lfHeight: -((self.point_tenths * dpi + 360) / 720).max(1),
            lfWeight: self.weight,
            lfItalic: u8::from(self.italic),
            lfCharSet: FONT_CHARSET(self.charset),
            ..Default::default()
        };
        let capacity = font.lfFaceName.len() - 1;
        for (slot, unit) in font.lfFaceName[..capacity]
            .iter_mut()
            .zip(self.face.encode_utf16())
        {
            *slot = unit;
        }
        font
    }

    pub fn decode(
        face: &str,
        size: &str,
        weight: &str,
        italic: &str,
        charset: &str,
    ) -> Option<Self> {
        let point_tenths = size.parse().ok()?;
        (1..=10_000).contains(&point_tenths).then_some(())?;
        Some(Self {
            face: face.into(),
            point_tenths,
            weight: weight.parse().ok()?,
            italic: match italic {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            charset: charset.parse().ok()?,
        })
    }

    pub fn write_settings(&self, settings: &mut String) {
        let face = self.face.replace(['\t', '\r', '\n'], " ");
        let _ = writeln!(
            settings,
            "osd-font\t{face}\t{}\t{}\t{}\t{}",
            self.point_tenths,
            self.weight,
            u8::from(self.italic),
            self.charset,
        );
    }
}

fn default_logfont() -> LOGFONTW {
    let mut font = LOGFONTW::default();
    unsafe {
        GetObjectW(
            GetStockObject(DEFAULT_GUI_FONT),
            size_of::<LOGFONTW>() as i32,
            Some((&mut font as *mut LOGFONTW).cast()),
        );
    }
    font
}
