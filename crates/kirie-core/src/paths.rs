//! Well-known locations, the folders and names of automatic saves.
//!
//! Screenshots and recordings go to their default folders unless the settings name custom
//! ones ([`Settings::shots_dir`](crate::settings::Settings::shots_dir),
//! [`Settings::recs_dir`](crate::settings::Settings::recs_dir)). Every caller of
//! [`screenshots_dir`] and [`recordings_dir`] follows them; a custom folder that is missing
//! (or, when saving, does not accept files) falls back to the default one.

use std::cell::RefCell;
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

use crate::settings::{self, NamePattern};
use crate::win::from_wide_ptr;

/// Most recent automatic saves remembered by [`is_auto_saved`].
const AUTO_SAVED_MAX: usize = 256;

thread_local! {
    /// Application in front when the current capture started (see [`set_capture_app`]).
    static CAPTURE_APP: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Files written by automatic saves in this session, oldest first.
    static AUTO_SAVED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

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

/// A custom folder from the settings; `None` when the setting is empty (the default).
fn custom(dir: &str) -> Option<PathBuf> {
    let dir = dir.trim();
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

/// `Pictures\Screenshots` (shown as "Capturas de pantalla" on Spanish systems), created on
/// demand, whatever the settings say.
pub fn default_screenshots_dir() -> PathBuf {
    let dir = known_folder(&FOLDERID_Screenshots)
        .or_else(|| known_folder(&FOLDERID_Pictures).map(|p| p.join("Screenshots")))
        .unwrap_or_else(|| std::env::temp_dir().join("Screenshots"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Where screenshots are saved: the custom folder when it exists, otherwise
/// [`default_screenshots_dir`].
pub fn screenshots_dir() -> PathBuf {
    match custom(&settings::current().shots_dir) {
        Some(dir) if dir.is_dir() => dir,
        _ => default_screenshots_dir(),
    }
}

/// The screenshots folder for display: the custom one even if it is missing right now.
pub fn screenshots_path() -> PathBuf {
    custom(&settings::current().shots_dir).unwrap_or_else(default_screenshots_dir)
}

/// `Videos\Screen Recordings` (`Videos\Grabaciones de pantalla` in Spanish), without creating
/// it. The folder name follows the current UI language.
pub fn default_recordings_path() -> PathBuf {
    known_folder(&FOLDERID_Videos).unwrap_or_else(std::env::temp_dir).join(crate::i18n::t().recordings_folder)
}

/// Where recordings are saved, without creating it (for display): the custom folder when one
/// is set, otherwise [`default_recordings_path`].
pub fn recordings_path() -> PathBuf {
    custom(&settings::current().recs_dir).unwrap_or_else(default_recordings_path)
}

/// Same folder as [`recordings_path`], created on demand. A custom folder that is missing
/// falls back to the default one.
pub fn recordings_dir() -> PathBuf {
    let dir = match custom(&settings::current().recs_dir) {
        Some(dir) if dir.is_dir() => dir,
        _ => default_recordings_path(),
    };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn pictures_dir() -> PathBuf {
    known_folder(&FOLDERID_Pictures).unwrap_or_else(std::env::temp_dir)
}

/// What an automatic save holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    Screenshot,
    Recording,
}

/// `true` when a file can be created in `dir` (checked with a short-lived probe file).
fn writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let probe = dir.join(format!(".kirie-{}-{nanos}.tmp", std::process::id()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(f) => {
            drop(f);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// The default folder for `media`, created.
pub fn default_dir(media: Media) -> PathBuf {
    match media {
        Media::Screenshot => default_screenshots_dir(),
        Media::Recording => {
            let dir = default_recordings_path();
            let _ = std::fs::create_dir_all(&dir);
            dir
        }
    }
}

/// Folder for an automatic save: the custom folder when it exists and accepts files, otherwise
/// the default one; inside a `YYYY-MM` subfolder when monthly folders are on.
pub fn auto_save_dir(media: Media) -> PathBuf {
    let s = settings::current();
    let chosen = custom(match media {
        Media::Screenshot => &s.shots_dir,
        Media::Recording => &s.recs_dir,
    });
    let base = match chosen {
        Some(dir) if writable(&dir) => dir,
        _ => default_dir(media),
    };
    if !s.monthly_folders {
        return base;
    }
    let month = base.join(month_name(&local_time()));
    if std::fs::create_dir_all(&month).is_ok() {
        month
    } else {
        base
    }
}

/// The current local time.
pub fn local_time() -> SYSTEMTIME {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    st
}

/// `"2026-12"`.
pub fn month_name(t: &SYSTEMTIME) -> String {
    format!("{:04}-{:02}", t.wYear, t.wMonth)
}

/// A file name stem for `pattern` at time `t`. `app` is only used by
/// [`NamePattern::WithApp`], which falls back to [`NamePattern::Classic`] without it.
pub fn format_name(pattern: NamePattern, prefix: &str, app: Option<&str>, t: &SYSTEMTIME) -> String {
    let date = format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay);
    let time = format!("{:02}{:02}{:02}", t.wHour, t.wMinute, t.wSecond);
    match (pattern, app.filter(|a| !a.is_empty())) {
        (NamePattern::Compact, _) => format!("{date}_{:02}-{:02}-{:02}", t.wHour, t.wMinute, t.wSecond),
        (NamePattern::WithApp, Some(app)) => format!("{prefix} - {app} - {date} {time}"),
        _ => format!("{prefix} {date} {time}"),
    }
}

/// `"<prefix> 2026-01-31 235959"` using local time.
pub fn timestamp_name(prefix: &str) -> String {
    format_name(NamePattern::Classic, prefix, None, &local_time())
}

/// Remembers the application in front when a capture starts, for [`auto_name`]. `app` must
/// already be valid inside a file name (see [`crate::appname::foreground_app`]).
pub fn set_capture_app(app: Option<String>) {
    CAPTURE_APP.with(|a| *a.borrow_mut() = app);
}

/// File name stem of an automatic save, following the file name setting and the application
/// given to [`set_capture_app`].
pub fn auto_name(prefix: &str) -> String {
    let pattern = settings::current().name_pattern;
    let app = CAPTURE_APP.with(|a| a.borrow().clone());
    format_name(pattern, prefix, app.as_deref(), &local_time())
}

/// Records a file written by an automatic save, so the editor may write edits back to it.
pub fn mark_auto_saved(path: &Path) {
    AUTO_SAVED.with(|list| {
        let mut list = list.borrow_mut();
        list.retain(|p| p != path);
        if list.len() >= AUTO_SAVED_MAX {
            list.remove(0);
        }
        list.push(path.to_path_buf());
    });
}

/// `true` for a file written by an automatic save in this session.
pub fn is_auto_saved(path: &Path) -> bool {
    AUTO_SAVED.with(|list| list.borrow().iter().any(|p| p == path))
}

/// First free `dir\stem.ext`, `dir\stem (2).ext`, ...: neither on disk nor about to be written
/// by [`crate::output`].
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let free = |p: &PathBuf| !crate::output::is_pending(p) && !p.exists();
    let first = dir.join(format!("{stem}.{ext}"));
    if free(&first) {
        return first;
    }
    (2..10_000).map(|i| dir.join(format!("{stem} ({i}).{ext}"))).find(free).unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: u16, mo: u16, d: u16, h: u16, mi: u16, s: u16) -> SYSTEMTIME {
        SYSTEMTIME { wYear: y, wMonth: mo, wDayOfWeek: 0, wDay: d, wHour: h, wMinute: mi, wSecond: s, wMilliseconds: 0 }
    }

    #[test]
    fn name_patterns() {
        let t = at(2026, 12, 18, 10, 35, 12);
        assert_eq!(format_name(NamePattern::Classic, "Shot", Some("Photoapp"), &t), "Shot 2026-12-18 103512");
        assert_eq!(format_name(NamePattern::Compact, "Shot", None, &t), "2026-12-18_10-35-12");
        assert_eq!(
            format_name(NamePattern::WithApp, "Shot", Some("Photoapp"), &t),
            "Shot - Photoapp - 2026-12-18 103512"
        );
        // Without a known application the app pattern reads like the default one.
        assert_eq!(format_name(NamePattern::WithApp, "Shot", None, &t), "Shot 2026-12-18 103512");
        assert_eq!(format_name(NamePattern::WithApp, "Shot", Some(""), &t), "Shot 2026-12-18 103512");
        assert_eq!(month_name(&at(2026, 3, 1, 0, 0, 0)), "2026-03");
    }

    #[test]
    fn auto_saved_files_are_remembered() {
        let a = Path::new(r"C:\shots\one.png");
        let b = Path::new(r"C:\shots\two.png");
        assert!(!is_auto_saved(a));
        mark_auto_saved(a);
        assert!(is_auto_saved(a));
        assert!(!is_auto_saved(b));
        for i in 0..AUTO_SAVED_MAX {
            mark_auto_saved(&PathBuf::from(format!(r"C:\shots\{i}.png")));
        }
        // The oldest entries are forgotten.
        assert!(!is_auto_saved(a));
    }

    #[test]
    fn custom_folder_setting() {
        assert_eq!(custom(""), None);
        assert_eq!(custom("   "), None);
        assert_eq!(custom(r"D:\Capturas"), Some(PathBuf::from(r"D:\Capturas")));
        assert!(!writable(Path::new(r"Z:\no\such\folder\for\kirie")));
    }
}
