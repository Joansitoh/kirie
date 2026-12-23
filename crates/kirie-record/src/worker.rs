//! The recording thread: grabs the region with GDI at ~30 fps into a persistent DIB, draws the
//! mouse pointer on top and feeds the frames to the encoder with timestamps taken from a
//! monotonic clock. Paused time is left out of the clock, so the video plays on seamlessly
//! across a pause.
//!
//! While nothing moves on the screen there is nothing to encode: see [`Pace`].

use std::mem::{size_of, zeroed};
use std::ops::Range;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kirie_core::raster::polygon_mask;
use kirie_core::win::create_dib;
use kirie_core::{Image, Rect};
use windows::Win32::Media::MediaFoundation::{MFShutdown, MFStartup, MFSTARTUP_LITE, MF_VERSION};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC, SelectObject, SetBrushOrgEx,
    SetStretchBltMode, StretchBlt, HALFTONE, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows_sys::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, Sleep, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
    TIMER_ALL_ACCESS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, PostMessageW, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, HCURSOR, ICONINFO,
};

use crate::encoder::{Encoder, FRAME_100NS};

pub const CMD_RUN: u8 = 0;
pub const CMD_PAUSE: u8 = 1;
pub const CMD_STOP: u8 = 2;
pub const CMD_DISCARD: u8 = 3;

/// State shared between the UI thread and the recording thread.
pub struct Shared {
    /// One of the `CMD_*` values, written by the UI.
    pub cmd: AtomicU8,
    /// Recorded (active) time so far in 100 ns units, written by the recorder.
    pub elapsed: AtomicI64,
}

impl Shared {
    pub fn new() -> Self {
        Shared { cmd: AtomicU8::new(CMD_RUN), elapsed: AtomicI64::new(0) }
    }

    pub fn set(&self, cmd: u8) {
        self.cmd.store(cmd, Ordering::Release);
    }

    pub fn elapsed(&self) -> i64 {
        self.elapsed.load(Ordering::Relaxed)
    }
}

/// What the UI asked for.
pub struct Job {
    /// Screen rectangle to record (physical pixels).
    pub region: Rect,
    /// Outline of a freeform area, as fractions of the region: the rest of the frame is black.
    /// Empty to record all of it.
    pub shape: Vec<(f32, f32)>,
    /// Encoded frame size (even; smaller than the region when it had to be scaled down).
    pub out_w: u32,
    pub out_h: u32,
    pub path: PathBuf,
    /// Draw the mouse pointer into every frame.
    pub pointer: bool,
    pub shared: Arc<Shared>,
    /// Window that receives `msg` when the thread is done.
    pub notify: isize,
    pub msg: u32,
}

pub enum WorkerResult {
    Saved { path: PathBuf, thumb: Image, duration: i64 },
    Discarded,
    Failed(String),
}

/// `Duration` in 100 ns units.
fn hns(d: Duration) -> i64 {
    (d.as_nanos() / 100) as i64
}

/// Thread entry point.
pub fn run(job: Job) -> WorkerResult {
    let com = unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) };
    let result = match unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) } {
        Ok(()) => {
            let r = record(&job);
            unsafe {
                let _ = MFShutdown();
            }
            r
        }
        Err(e) => WorkerResult::Failed(e.message()),
    };
    if com >= 0 {
        unsafe { CoUninitialize() };
    }
    if matches!(result, WorkerResult::Discarded | WorkerResult::Failed(_)) {
        let _ = std::fs::remove_file(&job.path);
    }
    unsafe {
        PostMessageW(job.notify as HWND, job.msg, 0, 0);
    }
    result
}

/// Decides which frames are worth encoding.
struct Pace {
    /// Equal frames in a row, up to now.
    still: u32,
    /// When the last frame was encoded.
    written: Option<i64>,
}

/// Equal frames encoded after a change (half a second): the first ones of a new picture are
/// rough, and the encoder sharpens it with the next.
const SETTLE: u32 = 15;
/// A still picture is encoded again this often (0.5 s), so players can seek inside it.
const KEEP: i64 = 5_000_000;

