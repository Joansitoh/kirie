//! Name of the application a capture was taken from, for file names such as
//! `"Screenshot - Photoapp - 2026-12-18 103512.png"`.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE,
    GW_HWNDNEXT, WS_EX_TOOLWINDOW,
};

use crate::win::{from_wide_ptr, wide};

/// Longest file description used as is; longer ones fall back to the executable name.
const MAX_DESCRIPTION: usize = 32;
/// Longest application part of a file name.
const MAX_NAME: usize = 40;

/// The application in the foreground, as a short name that is valid inside a file name.
/// Kirie's own windows (an editor that started the snip) are skipped in favour of the next
/// window below them.
pub fn foreground_app() -> Option<String> {
    unsafe {
        let h = app_window_from(GetForegroundWindow(), GetCurrentProcessId())?;
        app_label(&window_exe(h)?)
    }
}

/// The application window right behind `hwnd`, from another process.
pub fn app_window_below(hwnd: HWND) -> Option<HWND> {
    unsafe { app_window_from(hwnd, window_pid(hwnd)) }
}

/// Executable of the program a window belongs to.
pub fn window_exe(hwnd: HWND) -> Option<std::path::PathBuf> {
    unsafe { process_image(window_pid(hwnd)) }
}

unsafe fn window_pid(h: HWND) -> u32 {
    let mut pid = 0;
    GetWindowThreadProcessId(h, &mut pid);
    pid
}

/// First application window from `h` down that is not of process `skip`.
unsafe fn app_window_from(mut h: HWND, skip: u32) -> Option<HWND> {
    for _ in 0..64 {
        if h.is_null() {
            return None;
        }
        let pid = window_pid(h);
        if pid != 0 && pid != skip && is_app_window(h) {
            return Some(h);
        }
        h = GetWindow(h, GW_HWNDNEXT);
    }
    None
}

unsafe fn is_app_window(h: HWND) -> bool {
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    IsWindowVisible(h) != 0 && IsIconic(h) == 0 && ex & WS_EX_TOOLWINDOW == 0
}

/// Full path of a process's executable.
unsafe fn process_image(pid: u32) -> Option<std::path::PathBuf> {
    let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if proc.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0;
    CloseHandle(proc);
    if !ok || len == 0 {
        return None;
    }
    Some(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

/// The executable's file description when it is short, otherwise its prettified file stem.
fn app_label(exe: &Path) -> Option<String> {
    let described = file_description(exe)
        .map(|d| sanitize_name_part(&d))
        .filter(|d| !d.is_empty() && d.chars().count() <= MAX_DESCRIPTION);
    let name = described.or_else(|| {
        let stem = exe.file_stem()?.to_str()?;
        Some(sanitize_name_part(&prettify(stem)))
    })?;
    (!name.is_empty()).then_some(name)
}

/// `FileDescription` from the version resource, in the file's first language.
fn file_description(exe: &Path) -> Option<String> {
    let path = wide(&exe.display().to_string());
    unsafe {
        let mut handle = 0u32;
        let size = GetFileVersionInfoSizeW(path.as_ptr(), &mut handle);
        if size == 0 {
            return None;
        }
        // u32 storage keeps the block aligned for the WORD/DWORD values inside it.
        let mut data = vec![0u32; (size as usize).div_ceil(4)];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr() as *mut c_void) == 0 {
            return None;
        }
        let block = data.as_ptr() as *const c_void;
        let mut langs: Vec<(u16, u16)> = Vec::new();
        let mut p: *mut c_void = null_mut();
        let mut len = 0u32;
        let key = wide("\\VarFileInfo\\Translation");
        if VerQueryValueW(block, key.as_ptr(), &mut p, &mut len) != 0 && !p.is_null() {
            let words = p as *const u16;
            for i in 0..(len as usize / 4).min(8) {
                let lang = std::ptr::read_unaligned(words.add(2 * i));
                let cp = std::ptr::read_unaligned(words.add(2 * i + 1));
                langs.push((lang, cp));
            }
        }
        // US English, Unicode and Windows-1252 code pages.
        langs.extend([(0x0409, 0x04B0), (0x0409, 0x04E4)]);
        for (lang, cp) in langs {
            let key = wide(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"));
            let mut p: *mut c_void = null_mut();
            let mut len = 0u32;
            if VerQueryValueW(block, key.as_ptr(), &mut p, &mut len) != 0 && !p.is_null() && len > 0 {
                let s = from_wide_ptr(p as *const u16);
                let s = s.trim();
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
        None
    }
}

/// `"photoapp"` → `"Photoapp"`.
pub fn prettify(stem: &str) -> String {
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Removes what a file name cannot hold (`<>:"/\|?*` and control characters), collapses
/// whitespace, trims trailing dots and limits the length.
pub fn sanitize_name_part(s: &str) -> String {
    let cleaned: String =
        s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let mut out = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.chars().count() > MAX_NAME {
        out = out.chars().take(MAX_NAME).collect();
    }
    out.trim_end_matches(['.', ' ']).trim_start().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_file_safe() {
        assert_eq!(prettify("photoapp"), "Photoapp");
        assert_eq!(prettify(""), "");
        assert_eq!(sanitize_name_part("Demo: Editor <beta>"), "Demo Editor beta");
        assert_eq!(sanitize_name_part("  a/b\\c|d?e*f\"g  "), "a b c d e f g");
        assert_eq!(sanitize_name_part("Tool..."), "Tool");
        assert_eq!(sanitize_name_part("x\ty\nz"), "x y z");
        assert_eq!(sanitize_name_part(&"n".repeat(100)).len(), MAX_NAME);
        assert_eq!(sanitize_name_part("???"), "");
    }

    #[test]
    fn label_falls_back_to_the_stem() {
        // No such file, so no version resource: the stem is used.
        let exe = Path::new(r"C:\nowhere\notes-tool.exe");
        assert_eq!(app_label(exe).as_deref(), Some("Notes-tool"));
    }
}
