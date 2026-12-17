//! Global shortcuts.
//!
//! `Win+Shift+S` is first registered with `RegisterHotKey`. Windows normally owns that
//! combination (it belongs to the system snipping experience), so when registration fails Kirie
//! falls back to a low-level keyboard hook that intercepts the chord before the shell sees it.
//! The Print Screen key always goes through the hook. `Win+Shift+R` (screen recording) follows
//! the same register-then-hook approach.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use kirie_core::win::hinstance;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, SendInput, UnregisterHotKey, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_SNAPSHOT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::host::{WM_HOOK_RECORD, WM_HOOK_SNIP};

pub const HOTKEY_ID_SNIP: i32 = 1;
pub const HOTKEY_ID_RECORD: i32 = 2;

static HOOK: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static TARGET: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static HOOK_WIN_S: AtomicBool = AtomicBool::new(false);
static HOOK_PRTSC: AtomicBool = AtomicBool::new(false);
static HOOK_WIN_R: AtomicBool = AtomicBool::new(false);
static S_HELD: AtomicBool = AtomicBool::new(false);
static R_HELD: AtomicBool = AtomicBool::new(false);
static PRT_HELD: AtomicBool = AtomicBool::new(false);

/// What ended up active after [`configure`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Status {
    /// `Win+Shift+S` registered as a normal hotkey (Windows did not own it).
    pub registered: bool,
    /// `Win+Shift+R` registered as a normal hotkey.
    pub record_registered: bool,
    /// The low-level hook is installed.
    pub hooked: bool,
}

fn pressed(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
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
        if k.flags & LLKHF_INJECTED == 0 {
            let target = TARGET.load(Ordering::Relaxed) as HWND;
            if k.vkCode == b'S' as u32 && HOOK_WIN_S.load(Ordering::Relaxed) {
                if down {
                    if S_HELD.load(Ordering::Relaxed) {
                        return 1;
                    }
                    let win = pressed(VK_LWIN) || pressed(VK_RWIN);
                    if win && pressed(VK_SHIFT) && !pressed(VK_CONTROL) && !pressed(VK_MENU) {
                        S_HELD.store(true, Ordering::Relaxed);
                        mask_win_key();
                        PostMessageW(target, WM_HOOK_SNIP, 0, 0);
                        return 1;
                    }
                } else if up && S_HELD.swap(false, Ordering::Relaxed) {
                    return 1;
                }
            }
            if k.vkCode == b'R' as u32 && HOOK_WIN_R.load(Ordering::Relaxed) {
                if down {
                    if R_HELD.load(Ordering::Relaxed) {
                        return 1;
                    }
                    let win = pressed(VK_LWIN) || pressed(VK_RWIN);
                    if win && pressed(VK_SHIFT) && !pressed(VK_CONTROL) && !pressed(VK_MENU) {
                        R_HELD.store(true, Ordering::Relaxed);
                        mask_win_key();
                        PostMessageW(target, WM_HOOK_RECORD, 0, 0);
                        return 1;
                    }
                } else if up && R_HELD.swap(false, Ordering::Relaxed) {
                    return 1;
                }
            }
            if k.vkCode == VK_SNAPSHOT as u32 && HOOK_PRTSC.load(Ordering::Relaxed) {
                let modded = pressed(VK_MENU) || pressed(VK_CONTROL) || pressed(VK_LWIN) || pressed(VK_RWIN);
                if down && !modded {
                    if !PRT_HELD.swap(true, Ordering::Relaxed) {
                        PostMessageW(target, WM_HOOK_SNIP, 0, 0);
                    }
                    return 1;
                } else if up && PRT_HELD.swap(false, Ordering::Relaxed) {
                    return 1;
                }
            }
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

/// (Re)configures the global shortcuts for the host window.
pub fn configure(host: HWND, win_shift_s: bool, print_screen: bool, win_shift_r: bool) -> Status {
    let mut st = Status::default();
    TARGET.store(host as *mut c_void, Ordering::Relaxed);
    unsafe {
        UnregisterHotKey(host, HOTKEY_ID_SNIP);
        let mut hook_win_s = false;
        if win_shift_s {
            st.registered = RegisterHotKey(host, HOTKEY_ID_SNIP, MOD_WIN | MOD_SHIFT | MOD_NOREPEAT, b'S' as u32) != 0;
            hook_win_s = !st.registered;
        }
        HOOK_WIN_S.store(hook_win_s, Ordering::Relaxed);
        HOOK_PRTSC.store(print_screen, Ordering::Relaxed);
        UnregisterHotKey(host, HOTKEY_ID_RECORD);
        let mut hook_win_r = false;
        if win_shift_r {
            st.record_registered =
                RegisterHotKey(host, HOTKEY_ID_RECORD, MOD_WIN | MOD_SHIFT | MOD_NOREPEAT, b'R' as u32) != 0;
            hook_win_r = !st.record_registered;
        }
        HOOK_WIN_R.store(hook_win_r, Ordering::Relaxed);
        let need_hook = hook_win_s || print_screen || hook_win_r;
        let current = HOOK.load(Ordering::Relaxed);
        if need_hook && current.is_null() {
            let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_proc), hinstance(), 0);
            HOOK.store(h, Ordering::Relaxed);
        } else if !need_hook && !current.is_null() {
            UnhookWindowsHookEx(current);
            HOOK.store(null_mut(), Ordering::Relaxed);
        }
        st.hooked = !HOOK.load(Ordering::Relaxed).is_null();
    }
    st
}

pub fn shutdown(host: HWND) {
    unsafe {
        UnregisterHotKey(host, HOTKEY_ID_SNIP);
        UnregisterHotKey(host, HOTKEY_ID_RECORD);
        let h = HOOK.swap(null_mut(), Ordering::Relaxed);
        if !h.is_null() {
            UnhookWindowsHookEx(h);
        }
    }
}