impl Pace {
    fn new() -> Pace {
        Pace { still: 0, written: None }
    }

    /// `true` if the frame grabbed at `now` has to be encoded.
    fn wants(&mut self, now: i64, unchanged: bool) -> bool {
        self.still = if unchanged { self.still.saturating_add(1) } else { 0 };
        let due = match self.written {
            Some(t) => now - t >= KEEP,
            None => true,
        };
        if self.still <= SETTLE || due {
            self.written = Some(now);
            return true;
        }
        false
    }
}

fn record(job: &Job) -> WorkerResult {
    let mut enc = match Encoder::create(&job.path, job.out_w, job.out_h) {
        Ok(e) => e,
        Err(e) => return WorkerResult::Failed(e.message()),
    };
    let (w, h) = (job.out_w as i32, job.out_h as i32);
    let Some(mut grab) = Grabber::new(job.region, w, h, job.pointer) else {
        return WorkerResult::Failed("CreateDIBSection".into());
    };
    grab.hidden = outside(&job.shape, w, h);
    let timer = Pacer::new();
    let shared = &job.shared;
    // Active time = `acc` + time since `seg_start` while running.
    let mut acc: i64 = 0;
    let mut seg_start = Instant::now();
    let mut running = true;
    let mut next: i64 = 0;
    let mut last: i64 = 0;
    let mut thumb: Option<Image> = None;
    let mut pace = Pace::new();
    loop {
        match shared.cmd.load(Ordering::Acquire) {
            CMD_STOP => break,
            CMD_DISCARD => return WorkerResult::Discarded,
            CMD_PAUSE => {
                if running {
                    acc += hns(seg_start.elapsed());
                    running = false;
                }
                timer.wait(20 * 10_000);
                continue;
            }
            _ => {
                if !running {
                    seg_start = Instant::now();
                    running = true;
                }
            }
        }
        let now = acc + hns(seg_start.elapsed());
        shared.elapsed.store(now, Ordering::Relaxed);
        if now < next {
            timer.wait(next - now);
            continue;
        }
        grab.grab();
        if thumb.is_none() {
            thumb = Some(grab.to_image());
        }
        if pace.wants(now, grab.unchanged()) {
            if let Err(e) = enc.write(grab.frame(), now, FRAME_100NS) {
                return WorkerResult::Failed(e.message());
            }
        }
        last = now;
        // Stay on the 30 fps grid; skip slots we fell behind on (timestamps stay real).
        while next <= now {
            next += FRAME_100NS;
        }
    }
    if thumb.is_none() {
        // Stopped before the first frame: write one so the file is valid.
        grab.grab();
        thumb = Some(grab.to_image());
        if let Err(e) = enc.write(grab.frame(), 0, FRAME_100NS) {
            return WorkerResult::Failed(e.message());
        }
    } else if pace.written.is_some_and(|t| t < last) {
        // The video lasts until here, even if nothing moved at the end.
        if let Err(e) = enc.write(grab.frame(), last, FRAME_100NS) {
            return WorkerResult::Failed(e.message());
        }
    }
    drop(grab);
    match enc.finish() {
        Ok(()) => WorkerResult::Saved {
            path: job.path.clone(),
            thumb: thumb.unwrap_or_default(),
            duration: last + FRAME_100NS,
        },
        Err(e) => WorkerResult::Failed(e.message()),
    }
}

/// Precise waits: a high-resolution waitable timer where available (Windows 10 1803+), plain
/// `Sleep` otherwise.
struct Pacer {
    timer: HANDLE,
}

impl Pacer {
    fn new() -> Self {
        let timer =
            unsafe { CreateWaitableTimerExW(null(), null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS) };
        Pacer { timer }
    }

    /// Waits `t` (100 ns units, at least ~1 ms).
    fn wait(&self, t: i64) {
        let t = t.clamp(10_000, 1_000_000);
        unsafe {
            if !self.timer.is_null() {
                let due: i64 = -t;
                if SetWaitableTimer(self.timer, &due, 0, None, null(), 0) != 0 {
                    WaitForSingleObject(self.timer, 1000);
                    return;
                }
            }
            Sleep((t / 10_000) as u32);
        }
    }
}

