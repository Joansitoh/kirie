//! Global shortcuts.
//!
//! Each shortcut is first registered with `RegisterHotKey`. Windows owns some combinations
//! (`Win+Shift+S` belongs to the system snipping experience), so when registration fails Kirie
//! falls back to a low-level keyboard hook that intercepts the chord before the shell sees it.
//! The bare Print Screen key always goes through the hook.
//!
//! The same hook records new shortcuts for the settings page: while recording, every key chord
//! is swallowed and posted to the page's window as [`WM_KEY_CAPTURED`].

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

use kirie_core::hotkey::{is_modifier, Hotkey, ALT, CTRL, SHIFT, VK_SNAPSHOT, WIN, WM_KEY_CAPTURED};
use kirie_core::win::hinstance;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, SendInput, UnregisterHotKey, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    MOD_NOREPEAT, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// One shortcut: `RegisterHotKey` id (sent as `WM_HOTKEY`) and the message the hook posts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub key: Hotkey,
    pub id: i32,
    pub msg: u32,
}

const SLOTS: usize = 4;
/// Highest `RegisterHotKey` id Kirie uses (ids are 1..=SLOTS).
const MAX_ID: i32 = SLOTS as i32;

static HOOK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static TARGET: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
/// Hooked shortcuts: `mods << 16 | vk` (0 = free slot) and the message to post.
static SLOT_KEY: [AtomicU32; SLOTS] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
static SLOT_MSG: [AtomicU32; SLOTS] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
static SLOT_HELD: [AtomicBool; SLOTS] =
    [AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false), AtomicBool::new(false)];
/// Window recording a shortcut (null when not recording) and the key it swallowed.
static CAPTURE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static CAPTURE_HELD: AtomicU32 = AtomicU32::new(0);

fn pressed(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

fn current_mods() -> u8 {
    let mut m = 0;
    if pressed(VK_LWIN) || pressed(VK_RWIN) {
        m |= WIN;
    }
    if pressed(VK_CONTROL) {
        m |= CTRL;
    }
    if pressed(VK_MENU) {
        m |= ALT;
    }
    if pressed(VK_SHIFT) {
        m |= SHIFT;
    }
    m
}

fn pack(k: Hotkey) -> u32 {
    ((k.mods as u32) << 16) | k.vk as u32
}

/// Sends a harmless unassigned key so releasing Win does not open the Start menu.
unsafe fn mask_win_key() {
    let mut inputs: [INPUT; 2] = zeroed();
    for (i, inp) in inputs.iter_mut().enumerate() {
        inp.r#type = INPUT_KEYBOARD;
        inp.Anonymous.ki = KEYBDINPUT {
            wVk: 0xE8,
            wScan: 0,
            dwFlags: if i == 0 { 0 } else { KEYEVENTF_KEYUP },
            time: 0,
            dwExtraInfo: 0,
        };
    }
    SendInput(2, inputs.as_ptr(), size_of::<INPUT>() as i32);
}

unsafe extern "system" fn ll_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lp != 0 {
        let k = &*(lp as *const KBDLLHOOKSTRUCT);
        let msg = wp as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        let vk = k.vkCode;
        if k.flags & LLKHF_INJECTED == 0 && !is_modifier(vk) {
            let capture = CAPTURE.load(Ordering::Relaxed) as HWND;
            if !capture.is_null() {
                if down {
                    if CAPTURE_HELD.swap(vk, Ordering::Relaxed) != vk {
                        let mods = current_mods();
                        if mods & WIN != 0 {
                            mask_win_key();
                        }
                        PostMessageW(capture, WM_KEY_CAPTURED, vk as WPARAM, mods as LPARAM);
                    }
                    return 1;
                }
                if up && CAPTURE_HELD.load(Ordering::Relaxed) == vk {
                    CAPTURE_HELD.store(0, Ordering::Relaxed);
                    return 1;
                }
            } else {
                let target = TARGET.load(Ordering::Relaxed) as HWND;
                for (i, slot) in SLOT_KEY.iter().enumerate() {
                    let key = slot.load(Ordering::Relaxed);
                    if key == 0 || key & 0xFFFF != vk {
                        continue;
                    }
                    if down {
                        if SLOT_HELD[i].load(Ordering::Relaxed) {
                            return 1;
                        }
                        let mods = current_mods();
                        if mods as u32 == key >> 16 {
                            SLOT_HELD[i].store(true, Ordering::Relaxed);
                            if mods & WIN != 0 {
                                mask_win_key();
                            }
                            PostMessageW(target, SLOT_MSG[i].load(Ordering::Relaxed), 0, 0);
                            return 1;
                        }
                    } else if up && SLOT_HELD[i].swap(false, Ordering::Relaxed) {
                        return 1;
                    }
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

/// Installs or removes the hook depending on whether anything needs it.
fn update_hook() {
    let need = !CAPTURE.load(Ordering::Relaxed).is_null()
        || SLOT_KEY.iter().any(|k| k.load(Ordering::Relaxed) != 0);
    let current = HOOK.load(Ordering::Relaxed);
    unsafe {
        if need && current.is_null() {
            let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_proc), hinstance(), 0);
            HOOK.store(h, Ordering::Relaxed);
        } else if !need && !current.is_null() {
            UnhookWindowsHookEx(current);
            HOOK.store(null_mut(), Ordering::Relaxed);
        }
    }
}

/// (Re)configures the global shortcuts for the host window. `bindings` ids must be 1..=4.
pub fn configure(host: HWND, bindings: &[Binding]) {
    TARGET.store(host as *mut c_void, Ordering::Relaxed);
    for id in 1..=MAX_ID {
        unsafe { UnregisterHotKey(host, id) };
    }
    for (key, held) in SLOT_KEY.iter().zip(SLOT_HELD.iter()) {
        key.store(0, Ordering::Relaxed);
        held.store(false, Ordering::Relaxed);
    }
    let mut slot = 0;
    for b in bindings.iter().filter(|b| b.key.is_valid() && (1..=MAX_ID).contains(&b.id)) {
        // The bare Print Screen key is claimed by the system snipping setting before
        // registered hotkeys see it, so it always goes through the hook.
        let bare_prtsc = b.key.vk == VK_SNAPSHOT && b.key.mods == 0;
        let registered = !bare_prtsc
            && unsafe { RegisterHotKey(host, b.id, b.key.mods as u32 | MOD_NOREPEAT, b.key.vk as u32) } != 0;
        if !registered && slot < SLOTS {
            SLOT_KEY[slot].store(pack(b.key), Ordering::Relaxed);
            SLOT_MSG[slot].store(b.msg, Ordering::Relaxed);
            slot += 1;
        }
    }
    update_hook();
}

/// Starts (`Some`) or stops (`None`) recording a shortcut for a window. The caller pauses the
/// global shortcuts meanwhile ([`configure`] with no bindings) so the chord being recorded does
/// not also fire.
pub fn set_capture(target: Option<HWND>) {
    CAPTURE.store(target.map(|h| h as *mut c_void).unwrap_or(null_mut()), Ordering::Relaxed);
    CAPTURE_HELD.store(0, Ordering::Relaxed);
    update_hook();
}

pub fn shutdown(host: HWND) {
    unsafe {
        for id in 1..=MAX_ID {
            UnregisterHotKey(host, id);
        }
        CAPTURE.store(null_mut(), Ordering::Relaxed);
        let h = HOOK.swap(null_mut(), Ordering::Relaxed);
        if !h.is_null() {
            UnhookWindowsHookEx(h);
        }
    }
}
