//! Thumbnails for the editor's timeline: evenly spaced frames of a recording, decoded on a
//! worker thread and shown as they arrive.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use kirie_core::Image;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::decoder::{Decoder, MfThread};
use crate::scale::{fit_size, resize};

/// Thumbnails closer than this (2 s) are reached by decoding on instead of seeking.
const READ_ON: i64 = 20_000_000;

struct Shared {
    cancel: AtomicBool,
    thumbs: Mutex<Vec<(i64, Arc<Image>)>>,
}

/// The thumbnails of one recording. Dropping it stops the thread.
pub struct Strip {
    count: u32,
    shared: Arc<Shared>,
}

/// Time of thumbnail `i` of `count`: the middle of its slice of the recording.
fn thumb_time(i: u32, count: u32, duration: i64) -> i64 {
    let n = count.max(1) as i128 * 2;
    (duration.max(0) as i128 * (i as i128 * 2 + 1) / n) as i64
}

impl Strip {
    /// Starts making `count` thumbnails, at most `height` pixels high. `msg` is posted to
    /// `notify` after each one.
    pub fn open(path: PathBuf, count: u32, height: u32, notify: HWND, msg: u32) -> Strip {
        let shared = Arc::new(Shared { cancel: AtomicBool::new(false), thumbs: Mutex::new(Vec::new()) });
        let worker = shared.clone();
        let notify = notify as isize;
        std::thread::spawn(move || {
            let _mf = MfThread::start();
            // A file that cannot be read simply has no thumbnails.
            let _ = fill(&path, count, height, &worker, &|| unsafe {
                PostMessageW(notify as HWND, msg, 0, 0);
            });
        });
        Strip { count, shared }
    }

    /// Thumbnails asked for (more than [`Strip::thumbs`] has until they are all made).
    pub fn count(&self) -> u32 {
        self.count
    }

    /// The thumbnails made so far, in order: source time (100 ns units) and picture.
    pub fn thumbs(&self) -> Vec<(i64, Arc<Image>)> {
        self.shared.thumbs.lock().map(|t| t.clone()).unwrap_or_default()
    }
}

impl Drop for Strip {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }
}

fn fill(path: &Path, count: u32, height: u32, shared: &Shared, ready: &dyn Fn()) -> windows::core::Result<()> {
    let mut dec = Decoder::open(path)?;
    let (w, h) = fit_size(dec.width, dec.height, u32::MAX, height.max(1), false);
    // Time of the last frame read, and its thumbnail (a still part repeats it).
    let mut last: Option<(i64, Arc<Image>)> = None;
    for i in 0..count {
        if shared.cancel.load(Ordering::Relaxed) {
            break;
        }
        let time = thumb_time(i, count, dec.duration);
        let near = last.as_ref().map(|(t, _)| time - *t < READ_ON).unwrap_or(time < READ_ON);
        let mut frame = if near { dec.advance_to(time)? } else { dec.frame_at(time)? };
        if frame.is_none() && last.is_none() {
            frame = dec.next_frame()?;
        }
        if let Some(f) = frame {
            last = Some((f.time, Arc::new(resize(&f.image, w, h))));
        }
        let Some((_, thumb)) = &last else { break };
        if let Ok(mut t) = shared.thumbs.lock() {
            t.push((time, thumb.clone()));
        }
        ready();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbs_are_centred_in_their_slices() {
        assert_eq!(thumb_time(0, 4, 800), 100);
        assert_eq!(thumb_time(3, 4, 800), 700);
        assert_eq!(thumb_time(0, 0, 0), 0);
    }
}
