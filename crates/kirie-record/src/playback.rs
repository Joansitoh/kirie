//! Playback for the editor: a worker thread decodes the recording, paces the frames on the wall
//! clock and hands them over already edited and shrunk to the view size. The UI thread is told
//! with a posted message and picks the newest frame with [`Playback::take_frame`].
//!
//! Positions are always times of the original file; the cut parts are skipped while playing.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kirie_core::Image;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::decoder::{Decoder, Frame, MfThread};
use crate::edit::{render, EditList, MIN_SEGMENT};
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
    /// The file is an animated GIF (it plays in a loop unless told otherwise).
    pub gif: bool,
    /// Playing starts over at the end.
    pub looping: bool,
}

enum Cmd {
    Play,
    Pause,
    Seek(i64),
    Step(i32),
    View(u32, u32),
    Edits(EditList),
    Uncropped(bool),
    Looping(bool),
}

struct Shared {
    status: Mutex<Status>,
    frame: Mutex<Option<Image>>,
    /// The frame on screen as decoded, for "copy frame".
    full: Mutex<Option<Arc<Image>>>,
    /// The edits "copy frame" applies to it.
    edits: Mutex<Option<EditList>>,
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
        let shared = Arc::new(Shared {
            status: Mutex::new(Status::default()),
            frame: Mutex::new(None),
            full: Mutex::new(None),
            edits: Mutex::new(None),
        });
        let screen = Screen { shared: shared.clone(), notify: notify as isize, msg };
        std::thread::spawn(move || {
            let _mf = MfThread::start();
            match Decoder::open(&path) {
                Ok(dec) => Worker::new(screen, dec, view).run(rx),
                Err(_) => {
                    screen.set_status(|s| s.failed = true);
                    screen.post();
                }
            }
        });
        Playback { tx, shared }
    }

    /// Plays from the current position, or from the start of the result after its end.
    pub fn play(&self) {
        let _ = self.tx.send(Cmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Cmd::Pause);
    }

    /// Jumps to `time` (100 ns units); the frame there is shown even while paused, also when
    /// that part was cut out.
    pub fn seek(&self, time: i64) {
        let _ = self.tx.send(Cmd::Seek(time));
    }

    /// Pauses and moves `frames` forward (or back, when negative).
    pub fn step(&self, frames: i32) {
        let _ = self.tx.send(Cmd::Step(frames));
    }

    /// The largest size frames should have.
    pub fn set_view(&self, w: u32, h: u32) {
        let _ = self.tx.send(Cmd::View(w, h));
    }

    /// Plays with these edits from now on; the frame on screen is shown again with them.
    pub fn set_edits(&self, edits: EditList) {
        if let Ok(mut e) = self.shared.edits.lock() {
            *e = Some(edits.clone());
        }
        let _ = self.tx.send(Cmd::Edits(edits));
    }

    /// Shows the whole frame in spite of the crop (while the user is choosing it).
    pub fn show_uncropped(&self, on: bool) {
        let _ = self.tx.send(Cmd::Uncropped(on));
    }

    /// Starts over at the end instead of stopping.
    pub fn set_looping(&self, on: bool) {
        let _ = self.tx.send(Cmd::Looping(on));
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// The newest frame since the last call.
    pub fn take_frame(&self) -> Option<Image> {
        self.shared.frame.lock().ok()?.take()
    }

    /// The frame on screen at full size, with the edits applied.
    pub fn current_frame(&self) -> Option<Image> {
        let img = self.shared.full.lock().ok()?.clone()?;
        let edits = self.shared.edits.lock().ok()?.clone();
        Some(match edits {
            Some(e) => render(&img, &e, true),
            None => (*img).clone(),
        })
    }
}

// Dropping the `Playback` drops the sender: the worker sees the channel closed and exits.

/// Where the worker leaves its results.
struct Screen {
    shared: Arc<Shared>,
    notify: isize,
    msg: u32,
}

impl Screen {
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
}

/// A decoded frame at full size.
struct Still {
    time: i64,
    image: Arc<Image>,
}

impl From<Frame> for Still {
    fn from(f: Frame) -> Still {
        Still { time: f.time, image: Arc::new(f.image) }
    }
}

