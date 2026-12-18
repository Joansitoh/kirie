//! The recording thread: grabs the region with GDI at ~30 fps into one persistent bottom-up DIB,
//! draws the mouse pointer on top and feeds the frames to the encoder with timestamps taken
//! from a monotonic clock. Paused time is left out of the clock, so the video plays on
//! seamlessly across a pause.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kirie_core::win::bitmap_header;
use kirie_core::{Image, Rect};
use windows::Win32::Media::MediaFoundation::{MFShutdown, MFStartup, MFSTARTUP_LITE, MF_VERSION};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC, SelectObject,
    SetBrushOrgEx, SetStretchBltMode, StretchBlt, BITMAPINFO, DIB_RGB_COLORS, HALFTONE, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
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

fn record(job: &Job) -> WorkerResult {
    let enc = match Encoder::create(&job.path, job.out_w, job.out_h) {
        Ok(e) => e,
        Err(e) => return WorkerResult::Failed(e.message()),
    };
    let Some(mut grab) = Grabber::new(job.region, job.out_w as i32, job.out_h as i32, job.pointer) else {
        return WorkerResult::Failed("CreateDIBSection".into());
    };
    if grab.frame().len() < enc.frame_bytes() {
        return WorkerResult::Failed("frame size".into());
    }
    let timer = Pacer::new();
    let shared = &job.shared;
    // Active time = `acc` + time since `seg_start` while running.
    let mut acc: i64 = 0;
    let mut seg_start = Instant::now();
    let mut running = true;
    let mut next: i64 = 0;
    let mut last: i64 = 0;
    let mut thumb: Option<Image> = None;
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
        if let Err(e) = enc.write(grab.frame(), now, FRAME_100NS) {
            return WorkerResult::Failed(e.message());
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

/// Persistent GDI capture surface for one region.
struct Grabber {
    screen: HDC,
    mem: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    src: Rect,
    w: i32,
    h: i32,
    /// Draw the mouse pointer on top of every frame.
    pointer: bool,
    /// Hotspot of the last pointer shape seen.
    cursor: Option<(HCURSOR, i32, i32)>,
}

impl Grabber {
    fn new(src: Rect, w: i32, h: i32, pointer: bool) -> Option<Grabber> {
        unsafe {
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return None;
            }
            let mem = CreateCompatibleDC(screen);
            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader = bitmap_header(w, h);
            // Positive height: bottom-up rows, the layout Media Foundation expects for RGB32.
            bmi.bmiHeader.biHeight = h;
            let mut bits: *mut c_void = null_mut();
            let bmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() || bits.is_null() || mem.is_null() {
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                if !mem.is_null() {
                    DeleteDC(mem);
                }
                ReleaseDC(null_mut(), screen);
                return None;
            }
            let old = SelectObject(mem, bmp);
            if w != src.w || h != src.h {
                SetStretchBltMode(mem, HALFTONE);
                SetBrushOrgEx(mem, 0, 0, null_mut());
            }
            Some(Grabber { screen, mem, bmp, old, bits: bits as *mut u8, src, w, h, pointer, cursor: None })
        }
    }

    fn scaled(&self) -> bool {
        self.w != self.src.w || self.h != self.src.h
    }

    /// Copies the current screen contents of the region (plus the pointer, if wanted) into the DIB.
    fn grab(&mut self) {
        let s = self.src;
        unsafe {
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

    /// The bottom-up BGRX frame.
    fn frame(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, (self.w * self.h * 4) as usize) }
    }

    /// Top-down, opaque copy of the current frame.
    fn to_image(&self) -> Image {
        let (w, h) = (self.w as usize, self.h as usize);
        let src = unsafe { std::slice::from_raw_parts(self.bits as *const u32, w * h) };
        let mut img = Image::new(self.w as u32, self.h as u32);
        for y in 0..h {
            let s = &src[(h - 1 - y) * w..(h - y) * w];
            for (d, p) in img.pixels[y * w..(y + 1) * w].iter_mut().zip(s) {
                *d = *p | 0xFF00_0000;
            }
        }
        img
    }
}

impl Drop for Grabber {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.mem);
            ReleaseDC(null_mut(), self.screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hns_units() {
        assert_eq!(hns(Duration::from_millis(1)), 10_000);
        assert_eq!(hns(Duration::from_secs(1)), 10_000_000);
    }
}
