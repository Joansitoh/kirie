//! Keyboard shortcuts as data: a set of modifiers plus one key, how they are written in the
//! settings file ("Win+Shift+S") and shown to the user (key caps), and the bridge the settings
//! page uses to record a new combination through the application's keyboard hook.

use std::cell::Cell;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyNameTextW, MapVirtualKeyW, MAPVK_VK_TO_VSC};
use windows_sys::Win32::UI::WindowsAndMessaging::WM_APP;

use crate::i18n::{lang, Lang};

/// Modifier bits, equal to the Win32 `MOD_*` values used by `RegisterHotKey`.
pub const ALT: u8 = 0x1;
pub const CTRL: u8 = 0x2;
pub const SHIFT: u8 = 0x4;
pub const WIN: u8 = 0x8;

const VK_BACK: u16 = 0x08;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_PAUSE: u16 = 0x13;
const VK_ESCAPE: u16 = 0x1B;
const VK_SPACE: u16 = 0x20;
const VK_PRIOR: u16 = 0x21;
const VK_NEXT: u16 = 0x22;
const VK_END: u16 = 0x23;
const VK_HOME: u16 = 0x24;
const VK_LEFT: u16 = 0x25;
const VK_UP: u16 = 0x26;
const VK_RIGHT: u16 = 0x27;
const VK_DOWN: u16 = 0x28;
pub const VK_SNAPSHOT: u16 = 0x2C;
const VK_INSERT: u16 = 0x2D;
const VK_DELETE: u16 = 0x2E;
const VK_NUMPAD0: u16 = 0x60;
const VK_F1: u16 = 0x70;
const VK_F24: u16 = 0x87;

/// Posted by the keyboard hook to the window recording a shortcut: `wParam` = virtual key,
/// `lParam` = modifier bits.
pub const WM_KEY_CAPTURED: u32 = WM_APP + 60;

/// A global shortcut. `vk == 0` means "no shortcut".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Hotkey {
    pub mods: u8,
    pub vk: u16,
}

/// `true` for Shift, Ctrl, Alt and Win (either side), which never form a shortcut alone.
pub fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// Keys that may be used without a modifier.
fn standalone(vk: u16) -> bool {
    vk == VK_SNAPSHOT || vk == VK_PAUSE || (VK_F1..=VK_F24).contains(&vk)
}

/// Stable names used in the settings file (besides letters, digits and F-keys).
const NAMES: [(u16, &str); 17] = [
    (VK_SNAPSHOT, "PrintScreen"),
    (VK_PAUSE, "Pause"),
    (VK_SPACE, "Space"),
    (VK_TAB, "Tab"),
    (VK_RETURN, "Enter"),
    (VK_BACK, "Backspace"),
    (VK_ESCAPE, "Esc"),
    (VK_INSERT, "Insert"),
    (VK_DELETE, "Delete"),
    (VK_HOME, "Home"),
    (VK_END, "End"),
    (VK_PRIOR, "PageUp"),
    (VK_NEXT, "PageDown"),
    (VK_LEFT, "Left"),
    (VK_UP, "Up"),
    (VK_RIGHT, "Right"),
    (VK_DOWN, "Down"),
];

impl Hotkey {
    pub const NONE: Hotkey = Hotkey { mods: 0, vk: 0 };

    pub const fn new(mods: u8, vk: u16) -> Self {
        Hotkey { mods, vk }
    }

    pub fn is_none(self) -> bool {
        self.vk == 0
    }

    /// A usable shortcut: one non-modifier key, plus at least one modifier unless the key is
    /// Print Screen, Pause or an F-key; Shift alone would steal ordinary typing.
    pub fn is_valid(self) -> bool {
        if self.vk == 0 || is_modifier(self.vk as u32) {
            return false;
        }
        standalone(self.vk) || (self.mods & (CTRL | ALT | WIN)) != 0
    }

    /// Settings-file form: "Win+Ctrl+Alt+Shift+K", "PrintScreen", or "none".
    pub fn to_config(self) -> String {
        if self.is_none() {
            return "none".into();
        }
        let mut parts: Vec<String> = Vec::new();
        for (bit, name) in [(WIN, "Win"), (CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift")] {
            if self.mods & bit != 0 {
                parts.push(name.into());
            }
        }
        parts.push(key_token(self.vk));
        parts.join("+")
    }

    /// Parses [`Hotkey::to_config`] output (case-insensitive, spaces ignored).
    pub fn parse(s: &str) -> Option<Hotkey> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if s.eq_ignore_ascii_case("none") || s.is_empty() {
            return Some(Hotkey::NONE);
        }
        let mut mods = 0u8;
        let mut vk = 0u16;
        for part in s.split('+') {
            let p = part.to_ascii_lowercase();
            match p.as_str() {
                "win" => mods |= WIN,
                "ctrl" | "control" => mods |= CTRL,
                "alt" => mods |= ALT,
                "shift" => mods |= SHIFT,
                _ => {
                    if vk != 0 {
                        return None;
                    }
                    vk = parse_token(part)?;
                }
            }
        }
        let k = Hotkey { mods, vk };
        k.is_valid().then_some(k)
    }

    /// Labels of the key caps, in display order ("Win", "Mayús", "S").
    pub fn caps(self) -> Vec<String> {
        let es = lang() == Lang::Es;
        let mut out = Vec::new();
        for (bit, name) in [(WIN, "Win"), (CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, if es { "Mayús" } else { "Shift" })] {
            if self.mods & bit != 0 {
                out.push(name.to_string());
            }
        }
        if self.vk != 0 {
            out.push(key_label(self.vk, es));
        }
        out
    }