/// The decoder with the frame on screen and the one after it.
struct Film {
    dec: Decoder,
    current: Option<Still>,
    ahead: Option<Still>,
    /// There is nothing after `current`.
    eof: bool,
}

impl Film {
    /// Makes the frame shown at `time` the current one.
    fn go_to(&mut self, time: i64) -> bool {
        self.ahead = None;
        self.eof = false;
        match self.dec.frame_at(time) {
            Ok(Some(f)) => {
                self.current = Some(f.into());
                true
            }
            _ => {
                self.eof = true;
                false
            }
        }
    }

    /// Decodes the next frame, if it is not there yet.
    fn look_ahead(&mut self) {
        if self.ahead.is_none() && !self.eof {
            match self.dec.next_frame() {
                Ok(Some(f)) => self.ahead = Some(f.into()),
                _ => self.eof = true,
            }
        }
    }

    /// Moves to the next frame.
    fn advance(&mut self) -> bool {
        self.look_ahead();
        match self.ahead.take() {
            Some(s) => {
                self.current = Some(s);
                true
            }
            None => false,
        }
    }
}

/// Ties the wall clock to the recording while a kept part plays.
#[derive(Clone, Copy)]
struct Clock {
    /// Moment at which source time `base` is due.
    wall: Instant,
    base: i64,
    /// End of the part being played.
    end: i64,
    /// Percent.
    speed: u32,
}

impl Clock {
    /// When source time `t` is due.
    fn due(&self, t: i64) -> Instant {
        self.wall + Duration::from_nanos(wall_nanos(t - self.base, self.speed))
    }

    /// Source time due right now.
    fn now(&self) -> i64 {
        let hns = self.wall.elapsed().as_nanos() / 100 * self.speed as u128 / 100;
        self.base + hns as i64
    }
}

/// Real time that `t` (100 ns units of the recording) lasts at `speed` percent.
fn wall_nanos(t: i64, speed: u32) -> u64 {
    (t.max(0) as u128 * 10_000 / speed.max(1) as u128) as u64
}

/// The newest wish of each kind among the commands that piled up (the user drags faster than
/// frames decode).
#[derive(Default)]
struct Wishes {
    play: Option<bool>,
    seek: Option<i64>,
    step: i32,
    view: Option<(u32, u32)>,
    edits: Option<EditList>,
    uncropped: Option<bool>,
    looping: Option<bool>,
}

impl Wishes {
    fn add(&mut self, c: Cmd) {
        match c {
            Cmd::Play => self.play = Some(true),
            Cmd::Pause => self.play = Some(false),
            Cmd::Seek(t) => {
                self.seek = Some(t);
                self.step = 0;
            }
            Cmd::Step(n) => {
                self.step = self.step.saturating_add(n).clamp(-10, 10);
                self.play = None;
            }
            Cmd::View(w, h) => self.view = Some((w, h)),
            Cmd::Edits(e) => self.edits = Some(e),
            Cmd::Uncropped(on) => self.uncropped = Some(on),
            Cmd::Looping(on) => self.looping = Some(on),
        }
    }
}

/// A frame this late is not drawn, so the picture keeps up with the clock.
const LATE: Duration = Duration::from_millis(40);
/// Frames are not drawn more often than this (fast playback has far more of them)...
const REDRAW_MIN: Duration = Duration::from_millis(12);
/// ...nor less often, however late they are.
const REDRAW_MAX: Duration = Duration::from_millis(200);
/// Further behind than this, the clock waits for the decoder.
const GIVE_UP: Duration = Duration::from_millis(500);

struct Worker {
    screen: Screen,
    film: Film,
    duration: i64,
    view: (u32, u32),
    edits: EditList,
    uncropped: bool,
    looping: bool,
    /// `Some` while playing.
    clock: Option<Clock>,
    position: i64,
    /// The end was reached: "play" starts over.
    ended: bool,
    /// The current frame was skipped, not drawn.
    stale: bool,
    drawn: Instant,
}