impl Drop for Pacer {
    fn drop(&mut self) {
        if !self.timer.is_null() {
            unsafe { CloseHandle(self.timer) };
        }
    }
}

/// A top-down 32-bit bitmap.
struct Surface {
    bmp: HBITMAP,
    bits: *mut u32,
}

impl Surface {
    fn new(w: i32, h: i32) -> Option<Surface> {
        let (bmp, bits) = create_dib(w, h);
        if bmp.is_null() {
            return None;
        }
        let s = Surface { bmp, bits };
        (!bits.is_null()).then_some(s)
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.bmp) };
    }
}

/// Runs of pixels (in row order) of a `w`×`h` frame that `shape`, an outline in fractions of the
/// frame, leaves out. None when there is no outline.
fn outside(shape: &[(f32, f32)], w: i32, h: i32) -> Vec<Range<usize>> {
    if shape.len() < 3 {
        return Vec::new();
    }
    let pts: Vec<(f32, f32)> = shape.iter().map(|&(x, y)| (x * w as f32, y * h as f32)).collect();
    let inside = polygon_mask(&pts, Rect::new(0, 0, w, h)).data;
    let mut runs = Vec::new();
    let mut at = 0;
    for part in inside.chunk_by(|a, b| a == b) {
        if part[0] == 0 {
            runs.push(at..at + part.len());
        }
        at += part.len();
    }
    runs
}

/// Persistent GDI capture surface for one region. Frames go to two bitmaps in turns, so each
/// can be compared with the one before without copying it.
struct Grabber {
    screen: HDC,
    mem: HDC,
    frames: [Surface; 2],
    /// The one with the newest frame.
    now: usize,
    /// Frames grabbed, up to two.
    grabbed: u8,
    old: HGDIOBJ,
    src: Rect,
    w: i32,
    h: i32,
    /// Draw the mouse pointer on top of every frame.
    pointer: bool,
    /// Runs of pixels painted black in every frame.
    hidden: Vec<Range<usize>>,
    /// Hotspot of the last pointer shape seen.
    cursor: Option<(HCURSOR, i32, i32)>,
}

