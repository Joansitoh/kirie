//! Light / dark palettes in the spirit of Windows 11 Fluent design, plus system queries.

use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD,
};

use crate::raster::Color;
use crate::win::wide;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

/// Colours used by every Kirie surface.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    /// Opaque window background (used when Mica is not available).
    pub window: Color,
    /// Area behind the image in the editor.
    pub canvas: Color,
    /// Flyouts, menus, toolbar pills, toasts.
    pub flyout: Color,
    pub flyout_border: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub text_disabled: Color,
    pub hover: Color,
    pub pressed: Color,
    pub selected: Color,
    pub divider: Color,
    pub control: Color,
    pub control_border: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub danger: Color,
}

impl Palette {
    pub fn new(dark: bool, accent: Color) -> Self {
        if dark {
            Palette {
                dark,
                window: Color::hex(0x202020),
                canvas: Color::hex(0x1A1A1A),
                flyout: Color::hex(0x2C2C2C),
                flyout_border: Color::argb(0x33, 0x00, 0x00, 0x00).mix(Color::hex(0x3F3F3F), 0.7),
                text: Color::hex(0xFFFFFF),
                text_secondary: Color::hex(0xC5C5C5),
                text_disabled: Color::hex(0x5D5D5D),
                hover: Color::argb(0x10, 0xFF, 0xFF, 0xFF),
                pressed: Color::argb(0x0A, 0xFF, 0xFF, 0xFF),
                selected: Color::argb(0x1A, 0xFF, 0xFF, 0xFF),
                divider: Color::argb(0x18, 0xFF, 0xFF, 0xFF),
                control: Color::argb(0x10, 0xFF, 0xFF, 0xFF),
                control_border: Color::argb(0x20, 0xFF, 0xFF, 0xFF),
                accent,
                on_accent: if accent.luma() > 0.55 { Color::BLACK } else { Color::WHITE },
                danger: Color::hex(0xFF99A4),
            }
        } else {
            Palette {
                dark,
                window: Color::hex(0xF3F3F3),
                canvas: Color::hex(0xE9E9E9),
                flyout: Color::hex(0xF9F9F9),
                flyout_border: Color::hex(0xE0E0E0),
                text: Color::hex(0x1A1A1A),
                text_secondary: Color::hex(0x5F5F5F),
                text_disabled: Color::hex(0xA0A0A0),
                hover: Color::argb(0x0A, 0x00, 0x00, 0x00),
                pressed: Color::argb(0x06, 0x00, 0x00, 0x00),
                selected: Color::argb(0x12, 0x00, 0x00, 0x00),
                divider: Color::argb(0x14, 0x00, 0x00, 0x00),
                control: Color::argb(0xB3, 0xFF, 0xFF, 0xFF),
                control_border: Color::argb(0x26, 0x00, 0x00, 0x00),
                accent,
                on_accent: if accent.luma() > 0.55 { Color::BLACK } else { Color::WHITE },
                danger: Color::hex(0xC42B1C),
            }
        }
    }

    /// Palette for a theme mode, resolving `System` and the system accent colour.
    pub fn resolve(mode: ThemeMode) -> Self {
        let dark = match mode {
            ThemeMode::System => system_dark(),
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        };
        Palette::new(dark, system_accent(dark))
    }
}

/// Palette for the theme selected in the current settings.
pub fn current_palette() -> Palette {
    Palette::resolve(crate::settings::current().theme)
}

fn reg_dword(subkey: &str, value: &str) -> Option<u32> {
    let (k, v) = (wide(subkey), wide(value));
    let mut data: u32 = 0;
    let mut size: u32 = 4;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut data as *mut u32 as *mut c_void,
            &mut size,
        )
    };
    (r == 0).then_some(data)
}

/// `true` when apps should use the dark theme.
pub fn system_dark() -> bool {
    reg_dword(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme")
        .map(|v| v == 0)
        .unwrap_or(false)
}

/// System accent colour, using the lighter/darker shade Windows 11 picks for each theme.
pub fn system_accent(dark: bool) -> Color {
    let k = wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent");
    let v = wide("AccentPalette");
    let mut data = [0u8; 32];
    let mut size: u32 = 32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            data.as_mut_ptr() as *mut c_void,
            &mut size,
        )
    };
    if r == 0 && size >= 32 {
        // 8 RGBA entries: light3, light2, light1, base, dark1, dark2, dark3, unused.
        let i = (if dark { 1 } else { 4 }) * 4;
        return Color::rgb(data[i], data[i + 1], data[i + 2]);
    }
    if dark {
        Color::hex(0x60CDFF)
    } else {
        Color::hex(0x005FB8)
    }
}