impl Worker {
    fn new(screen: Screen, dec: Decoder, view: (u32, u32)) -> Worker {
        let duration = dec.duration;
        let looping = dec.gif;
        screen.set_status(|s| {
            s.width = dec.width;
            s.height = dec.height;
            s.duration = duration;
            s.gif = dec.gif;
            s.looping = looping;
        });
        Worker {
            screen,
            film: Film { dec, current: None, ahead: None, eof: false },
            duration,
            view,
            // Without a known length, the end of the file is the end.
            edits: EditList::whole(if duration > 0 { duration } else { i64::MAX / 2 }),
            uncropped: false,
            looping,
            clock: None,
            position: 0,
            ended: false,
            stale: false,
            drawn: Instant::now(),
        }
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        if self.film.advance() {
            self.show();
        } else {
            self.screen.set_status(|s| s.failed = true);
            self.screen.post();
        }
        loop {
            // Wait for a command, or until something is due.
            let first = match self.clock {
                None => match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                },
                Some(clock) => {
                    self.film.look_ahead();
                    let due = clock.due(self.next_event(&clock));
                    match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                        Ok(c) => Some(c),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            };
            match first {
                Some(c) => {
                    let mut wishes = Wishes::default();
                    wishes.add(c);
                    while let Ok(c) = rx.try_recv() {
                        wishes.add(c);
                    }
                    self.obey(wishes);
                }
                None => self.tick(),
            }
        }
    }

    fn obey(&mut self, w: Wishes) {
        let mut redraw = false;
        if let Some(view) = w.view {
            self.view = view;
            redraw = true;
        }
        if let Some(on) = w.uncropped {
            self.uncropped = on;
            redraw = true;
        }
        if let Some(on) = w.looping {
            self.looping = on;
            self.screen.set_status(|s| s.looping = on);
            self.screen.post();
        }
        if let Some(edits) = w.edits {
            let retimed = edits.segments != self.edits.segments || edits.speed != self.edits.speed;
            self.edits = edits;
            redraw = true;
            if retimed {
                self.ended = false;
                if w.seek.is_none() {
                    self.resume();
                }
            }
        }
        if let Some(t) = w.seek {
            let t = if self.duration > 0 { t.clamp(0, self.duration) } else { t.max(0) };
            self.ended = false;
            if self.film.go_to(t) {
                self.position = t;
            }
            redraw = true;
            self.resume();
        }
        if w.step != 0 {
            self.pause();
            self.step(w.step);
            redraw = true;
        }
        match w.play {
            Some(true) => self.play(),
            Some(false) => self.pause(),
            None => {}
        }
        if redraw {
            self.show();
        }
    }

    /// Draws the current frame.
    fn show(&mut self) {
        let Some(cur) = &self.film.current else { return };
        let img: &Image = &cur.image;
        let cropped = !self.uncropped;
        let plain =
            self.edits.covers.is_empty() && (!cropped || self.edits.visible(img.width, img.height) == img.rect());
        let edited;
        let src = if plain {
            img
        } else {
            edited = render(img, &self.edits, cropped);
            &edited
        };
        let (w, h) = fit_size(src.width, src.height, self.view.0.max(1), self.view.1.max(1), false);
        let small = resize(src, w, h);
        if let Ok(mut f) = self.screen.shared.frame.lock() {
            *f = Some(small);
        }
        if let Ok(mut f) = self.screen.shared.full.lock() {
            *f = Some(cur.image.clone());
        }
        let position = self.position;
        self.screen.set_status(|s| s.position = position);
        self.screen.post();
        self.stale = false;
        self.drawn = Instant::now();
    }

    /// Source time of the next thing to do while playing: the next frame, or the end of the part.
    fn next_event(&self, clock: &Clock) -> i64 {
        match &self.film.ahead {
            Some(a) => a.time.min(clock.end),
            // The last frame stays until the end of the file.
            None => {
                let last = self.film.current.as_ref().map(|c| c.time + 1).unwrap_or(0);
                clock.end.min(self.duration.max(last))
            }
        }
    }

    /// Plays from `t`, which must be the position shown.
    fn start_clock(&mut self, t: i64) {
        let end = self.edits.segment_at(t).map(|i| self.edits.segments[i].end).unwrap_or_else(|| self.edits.end());
        self.clock = Some(Clock { wall: Instant::now(), base: t, end, speed: self.edits.speed });
    }

    /// Shows the frame at `t` and plays on from there. Stops when there is none.
    fn jump(&mut self, t: i64) {
        if self.film.go_to(t) {
            self.position = t;
            self.show();
            self.start_clock(t);
        } else {
            self.stop();
        }
    }