impl Grabber {
    fn new(src: Rect, w: i32, h: i32, pointer: bool) -> Option<Grabber> {
        let frames = [Surface::new(w, h)?, Surface::new(w, h)?];
        unsafe {
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return None;
            }
            let mem = CreateCompatibleDC(screen);
            if mem.is_null() {
                ReleaseDC(null_mut(), screen);
                return None;
            }
            let old = SelectObject(mem, frames[0].bmp);
            if w != src.w || h != src.h {
                SetStretchBltMode(mem, HALFTONE);
                SetBrushOrgEx(mem, 0, 0, null_mut());
            }
            let hidden = Vec::new();
            Some(Grabber { screen, mem, frames, now: 0, grabbed: 0, old, src, w, h, pointer, hidden, cursor: None })
        }
    }

    fn scaled(&self) -> bool {
        self.w != self.src.w || self.h != self.src.h
    }

    /// Copies the current screen contents of the region (plus the pointer, if wanted) into the DIB.
    fn grab(&mut self) {
        let s = self.src;
        self.now ^= 1;
        self.grabbed = (self.grabbed + 1).min(2);
        unsafe {
            SelectObject(self.mem, self.frames[self.now].bmp);
            // No CAPTUREBLT: with it, every frame makes the real pointer flicker.
            if self.scaled() {
                StretchBlt(self.mem, 0, 0, self.w, self.h, self.screen, s.x, s.y, s.w, s.h, SRCCOPY);
            } else {
                BitBlt(self.mem, 0, 0, self.w, self.h, self.screen, s.x, s.y, SRCCOPY);
            }
            if self.pointer {
                self.draw_cursor();
            }
            GdiFlush();
            if !self.hidden.is_empty() {
                let frame = std::slice::from_raw_parts_mut(self.frames[self.now].bits, (self.w * self.h) as usize);
                for run in &self.hidden {
                    frame[run.clone()].fill(0);
                }
            }
        }
    }

    unsafe fn draw_cursor(&mut self) {
        let mut ci: CURSORINFO = zeroed();
        ci.cbSize = size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 || ci.flags & CURSOR_SHOWING == 0 || ci.hCursor.is_null() {
            return;
        }
        let (hx, hy) = match self.cursor {
            Some((h, x, y)) if h == ci.hCursor => (x, y),
            _ => {
                let mut ii: ICONINFO = zeroed();
                let (x, y) = if GetIconInfo(ci.hCursor, &mut ii) != 0 {
                    if !ii.hbmMask.is_null() {
                        DeleteObject(ii.hbmMask);
                    }
                    if !ii.hbmColor.is_null() {
                        DeleteObject(ii.hbmColor);
                    }
                    (ii.xHotspot as i32, ii.yHotspot as i32)
                } else {
                    (0, 0)
                };
                self.cursor = Some((ci.hCursor, x, y));
                (x, y)
            }
        };
        let s = self.src;
        let (px, py) = (ci.ptScreenPos.x - s.x, ci.ptScreenPos.y - s.y);
        let (px, py) = if self.scaled() {
            ((px as i64 * self.w as i64 / s.w as i64) as i32, (py as i64 * self.h as i64 / s.h as i64) as i32)
        } else {
            (px, py)
        };
        let (x, y) = (px - hx, py - hy);
        // Skip pointers entirely outside the frame.
        if x > self.w || y > self.h || x < -256 || y < -256 {
            return;
        }
        DrawIconEx(self.mem, x, y, ci.hCursor, 0, 0, 0, null_mut(), DI_NORMAL);
    }

    fn pixels(&self, i: usize) -> &[u32] {
        unsafe { std::slice::from_raw_parts(self.frames[i].bits, (self.w * self.h) as usize) }
    }

    /// The newest frame, as top-down BGRX rows.
    fn frame(&self) -> &[u32] {
        self.pixels(self.now)
    }

    /// `true` when the newest frame is the same as the one before.
    fn unchanged(&self) -> bool {
        self.grabbed == 2 && self.pixels(0) == self.pixels(1)
    }

    /// Opaque copy of the current frame.
    fn to_image(&self) -> Image {
        let pixels = self.frame().iter().map(|p| p | 0xFF00_0000).collect();
        Image { width: self.w as u32, height: self.h as u32, pixels }
    }
}

impl Drop for Grabber {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            DeleteDC(self.mem);
            ReleaseDC(null_mut(), self.screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_screens_are_rarely_encoded() {
        let mut p = Pace::new();
        let mut times = Vec::new();
        for i in 0..90i64 {
            // Something moves in the first frame and in the one at 2 s.
            if p.wants(i * FRAME_100NS, i != 0 && i != 60) {
                times.push(i);
            }
        }
        let settling: Vec<i64> = (0..=15).collect();
        assert_eq!(times[..16], settling);
        assert_eq!(times[16..19], [31, 47, 60]);
        assert_eq!(times.len(), 16 + 2 + 16);
    }

    #[test]
    fn only_the_outline_is_kept() {
        assert!(outside(&[], 4, 4).is_empty());
        // The left half of a 4x2 frame.
        let half = [(0.0, 0.0), (0.5, 0.0), (0.5, 1.0), (0.0, 1.0)];
        assert_eq!(outside(&half, 4, 2), [2..4, 6..8]);
        // Runs go on from one row to the next.
        let middle = [(0.25, 0.0), (0.75, 0.0), (0.75, 1.0), (0.25, 1.0)];
        assert_eq!(outside(&middle, 4, 2), [0..1, 3..5, 7..8]);
    }

    #[test]
    fn hns_units() {
        assert_eq!(hns(Duration::from_millis(1)), 10_000);
        assert_eq!(hns(Duration::from_secs(1)), 10_000_000);
    }
}
