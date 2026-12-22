//! Clipboard and file output of a finished snip on a worker thread, so the notification or the
//! editor appears without waiting for PNG compression or a slow folder.
//!
//! The PNG is encoded once and used for both the clipboard and the file. The caller picks the
//! file's name up front and may hand it around at once: the file shows up there complete (it is
//! written next to it under a temporary name, then renamed), [`crate::paths::unique_path`] does
//! not give the name away meanwhile, and [`crate::encode::save`] to the same path waits its
//! turn. [`wait_all`] must run before the process exits.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{PeekMessageW, MSG, PM_NOREMOVE, PM_QS_SENDMESSAGE};

use crate::encode::{self, Format};
use crate::{clipboard, paths, Image};

/// Longest wait for pending output (a network folder may hang).
const MAX_WAIT: Duration = Duration::from_secs(15);
/// How often a waiting thread answers messages from other threads.
const POLL: Duration = Duration::from_millis(15);

struct State {
    jobs: usize,
    /// Files promised to the caller and not written yet.
    files: Vec<PathBuf>,
}

static STATE: Mutex<State> = Mutex::new(State { jobs: 0, files: Vec::new() });
static DONE: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

struct Job {
    owner: isize,
    image: Image,
    /// Turn in the order of clipboard requests; `None` to leave the clipboard alone.
    ticket: Option<u64>,
    save: Option<PathBuf>,
}

impl Job {
    fn run(&self) {
        let is_png = self.save.as_deref().map(Format::from_path) == Some(Format::Png);
        let png = if self.ticket.is_some() || is_png { encode::encode_png(&self.image).ok() } else { None };
        if let Some(ticket) = self.ticket {
            clipboard::put_image(self.owner as HWND, &self.image, png.as_deref(), ticket);
        }
        if let Some(path) = &self.save {
            if self.write(path, png.as_deref()).is_err() {
                // A folder that stopped accepting files: keep the snip in the default one.
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Kirie");
                let ext = Format::from_path(path).extension();
                let dir = paths::default_dir(paths::Media::Screenshot);
                let _ = self.write(&paths::unique_path(&dir, stem, ext), png.as_deref());
            }
        }
    }

    fn write(&self, path: &Path, png: Option<&[u8]>) -> io::Result<()> {
        let tmp = temp_name(path);
        let written = match (Format::from_path(path), png) {
            (Format::Png, Some(bytes)) => std::fs::write(&tmp, bytes),
            (format, _) => encode::save_as(&self.image, &tmp, format),
        };
        let done = written.and_then(|_| std::fs::rename(&tmp, path));
        if done.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        done
    }

    fn finish(&self) {
        let mut s = state();
        s.jobs = s.jobs.saturating_sub(1);
        if let Some(path) = &self.save {
            s.files.retain(|p| p != path);
        }
        drop(s);
        DONE.notify_all();
    }
}

/// `.name.png.tmp`, in the same folder.
fn temp_name(path: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(".tmp");
    path.with_file_name(name)
}

/// Copies `image` to the clipboard (when `copy` is set) and writes it to `save`, in the format
/// of its extension, in the background. A later copy always wins over this one.
pub fn deliver(owner: HWND, image: Image, copy: bool, save: Option<PathBuf>) {
    if image.is_empty() || (!copy && save.is_none()) {
        return;
    }
    let job = Arc::new(Job { owner: owner as isize, image, ticket: copy.then(clipboard::next_ticket), save });
    {
        let mut s = state();
        s.jobs += 1;
        s.files.extend(job.save.clone());
    }
    let worker = job.clone();
    let started = std::thread::Builder::new().name("kirie-output".into()).spawn(move || {
        worker.run();
        worker.finish();
    });
    if started.is_err() {
        job.run();
        job.finish();
    }
}

/// `true` while `path` is promised but not written yet.
pub fn is_pending(path: &Path) -> bool {
    state().files.iter().any(|p| p == path)
}

/// Waits until `path` has been written, if it is pending.
pub fn wait_for(path: &Path) {
    wait_while(|s| s.files.iter().any(|p| p == path));
}

/// Waits for all pending output. Call it before the process exits.
pub fn wait_all() {
    wait_while(|s| s.jobs > 0);
}

/// Blocks while `pending` holds. The worker taking the clipboard sends a message to the window
/// that owned it, often one of this thread's, so those are answered while waiting: otherwise
/// both threads would wait for each other.
fn wait_while(pending: impl Fn(&State) -> bool) {
    let deadline = Instant::now() + MAX_WAIT;
    let mut s = state();
    while pending(&s) && Instant::now() < deadline {
        let (guard, _) = DONE.wait_timeout(s, POLL).unwrap_or_else(|e| e.into_inner());
        drop(guard);
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
        }
        s = state();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Color;

    #[test]
    fn temporary_name_stays_in_the_folder() {
        assert_eq!(temp_name(Path::new(r"C:\shots\a b.png")), PathBuf::from(r"C:\shots\.a b.png.tmp"));
    }

    #[test]
    fn writes_complete_files_in_the_background() {
        let dir = std::env::temp_dir().join(format!("kirie-output-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let img = Image::filled(40, 30, Color::hex(0x336699));
        for ext in ["png", "jpg"] {
            let path = dir.join(format!("shot.{ext}"));
            deliver(std::ptr::null_mut(), img.clone(), false, Some(path.clone()));
            // The name is taken from the start, written or not.
            assert_ne!(paths::unique_path(&dir, "shot", ext), path);
            wait_for(&path);
            assert!(!is_pending(&path));
            let back = encode::load(&path).expect("complete file");
            assert_eq!((back.width, back.height), (40, 30));
            assert!(!temp_name(&path).exists());
        }
        assert_eq!(encode::load(&dir.join("shot.png")).expect("png"), img);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