    /// While playing: goes on after the position or the edits changed.
    fn resume(&mut self) {
        if self.clock.is_none() {
            return;
        }
        match self.edits.next_kept(self.position) {
            Some(t) if t == self.position => self.start_clock(t),
            Some(t) => self.jump(t),
            None => self.stop(),
        }
    }

    fn play(&mut self) {
        let next = if self.ended { None } else { self.edits.next_kept(self.position) };
        self.ended = false;
        match next {
            Some(t) if t == self.position => self.start_clock(t),
            Some(t) => self.jump(t),
            None => self.jump(self.edits.start()),
        }
        let playing = self.clock.is_some();
        self.screen.set_status(|s| s.playing = playing);
        self.screen.post();
    }

    fn pause(&mut self) {
        if let Some(clock) = self.clock.take() {
            // Between two frames: a long one goes on where it was.
            let latest = self.next_event(&clock).max(self.position);
            self.position = clock.now().clamp(self.position, latest);
        }
        let position = self.position;
        self.screen.set_status(|s| {
            s.playing = false;
            s.position = position;
        });
        if self.stale {
            self.show();
        }
        self.screen.post();
    }

    /// The end of the result.
    fn stop(&mut self) {
        self.clock = None;
        self.ended = true;
        self.position = if self.duration > 0 { self.edits.end().min(self.duration) } else { self.position };
        let position = self.position;
        self.screen.set_status(|s| {
            s.playing = false;
            s.position = position;
        });
        self.screen.post();
    }

    fn step(&mut self, frames: i32) {
        for _ in 0..frames.max(0) {
            if !self.film.advance() {
                break;
            }
        }
        for _ in frames.min(0)..0 {
            // Just before the current frame, the one before it is on screen.
            match self.film.current.as_ref().map(|c| c.time - 20_000) {
                Some(t) if t >= 0 => {
                    self.film.go_to(t);
                }
                _ => break,
            }
        }
        if let Some(c) = &self.film.current {
            self.position = c.time;
            self.ended = false;
        }
    }

    /// Something is due: the next frame, or the end of the part.
    fn tick(&mut self) {
        let Some(clock) = self.clock else { return };
        let event = self.next_event(&clock);
        let is_frame = event < clock.end && self.film.ahead.is_some();
        if is_frame {
            self.film.advance();
            self.position = event;
            let late = clock.due(event).elapsed();
            let since = self.drawn.elapsed();
            if late > GIVE_UP {
                self.clock = Some(Clock { wall: Instant::now(), base: event, ..clock });
                self.show();
            } else if (late > LATE || since < REDRAW_MIN) && since < REDRAW_MAX {
                self.stale = true;
            } else {
                self.show();
            }
            return;
        }
        if self.stale {
            self.show();
        }
        // `event < clock.end` here means that the file is over before the part is.
        let next = if event < clock.end { None } else { self.edits.next_kept(event) };
        match next {
            // A split without a cut: play straight through.
            Some(t) if t == event => {
                let end = self.edits.segment_at(t).map(|i| self.edits.segments[i].end).unwrap_or(clock.end + 1);
                self.clock = Some(Clock { end, ..clock });
            }
            Some(t) => self.jump(t),
            None if self.looping && self.edits.kept_time() >= MIN_SEGMENT / 5 => self.jump(self.edits.start()),
            None => self.stop(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_shortens_the_wait() {
        assert_eq!(wall_nanos(10_000_000, 100), 1_000_000_000);
        assert_eq!(wall_nanos(10_000_000, 200), 500_000_000);
        assert_eq!(wall_nanos(10_000_000, 50), 2_000_000_000);
        assert_eq!(wall_nanos(-5, 100), 0);
    }

    #[test]
    fn only_the_newest_wishes_count() {
        let mut w = Wishes::default();
        for c in [Cmd::Step(1), Cmd::Seek(5), Cmd::Seek(9), Cmd::Step(-1), Cmd::Step(-1), Cmd::View(3, 4)] {
            w.add(c);
        }
        assert_eq!((w.seek, w.step, w.play, w.view), (Some(9), -2, None, Some((3, 4))));
        w.add(Cmd::Pause);
        w.add(Cmd::Play);
        assert_eq!(w.play, Some(true));
    }
}