    /// "Win + Mayús + S".
    pub fn display(self) -> String {
        self.caps().join(" + ")
    }
}

fn key_token(vk: u16) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        VK_F1..=VK_F24 => format!("F{}", vk - VK_F1 + 1),
        0x60..=0x69 => format!("Num{}", vk - VK_NUMPAD0),
        _ => match NAMES.iter().find(|(v, _)| *v == vk) {
            Some((_, n)) => (*n).to_string(),
            None => format!("VK{vk:02X}"),
        },
    }
}

fn parse_token(t: &str) -> Option<u16> {
    let up = t.to_ascii_uppercase();
    let b = up.as_bytes();
    if b.len() == 1 && (b[0].is_ascii_uppercase() || b[0].is_ascii_digit()) {
        return Some(b[0] as u16);
    }
    if let Some(n) = up.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
        return (1..=24).contains(&n).then_some(VK_F1 + n - 1);
    }
    if let Some(n) = up.strip_prefix("NUM").and_then(|n| n.parse::<u16>().ok()) {
        return (n <= 9).then_some(VK_NUMPAD0 + n);
    }
    if let Some(h) = up.strip_prefix("VK") {
        return u16::from_str_radix(h, 16).ok().filter(|v| *v > 0 && *v < 0xFF);
    }
    NAMES.iter().find(|(_, n)| n.eq_ignore_ascii_case(t)).map(|(v, _)| *v)
}

fn key_label(vk: u16, es: bool) -> String {
    let named = match vk {
        VK_SNAPSHOT => Some(if es { "Impr Pant" } else { "Print Screen" }),
        VK_PAUSE => Some(if es { "Pausa" } else { "Pause" }),
        VK_SPACE => Some(if es { "Espacio" } else { "Space" }),
        VK_TAB => Some("Tab"),
        VK_RETURN => Some(if es { "Entrar" } else { "Enter" }),
        VK_BACK => Some(if es { "Retroceso" } else { "Backspace" }),
        VK_ESCAPE => Some("Esc"),
        VK_INSERT => Some("Insert"),
        VK_DELETE => Some(if es { "Supr" } else { "Delete" }),
        VK_HOME => Some(if es { "Inicio" } else { "Home" }),
        VK_END => Some(if es { "Fin" } else { "End" }),
        VK_PRIOR => Some(if es { "RePág" } else { "Page Up" }),
        VK_NEXT => Some(if es { "AvPág" } else { "Page Down" }),
        VK_LEFT => Some("←"),
        VK_UP => Some("↑"),
        VK_RIGHT => Some("→"),
        VK_DOWN => Some("↓"),
        _ => None,
    };
    if let Some(n) = named {
        return n.to_string();
    }
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        VK_F1..=VK_F24 => format!("F{}", vk - VK_F1 + 1),
        0x60..=0x69 => format!("Num {}", vk - VK_NUMPAD0),
        _ => system_key_name(vk).unwrap_or_else(|| format!("VK {vk:02X}")),
    }
}

/// The keyboard layout's own name for a key (punctuation keys differ per layout).
fn system_key_name(vk: u16) -> Option<String> {
    unsafe {
        let scan = MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC);
        if scan == 0 {
            return None;
        }
        let mut buf = [0u16; 32];
        let n = GetKeyNameTextW((scan << 16) as i32, buf.as_mut_ptr(), buf.len() as i32);
        (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

// --- Recording a new shortcut ------------------------------------------------------------

thread_local! {
    static CAPTURE_HANDLER: Cell<Option<fn(Option<HWND>)>> = const { Cell::new(None) };
}

/// Installed by the application: `Some(hwnd)` starts sending every key chord to `hwnd` as
/// [`WM_KEY_CAPTURED`] (and pauses the global shortcuts); `None` ends it.
pub fn set_capture_handler(f: fn(Option<HWND>)) {
    CAPTURE_HANDLER.with(|h| h.set(Some(f)));
}

/// Starts recording a shortcut for `hwnd`. Returns `false` when no handler is installed.
pub fn begin_capture(hwnd: HWND) -> bool {
    match CAPTURE_HANDLER.with(|h| h.get()) {
        Some(f) => {
            f(Some(hwnd));
            true
        }
        None => false,
    }
}

/// Stops recording (safe to call when not recording).
pub fn end_capture() {
    if let Some(f) = CAPTURE_HANDLER.with(|h| h.get()) {
        f(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        for s in ["Win+Shift+S", "PrintScreen", "Ctrl+Alt+F5", "Win+Ctrl+Shift+7", "Alt+Num3", "Ctrl+VKBA"] {
            let k = Hotkey::parse(s).unwrap_or_else(|| panic!("{s}"));
            assert_eq!(k.to_config(), s);
        }
        assert_eq!(Hotkey::parse("none"), Some(Hotkey::NONE));
        assert_eq!(Hotkey::parse(" win + shift + t "), Some(Hotkey::new(WIN | SHIFT, b'T' as u16)));
    }

    #[test]
    fn invalid() {
        assert_eq!(Hotkey::parse("S"), None);
        assert_eq!(Hotkey::parse("Shift+S"), None);
        assert_eq!(Hotkey::parse("Win+Shift"), None);
        assert_eq!(Hotkey::parse("Ctrl+S+T"), None);
        assert_eq!(Hotkey::parse("Ctrl+F25"), None);
        assert!(Hotkey::parse("F8").is_some());
    }
}
