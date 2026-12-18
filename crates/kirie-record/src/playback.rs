//! Video playback for the editor: a worker thread decodes the MP4, paces the frames on the
//! wall clock and hands them over already shrunk to the view size. The UI thread is told with
//! a posted message and picks the newest frame with [`Playback::take_frame`].

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kirie_core::Image;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::decoder::{Decoder, MfThread};
use crate::scale::{fit_size, resize};

/// Player state shown by the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Video size (0 until the file is open).
    pub width: u32,
    pub height: u32,
    /// 100 ns units.
    pub duration: i64,
    pub position: i64,
    pub playing: bool,
    /// The file could not be opened or decoded.
    pub failed: bool,
}

enum Cmd {
    Play,
    Pause,
    Seek(i64),
    View(u32, u32),
}

struct Shared {
    status: Mutex<Status>,
    frame: Mutex<Option<Image>>,
    /// Full-size copy of the frame on screen, for "copy frame".
    full: Mutex<Option<Image>>,
}

pub struct Playback {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
}

impl Playback {
    /// Opens `path` and shows its first frame, shrunk to fit `view` (physical pixels).
    /// `msg` is posted to `notify` whenever a new frame or status is ready.
    pub fn open(path: PathBuf, view: (u32, u32), notify: HWND, msg: u32) -> Playback {
        let (tx, rx) = channel();
        let shared =
            Arc::new(Shared { status: Mutex::new(Status::default()), frame: Mutex::new(None), full: Mutex::new(None) });
        let worker = Worker { shared: shared.clone(), notify: notify as isize, msg, view };
        std::thread::spawn(move || worker.run(path, rx));
        Playback { tx, shared }
    }

    pub fn play(&self) {
        let _ = self.tx.send(Cmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }

    /// Jumps to `time` (100 ns units); the frame there is shown even while paused.
    pub fn seek(&self, time: i64) {
        let _ = self.tx.send(Cmd::Seek(time));
    }

    /// The largest size frames should have.
    pub fn set_view(&self, w: u32, h: u32) {
        let _ = self.tx.send(Cmd::View(w, h));
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// The newest frame since the last call.
    pub fn take_frame(&self) -> Option<Image> {
        self.shared.frame.lock().ok()?.take()
    }

    /// The frame on screen at full size.
    pub fn current_frame(&self) -> Option<Image> {
        self.shared.full.lock().ok()?.clone()
    }
}

// Dropping the `Playback` drops the sender: the worker sees the channel closed and exits.

struct Worker {
    shared: Arc<Shared>,
    notify: isize,
    msg: u32,
    view: (u32, u32),
}

impl Worker {
    fn post(&self) {
        unsafe {
            PostMessageW(self.notify as HWND, self.msg, 0, 0);
        }
    }

    fn set_status(&self, f: impl FnOnce(&mut Status)) {
        if let Ok(mut s) = self.shared.status.lock() {
            f(&mut s);
        }
    }

    fn show(&self, img: &Image, time: i64) {
        let (w, h) = fit_size(img.width, img.height, self.view.0.max(1), self.view.1.max(1), false);
        let small = resize(img, w, h);
        if let Ok(mut f) = self.shared.frame.lock() {
            *f = Some(small);
        }
        if let Ok(mut f) = self.shared.full.lock() {
            *f = Some(img.clone());
        }
        self.set_status(|s| s.position = time);
        self.post();
    }

    fn run(mut self, path: PathBuf, rx: Receiver<Cmd>) {
        let _mf = MfThread::start();
        let mut dec = match Decoder::open(&path) {
            Ok(d) => d,
            Err(_) => {
                self.set_status(|s| s.failed = true);
                self.post();
                return;
            }
        };
        let (w, h, duration) = (dec.width, dec.height, dec.duration);
        self.set_status(|s| {
            s.width = w;
            s.height = h;
            s.duration = duration;
        });
        // Last decoded frame (full size) and its time.
        let mut current: Option<(i64, Image)> = None;
        if let Ok(Some(f)) = dec.next_frame() {
            self.show(&f.image, f.time);
            current = Some((f.time, f.image));
        } else {
            self.post();
        }
        let mut playing = false;
        // The decoder reached the end: "play" starts over.
        let mut ended = false;
        // Wall-clock instant that corresponds to video time `base`.
        let mut clock = (Instant::now(), 0i64);
        let mut ahead: Option<(i64, Image)> = None;
        loop {
            // Wait for a command, or until the next frame is due.
            let cmd = if !playing {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                }
            } else if let Some((t, _)) = &ahead {
                let due = clock.0 + Duration::from_nanos(((*t - clock.1).max(0) as u64) * 100);
                let wait = due.saturating_duration_since(Instant::now());
                match rx.recv_timeout(wait) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match rx.try_recv() {
                    Ok(c) => Some(c),
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                }
            };
            match cmd {
                Some(Cmd::Play) => {
                    if ended {
                        ended = false;
                        ahead = None;
                        if let Ok(Some(f)) = dec.frame_at(0) {
                            self.show(&f.image, f.time);
                            current = Some((f.time, f.image));
                        }
                    }
                    let base = current.as_ref().map(|(t, _)| *t).unwrap_or(0);
                    clock = (Instant::now(), base);
                    playing = true;
                    self.set_status(|s| s.playing = true);
                    self.post();
                    continue;
                }
                Some(Cmd::Pause) => {
                    playing = false;
                    self.set_status(|s| s.playing = false);
                    self.post();
                    continue;
                }
                Some(Cmd::Seek(mut t)) => {
                    // Only the newest seek matters while the user drags.
                    let mut resume = None;
                    while let Ok(c) = rx.try_recv() {
                        match c {
                            Cmd::Seek(n) => t = n,
                            Cmd::View(w, h) => self.view = (w, h),
                            Cmd::Play => resume = Some(true),
                            Cmd::Pause => resume = Some(false),
                        }
                    }
                    if let Some(p) = resume {
                        playing = p;
                        self.set_status(|s| s.playing = p);
                    }
                    ahead = None;
                    ended = false;
                    if let Ok(Some(f)) = dec.frame_at(t.clamp(0, duration.max(0))) {
                        self.show(&f.image, f.time);
                        clock = (Instant::now(), f.time);
                        current = Some((f.time, f.image));
                    }
                    continue;
                }
                Some(Cmd::View(w, h)) => {
                    self.view = (w, h);
                    if let Some((t, img)) = &current {
                        self.show(img, *t);
                    }
                    continue;
                }
                None => {}
            }
            // Playing: show the frame that is due, then decode the next one.
            if let Some((t, img)) = ahead.take() {
                self.show(&img, t);
                current = Some((t, img));
            }
            match dec.next_frame() {
                Ok(Some(f)) => ahead = Some((f.time, f.image)),
                _ => {
                    playing = false;
                    ended = true;
                    self.set_status(|s| {
                        s.playing = false;
                        s.position = duration.max(s.position);
                    });
                    self.post();
                }
            }
        }
    }
}
