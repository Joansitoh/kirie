//! Well-known locations.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::core::PWSTR;
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Pictures, FOLDERID_Screenshots, FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_CREATE,
};

use crate::win::from_wide_ptr;

fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    unsafe {
        let mut p: PWSTR = null_mut();
        let hr = SHGetKnownFolderPath(id, KF_FLAG_CREATE as _, null_mut(), &mut p);
        let out = if hr >= 0 && !p.is_null() { Some(PathBuf::from(from_wide_ptr(p))) } else { None };
        if !p.is_null() {
            CoTaskMemFree(p as *const c_void);
        }
        out
    }
}

/// `Pictures\Screenshots` (shown as "Capturas de pantalla" on Spanish systems).
pub fn screenshots_dir() -> PathBuf {
    let dir = known_folder(&FOLDERID_Screenshots)
        .or_else(|| known_folder(&FOLDERID_Pictures).map(|p| p.join("Screenshots")))
        .unwrap_or_else(|| std::env::temp_dir().join("Screenshots"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// `Videos\Screen Recordings` (`Videos\Grabaciones de pantalla` in Spanish), without creating it
/// (for display). The folder name follows the current UI language.
pub fn recordings_path() -> PathBuf {
    known_folder(&FOLDERID_Videos).unwrap_or_else(std::env::temp_dir).join(crate::i18n::t().recordings_folder)
}

/// Same folder as [`recordings_path`], created on demand.
pub fn recordings_dir() -> PathBuf {
    let dir = recordings_path();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn pictures_dir() -> PathBuf {
    known_folder(&FOLDERID_Pictures).unwrap_or_else(std::env::temp_dir)
}

/// `"<prefix> 2026-01-31 235959"` using local time.
pub fn timestamp_name(prefix: &str) -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    format!(
        "{} {:04}-{:02}-{:02} {:02}{:02}{:02}",
        prefix, st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

/// First non-existing `dir\stem.ext`, `dir\stem (2).ext`, ...
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (2..10_000).map(|i| dir.join(format!("{stem} ({i}).{ext}"))).find(|p| !p.exists()).unwrap_or(first)
}
