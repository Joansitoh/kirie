//! Running as administrator. Windows hides the keyboard from a normal process while a window of
//! an administrator's program has the focus, so the shortcuts only reach Kirie there when it is
//! elevated too. Otherwise the system's own snipping tool answers; [`watch`] notices that, so
//! Kirie can explain it.

use std::cell::Cell;
use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr::{null, null_mut};

use kirie_core::appname;
use kirie_core::win::{token_elevated, wide};
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ALL_ACCESS, TOKEN_DUPLICATE, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessWithTokenW, OpenProcess, OpenProcessToken, PROCESS_INFORMATION, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetShellWindow, GetWindowThreadProcessId, EVENT_SYSTEM_FOREGROUND, SW_SHOWNORMAL, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS,
};

/// Programs that take a snip when Windows answers the shortcut.
const SYSTEM_SNIPPERS: [&str; 3] = ["SnippingTool.exe", "ScreenClippingHost.exe", "ScreenSketch.exe"];

/// The window belongs to a program that runs as administrator.
pub fn is_admin_window(hwnd: HWND) -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut token = null_mut();
        // Not even being allowed to ask is what happens with most of them.
        let yes = OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 || token_elevated(token);
        if !token.is_null() {
            CloseHandle(token);
        }
        CloseHandle(process);
        yes
    }
}

/// `args` as a command line, after the switch that makes the new process wait for this one.
fn command_line(args: &[String]) -> String {
    let mut line = format!("--restarted-from {}", std::process::id());
    for a in args {
        // A backslash right before the closing quote would escape it.
        let tail = a.len() - a.trim_end_matches('\\').len();
        line.push_str(&format!(" \"{a}{}\"", "\\".repeat(tail)));
    }
    line
}

/// Starts Kirie again as administrator; Windows asks first. `false` if the answer was no.
pub fn restart_as_admin(exe: &Path, args: &[String]) -> bool {
    let (verb, file, params) = (wide("runas"), wide(&exe.display().to_string()), wide(&command_line(args)));
    let r = unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), file.as_ptr(), params.as_ptr(), null(), SW_SHOWNORMAL) };
    r as isize > 32
}

/// Starts Kirie again without administrator rights, with those of the desktop.
pub fn restart_as_user(exe: &Path, args: &[String]) -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
        let shell = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
        if shell.is_null() {
            return false;
        }
        let (mut token, mut primary) = (null_mut(), null_mut());
        let mut ok = OpenProcessToken(shell, TOKEN_DUPLICATE, &mut token) != 0
            && DuplicateTokenEx(token, TOKEN_ALL_ACCESS, null(), SecurityImpersonation, TokenPrimary, &mut primary)
                != 0;
        if ok {
            let file = wide(&exe.display().to_string());
            let mut line = wide(&format!("\"{}\" {}", exe.display(), command_line(args)));
            let mut si: STARTUPINFOW = zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = zeroed();
            ok = CreateProcessWithTokenW(primary, 0, file.as_ptr(), line.as_mut_ptr(), 0, null(), null(), &si, &mut pi)
                != 0;
            if ok {
                CloseHandle(pi.hThread);
                CloseHandle(pi.hProcess);
            }
        }
        for h in [token, primary, shell] {
            if !h.is_null() {
                CloseHandle(h);
            }
        }
        ok
    }
}

thread_local! {
    static ON_MISSED: Cell<Option<fn()>> = const { Cell::new(None) };
}

/// Calls `missed` (from the message loop) when the system's snipping tool comes up over an
/// administrator's window: the shortcut never got to Kirie.
pub fn watch(missed: fn()) {
    ON_MISSED.with(|c| c.set(Some(missed)));
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(foreground_changed),
            0,
            0,
            flags,
        )
    };
}

unsafe extern "system" fn foreground_changed(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    let snipper = appname::window_exe(hwnd)
        .is_some_and(|exe| SYSTEM_SNIPPERS.iter().any(|s| exe.file_name().is_some_and(|f| f.eq_ignore_ascii_case(s))));
    if snipper && appname::app_window_below(hwnd).is_some_and(is_admin_window) {
        if let Some(missed) = ON_MISSED.with(|c| c.get()) {
            missed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_the_restart() {
        let line = command_line(&["--snip=rect".into(), r"C:\my shots\".into()]);
        assert!(line.starts_with("--restarted-from "));
        assert!(line.ends_with(r#" "--snip=rect" "C:\my shots\\""#), "{line}");
    }
}
