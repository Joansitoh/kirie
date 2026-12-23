//! Screen recording for Kirie.
//!
//! * [`start`] shows the recording frame and control bar around a screen region; the user
//!   starts (after a 3-2-1 countdown), pauses, resumes, stops or discards from there.
//! * Frames are grabbed with GDI on a worker thread at ~30 fps, the pointer is drawn into each
//!   one, and Media Foundation encodes them to H.264 in an MP4 container.
//! * Videos go to `Videos\Screen Recordings` (or wait in a temporary folder for [`save_as`]
//!   when auto-save is off). Audio is not recorded.
//! * [`playback`] plays a recording back (for the editor), and [`export`] turns it into an
//!   animated GIF or a lighter MP4.

pub mod decoder;
pub mod edit;
mod encoder;
pub mod export;
pub mod playback;
pub mod scale;
mod session;
pub mod strings;
pub mod strip;
mod worker;
mod yuv;

use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use kirie_core::theme::Palette;
use kirie_core::win::{from_wide, wide};
use kirie_core::{Aspect, Image, Rect};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_EXPLORER, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub use session::{focus, is_active};

/// What to record.
pub struct Area {
    /// Screen rectangle (physical pixels).
    pub rect: Rect,
    /// Outline of a freeform area, as fractions of `rect`: outside it the video is black. Empty
    /// to record the whole rectangle.
    pub shape: Vec<(f32, f32)>,
    /// Proportion kept when the rectangle is resized before recording.
    pub aspect: Aspect,
}

/// A finished video.
pub struct Recording {
    pub path: PathBuf,
    /// First frame, top-down and opaque.
    pub thumb: Image,
    pub duration_ms: u64,
    /// `false` when auto-save is off: the file sits in a temporary folder until [`save_as`].
    pub saved: bool,
}

/// How a session ended.
pub enum Outcome {
    Saved(Recording),
    /// Closed before recording started.
    Cancelled,
    /// Recorded, then thrown away by the user.
    Discarded,
    Failed(String),
}

/// Starts a recording session for an area of the screen. `on_done` runs on the
/// UI thread, from the top-level message loop, when the session ends. Returns `false` when a
/// session is already active (its bar is brought to the front) or the region is empty.
pub fn start(area: Area, pal: Palette, on_done: fn(Outcome)) -> bool {
    session::start(area, pal, on_done)
}

/// The recordings folder (custom, or `Videos\Screen Recordings` by default), created on
/// demand. See [`kirie_core::paths::recordings_dir`].
pub fn recordings_dir() -> PathBuf {
    kirie_core::paths::recordings_dir()
}

/// Same folder as [`recordings_dir`], without creating it (for display).
pub fn recordings_path() -> PathBuf {
    kirie_core::paths::recordings_path()
}

/// Where recordings wait when auto-save is off.
pub(crate) fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("Kirie");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Asks where to keep a recording made with auto-save off and moves it there. The temporary
/// file is deleted when the user cancels. Returns the final path.
pub fn save_as(owner: HWND, temp: &Path) -> Option<PathBuf> {
    let name = temp.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let filter = wide(&format!("{} (*.mp4)\0*.mp4\0", strings::s().mp4_files));
    let dir = wide(&recordings_dir().display().to_string());
    let ext = wide("mp4");
    let mut buf = vec![0u16; 4096];
    for (i, c) in name.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    let chosen = unsafe {
        let mut ofn: OPENFILENAMEW = zeroed();
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrInitialDir = dir.as_ptr();
        ofn.lpstrDefExt = ext.as_ptr();
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
        if GetSaveFileNameW(&mut ofn) != 0 {
            Some(PathBuf::from(from_wide(&buf)))
        } else {
            None
        }
    };
    let Some(dest) = chosen else {
        let _ = std::fs::remove_file(temp);
        return None;
    };
    let _ = std::fs::remove_file(&dest);
    if std::fs::rename(temp, &dest).is_ok() {
        return Some(dest);
    }
    // Different volume: copy, then drop the temporary file.
    let copied = std::fs::copy(temp, &dest).is_ok();
    let _ = std::fs::remove_file(temp);
    copied.then_some(dest)
}

/// Opens the video with the default player.
pub fn play(path: &Path) {
    kirie_core::win::shell_default(null_mut(), &path.display().to_string());
}

/// Opens Explorer with the video selected.
pub fn reveal(path: &Path) {
    let op = wide("open");
    let exe = wide("explorer.exe");
    let args = wide(&format!("/select,\"{}\"", path.display()));
    unsafe {
        ShellExecuteW(null_mut(), op.as_ptr(), exe.as_ptr(), args.as_ptr(), null(), SW_SHOWNORMAL);
    }
}

/// Opens a folder in Explorer.
pub fn open_folder(dir: &Path) {
    kirie_core::win::open_folder(null_mut(), dir);
}
