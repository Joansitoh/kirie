//! The recording session on screen: a thin coloured frame around the region, a small control
//! bar (start, pause/resume, stop, discard, elapsed time) and the 3-2-1 countdown. All three
//! windows are excluded from screen capture.
//!
//! The session lives in a thread-local; window procedures only record what happened and queue
//! the actual work with [`defer`], so no handler touches another window's state re-entrantly.

use std::cell::RefCell;
use std::mem::zeroed;
use std::ptr::null_mut;
use std::sync::Arc;
use std::thread::JoinHandle;

use kirie_core::icons::{self, Icon};
use kirie_core::raster::polygon_mask;
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::Palette;
use kirie_core::ui::button_bg;
use kirie_core::win::{
    create_window, defer, dp, dpf, dwm_set, force_foreground, handler, rect_from_win, set_corners, set_dark_mode,
    x_lparam, y_lparam, BackBuffer, WindowProc, WindowSpec, DWMWA_BORDER_COLOR, DWMWCP_ROUND, WM_MOUSELEAVE,
};
use kirie_core::{Canvas, Color, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
    ScreenToClient, SetWindowRgn, PAINTSTRUCT, RGN_DIFF,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, GetClientRect, IsWindow, KillTimer, SetTimer, SetWindowDisplayAffinity, ShowWindow, CS_DROPSHADOW,
    HTCAPTION, HTCLIENT, HTTRANSPARENT, IDC_ARROW, MA_NOACTIVATE, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE,
    WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_TIMER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::encoder::{MAX_H, MAX_W};
use crate::strings::s;
use crate::worker::{self, Job, Shared, WorkerResult, CMD_DISCARD, CMD_PAUSE, CMD_RUN, CMD_STOP};
use crate::{Outcome, Recording};

const WM_RECORD_DONE: u32 = WM_APP + 40;
const TIMER_TICK: usize = 1;
const TIMER_COUNT: usize = 2;
const COUNTDOWN: u32 = 3;
/// Smallest region recorded (smaller selections grow around their centre).
const MIN_SIZE: i32 = 32;

const RED: Color = Color::hex(0xE81123);
const AMBER: Color = Color::hex(0xFFB900);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Ready,
    Countdown,
    Recording,
    Paused,
    Finishing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Start,
    Pause,
    Stop,
    Discard,
}

struct Session {
    region: Rect,
    out: (u32, u32),
    pal: Palette,
    dpi: u32,
    phase: Phase,
    countdown: u32,
    frame: HWND,
    bar: HWND,
    count: HWND,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<WorkerResult>>,
    /// The video goes straight to its final folder (settings: auto-save).
    auto_save: bool,
    on_done: fn(Outcome),
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Session) -> R) -> Option<R> {
    SESSION.with(|s| s.borrow_mut().as_mut().map(f))
}

pub fn is_active() -> bool {
    SESSION.with(|s| s.borrow().is_some())
}

/// Brings the control bar to the front (used when recording is requested again).
pub fn focus() {
    if let Some((bar, phase)) = with(|s| (s.bar, s.phase)) {
        if matches!(phase, Phase::Ready | Phase::Countdown) {
            force_foreground(bar);
        }
    }
}

/// Clamps, enlarges if tiny, and rounds the size down to even numbers (H.264 needs even
/// dimensions).
pub fn normalize_region(r: Rect, bounds: Rect) -> Rect {
    let mut r = r.intersect(&bounds);
    if r.is_empty() {
        return r;
    }
    if r.w < MIN_SIZE || r.h < MIN_SIZE {
        let (cx, cy) = r.center();
        let w = r.w.max(MIN_SIZE).min(bounds.w);
        let h = r.h.max(MIN_SIZE).min(bounds.h);
        let x = (cx - w / 2).clamp(bounds.x, bounds.right() - w);
        let y = (cy - h / 2).clamp(bounds.y, bounds.bottom() - h);
        r = Rect::new(x, y, w, h);
    }
    Rect::new(r.x, r.y, r.w & !1, r.h & !1)
}

/// Encoded frame size: the region itself, or scaled down to what the encoder supports.
pub fn output_size(w: i32, h: i32) -> (u32, u32) {
    let (w, h) = (w.max(2) as u32, h.max(2) as u32);
    let s = (MAX_W as f64 / w as f64).min(MAX_H as f64 / h as f64).min(1.0);
    let ow = ((w as f64 * s).floor() as u32 & !1).max(2);
    let oh = ((h as f64 * s).floor() as u32 & !1).max(2);
    (ow, oh)
}

fn exclude_from_capture(hwnd: HWND) {
    // Windows 10 2004+; older systems simply show the windows (they sit outside the region).
    unsafe {
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    }
}

fn invalidate(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
}

fn destroy(hwnd: HWND) {
    if !hwnd.is_null() && unsafe { IsWindow(hwnd) } != 0 {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}

/// Starts a session for `region` (screen coordinates). Returns `false` if one is already
/// running or the region is empty.
pub fn start(region: Rect, pal: Palette, on_done: fn(Outcome)) -> bool {
    if is_active() {
        focus();
        return false;
    }
    let region = normalize_region(region, kirie_capture::virtual_screen());
    if region.w < 2 || region.h < 2 {
        return false;
    }
    let mons = kirie_capture::monitors();
    let (cx, cy) = region.center();
    let mon = mons.iter().find(|m| m.rect.contains(cx, cy)).or_else(|| mons.first()).copied();
    let (work, dpi) = match mon {
        Some(m) => (m.work, m.dpi),
        None => (region, 96),
    };
    let border = dp(2.0, dpi).max(2);
    let frame = create_frame(region, border);
    let bar = create_bar(region, border, work, pal, dpi);
    if bar.is_null() {
        destroy(frame);
        return false;
    }
    SESSION.with(|s| {
        *s.borrow_mut() = Some(Session {
            region,
            out: output_size(region.w, region.h),
            pal,
            dpi,
            phase: Phase::Ready,
            countdown: 0,
            frame,
            bar,
            count: null_mut(),
            shared: Arc::new(Shared::new()),
            worker: None,
            auto_save: true,
            on_done,
        })
    });
    sync_ui();
    unsafe {
        if !frame.is_null() {
            ShowWindow(frame, SW_SHOWNOACTIVATE);
        }
        ShowWindow(bar, SW_SHOW);
    }
    force_foreground(bar);
    true
}

/// Pushes the session phase to the frame colour and the control bar.
fn sync_ui() {
    let Some((phase, frame, bar, pal, shared)) = with(|s| (s.phase, s.frame, s.bar, s.pal, s.shared.clone())) else {
        return;
    };
    let color = match phase {
        Phase::Recording => RED,
        Phase::Paused => AMBER,
        _ => pal.accent,
    };
    if let Some(f) = unsafe { handler::<FrameWin>(frame) } {
        f.color = color;
        invalidate(frame);
    }
    if let Some(b) = unsafe { handler::<BarWin>(bar) } {
        b.phase = phase;
        b.shared = shared;
        b.timer_text = elapsed_text(b.shared.elapsed());
        invalidate(bar);
    }
}

fn click(b: Btn) {
    let Some(phase) = with(|s| s.phase) else { return };
    match (b, phase) {
        (Btn::Start, Phase::Ready) => begin_countdown(),
        (Btn::Pause, Phase::Recording) => set_cmd(Phase::Paused, CMD_PAUSE),
        (Btn::Pause, Phase::Paused) => set_cmd(Phase::Recording, CMD_RUN),
        (Btn::Stop, Phase::Recording | Phase::Paused) => stop(CMD_STOP),
        (Btn::Discard, Phase::Ready | Phase::Countdown) => cancel(),
        (Btn::Discard, Phase::Recording | Phase::Paused) => stop(CMD_DISCARD),
        _ => {}
    }
}

fn set_cmd(phase: Phase, cmd: u8) {
    with(|s| {
        s.phase = phase;
        s.shared.set(cmd);
    });
    sync_ui();
}

fn begin_countdown() {
    let Some((region, pal, dpi, bar)) = with(|s| (s.region, s.pal, s.dpi, s.bar)) else { return };
    let count = create_countdown(region, pal, dpi);
    with(|s| {
        s.phase = Phase::Countdown;
        s.countdown = COUNTDOWN;
        s.count = count;
    });
    unsafe {
        if !count.is_null() {
            ShowWindow(count, SW_SHOWNOACTIVATE);
        }
        SetTimer(bar, TIMER_COUNT, 1000, None);
    }
    sync_ui();
}

fn countdown_tick() {
    let Some((n, count, bar)) = with(|s| {
        s.countdown = s.countdown.saturating_sub(1);
        (s.countdown, s.count, s.bar)
    }) else {
        return;
    };
    if n > 0 {
        if let Some(c) = unsafe { handler::<CountWin>(count) } {
            c.n = n;
            invalidate(count);
        }
        return;
    }
    unsafe { KillTimer(bar, TIMER_COUNT) };
    destroy(count);
    with(|s| s.count = null_mut());
    begin_recording();
}

fn begin_recording() {
    let Some((region, out, bar, shared)) = with(|s| (s.region, s.out, s.bar, s.shared.clone())) else { return };
    let prefs = kirie_core::settings::current();
    let (auto_save, pointer) = (prefs.record_auto_save, prefs.record_pointer);
    with(|s| s.auto_save = auto_save);
    let dir = if auto_save {
        kirie_core::paths::auto_save_dir(kirie_core::paths::Media::Recording)
    } else {
        crate::temp_dir()
    };
    let stem = kirie_core::paths::auto_name(s().file_prefix);
    let path = kirie_core::paths::unique_path(&dir, &stem, "mp4");
    shared.set(CMD_RUN);
    let job =
        Job { region, out_w: out.0, out_h: out.1, path, pointer, shared, notify: bar as isize, msg: WM_RECORD_DONE };
    let handle = std::thread::Builder::new().name("kirie-record".into()).spawn(move || worker::run(job));
    match handle {
        Ok(h) => {
            with(|s| {
                s.worker = Some(h);
                s.phase = Phase::Recording;
            });
            unsafe { SetTimer(bar, TIMER_TICK, 200, None) };
            sync_ui();
        }
        Err(e) => end(Outcome::Failed(e.to_string())),
    }
}

/// Asks the recorder to stop (`CMD_STOP`) or to throw the video away (`CMD_DISCARD`); the
/// session ends when the thread reports back.
fn stop(cmd: u8) {
    let Some((frame, bar, shared)) = with(|s| {
        s.phase = Phase::Finishing;
        (s.frame, s.bar, s.shared.clone())
    }) else {
        return;
    };
    shared.set(cmd);
    unsafe {
        KillTimer(bar, TIMER_TICK);
        ShowWindow(bar, SW_HIDE);
        if !frame.is_null() {
            ShowWindow(frame, SW_HIDE);
        }
    }
}

fn cancel() {
    end(Outcome::Cancelled);
}

/// The recorder thread is done: collect its result.
fn worker_done() {
    let Some((Some(handle), saved)) = with(|s| (s.worker.take(), s.auto_save)) else { return };
    let outcome = match handle.join() {
        Ok(WorkerResult::Saved { path, thumb, duration }) => {
            Outcome::Saved(Recording { path, thumb, duration_ms: (duration / 10_000).max(0) as u64, saved })
        }
        Ok(WorkerResult::Discarded) => Outcome::Discarded,
        Ok(WorkerResult::Failed(e)) => Outcome::Failed(e),
        Err(_) => Outcome::Failed("recorder thread".into()),
    };
    end(outcome);
}

/// Tears the session down and reports `outcome`.
fn end(outcome: Outcome) {
    let Some(sess) = SESSION.with(|s| s.borrow_mut().take()) else { return };
    if let Some(h) = sess.worker {
        // Only reached when ending without the thread's own report (it never is in practice).
        sess.shared.set(CMD_DISCARD);
        let _ = h.join();
    }
    destroy(sess.count);
    destroy(sess.bar);
    destroy(sess.frame);
    (sess.on_done)(outcome);
}

fn elapsed_text(t: i64) -> String {
    let secs = (t / 10_000_000).max(0);
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

// --- Frame -----------------------------------------------------------------------------------

struct FrameWin {
    color: Color,
}

fn create_frame(region: Rect, border: i32) -> HWND {
    let outer = region.inflate(border);
    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.RecordFrame",
            title: "",
            style: WS_POPUP,
            ex_style: WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            rect: outer,
            parent: null_mut(),
            cursor: IDC_ARROW,
            icon: null_mut(),
            class_style: 0,
        },
        FrameWin { color: RED },
    );
    if hwnd.is_null() {
        return hwnd;
    }
    unsafe {
        // Only the border belongs to the window: the inside stays fully interactive.
        let rgn = CreateRectRgn(0, 0, outer.w, outer.h);
        let hole = CreateRectRgn(border, border, outer.w - border, outer.h - border);
        CombineRgn(rgn, rgn, hole, RGN_DIFF);
        DeleteObject(hole);
        if SetWindowRgn(hwnd, rgn, 0) == 0 {
            DeleteObject(rgn);
        }
    }
    exclude_from_capture(hwnd);
    hwnd
}

impl WindowProc for FrameWin {
    fn handle(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_NCHITTEST => Some(HTTRANSPARENT as LRESULT),
            WM_MOUSEACTIVATE => Some(MA_NOACTIVATE as LRESULT),
            WM_PAINT => unsafe {
                let mut ps: PAINTSTRUCT = zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc: RECT = zeroed();
                GetClientRect(hwnd, &mut rc);
                let brush = CreateSolidBrush(self.color.colorref());
                FillRect(hdc, &rc, brush);
                DeleteObject(brush);
                EndPaint(hwnd, &ps);
                Some(0)
            },
            _ => None,
        }
    }
}

// --- Countdown -------------------------------------------------------------------------------

struct CountWin {
    n: u32,
    pal: Palette,
    dpi: u32,
    buf: BackBuffer,
    text: TextRenderer,
}

fn create_countdown(region: Rect, pal: Palette, dpi: u32) -> HWND {
    let size = dp(112.0, dpi);
    let (cx, cy) = region.center();
    let rect = Rect::new(cx - size / 2, cy - size / 2, size, size);
    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.RecordCountdown",
            title: "",
            style: WS_POPUP,
            ex_style: WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            rect,
            parent: null_mut(),
            cursor: IDC_ARROW,
            icon: null_mut(),
            class_style: 0,
        },
        CountWin { n: COUNTDOWN, pal, dpi, buf: BackBuffer::new(), text: TextRenderer::new() },
    );
    if hwnd.is_null() {
        return hwnd;
    }
    set_corners(hwnd, DWMWCP_ROUND);
    set_dark_mode(hwnd, pal.dark);
    dwm_set(hwnd, DWMWA_BORDER_COLOR, pal.flyout_border.colorref());
    exclude_from_capture(hwnd);
    hwnd
}

impl WindowProc for CountWin {
    fn handle(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_NCHITTEST => Some(HTTRANSPARENT as LRESULT),
            WM_MOUSEACTIVATE => Some(MA_NOACTIVATE as LRESULT),
            WM_PAINT => {
                unsafe {
                    let mut ps: PAINTSTRUCT = zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let mut rc: RECT = zeroed();
                    GetClientRect(hwnd, &mut rc);
                    let r = rect_from_win(&rc);
                    self.buf.ensure(r.w, r.h);
                    {
                        let mut c = self.buf.canvas();
                        c.clear(self.pal.flyout);
                        let d = self.dpi;
                        let (cx, cy) = (r.w as f32 / 2.0, r.h as f32 / 2.0);
                        c.stroke_circle(cx, cy, cx - dpf(12.0, d), dpf(3.0, d), self.pal.accent);
                        self.text.draw(
                            &mut c,
                            &self.n.to_string(),
                            r,
                            dp(44.0, d),
                            SEMIBOLD,
                            self.pal.text,
                            Align::Center,
                        );
                    }
                    self.buf.present(hdc, r);
                    EndPaint(hwnd, &ps);
                }
                Some(0)
            }
            _ => None,
        }
    }
}

// --- Control bar -----------------------------------------------------------------------------

struct BarWin {
    pal: Palette,
    dpi: u32,
    phase: Phase,
    shared: Arc<Shared>,
    buttons: Vec<(Btn, Rect)>,
    seps: Vec<i32>,
    timer_rect: Rect,
    timer_text: String,
    hover: Option<Btn>,
    pressed: Option<Btn>,
    tracking: bool,
    buf: BackBuffer,
    text: TextRenderer,
}

/// Width/height of the bar and its layout, in physical pixels.
fn layout_bar(text: &mut TextRenderer, dpi: u32) -> (i32, i32, Vec<(Btn, Rect)>, Vec<i32>, Rect) {
    let d = dpi;
    let pad = dp(6.0, d);
    let btn = dp(36.0, d);
    let sep = dp(9.0, d);
    let h = btn + 2 * pad;
    let (lw, _) = text.measure(s().start, dp(14.0, d), NORMAL);
    let start_w = lw + dp(38.0, d);
    let mut x = pad;
    let mut buttons = vec![(Btn::Start, Rect::new(x, pad, start_w, btn))];
    x += start_w;
    let mut seps = vec![x + sep / 2];
    x += sep;
    for b in [Btn::Pause, Btn::Stop, Btn::Discard] {
        buttons.push((b, Rect::new(x, pad, btn, btn)));
        x += btn;
    }
    seps.push(x + sep / 2);
    x += sep;
    let timer = Rect::new(x, pad, dp(68.0, d), btn);
    x += timer.w + pad;
    (x, h, buttons, seps, timer)
}

fn create_bar(region: Rect, border: i32, work: Rect, pal: Palette, dpi: u32) -> HWND {
    let mut text = TextRenderer::new();
    let (w, h, buttons, seps, timer_rect) = layout_bar(&mut text, dpi);
    let gap = dp(8.0, dpi);
    let x = (region.x + (region.w - w) / 2).clamp(work.x, (work.right() - w).max(work.x));
    let below = region.bottom() + border + gap;
    let above = region.y - border - gap - h;
    let y = if below + h <= work.bottom() {
        below
    } else if above >= work.y {
        above
    } else {
        // No room outside: sit inside the region (excluded from the video anyway).
        (region.bottom() - h - gap).max(work.y)
    };
    let state = BarWin {
        pal,
        dpi,
        phase: Phase::Ready,
        shared: Arc::new(Shared::new()),
        buttons,
        seps,
        timer_rect,
        timer_text: elapsed_text(0),
        hover: None,
        pressed: None,
        tracking: false,
        buf: BackBuffer::new(),
        text,
    };
    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.RecordBar",
            title: s().bar_title,
            style: WS_POPUP,
            ex_style: WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            rect: Rect::new(x, y, w, h),
            parent: null_mut(),
            cursor: IDC_ARROW,
            icon: null_mut(),
            class_style: CS_DROPSHADOW,
        },
        state,
    );
    if hwnd.is_null() {
        return hwnd;
    }
    set_corners(hwnd, DWMWCP_ROUND);
    set_dark_mode(hwnd, pal.dark);
    dwm_set(hwnd, DWMWA_BORDER_COLOR, pal.flyout_border.colorref());
    exclude_from_capture(hwnd);
    hwnd
}

fn draw_pause(c: &mut Canvas, r: Rect, size: f32, color: Color) {
    let (cx, cy) = (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0);
    let (bw, bh) = (size * 0.22, size * 0.8);
    let gap = size * 0.18;
    c.fill_round_rect(cx - gap / 2.0 - bw, cy - bh / 2.0, bw, bh, bw * 0.3, color);
    c.fill_round_rect(cx + gap / 2.0, cy - bh / 2.0, bw, bh, bw * 0.3, color);
}

fn draw_play(c: &mut Canvas, r: Rect, size: f32, color: Color) {
    let (cx, cy) = (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0);
    let (hw, hh) = (size * 0.4, size * 0.45);
    let pts = [(cx - hw * 0.8, cy - hh), (cx + hw * 1.1, cy), (cx - hw * 0.8, cy + hh)];
    let bbox = Rect::new(r.x, r.y, r.w, r.h);
    let mut m = polygon_mask(&pts, bbox);
    m.polyline(&pts, 0.7, true);
    c.blend_mask(&m, color);
}

fn draw_stop(c: &mut Canvas, r: Rect, size: f32, color: Color) {
    let (cx, cy) = (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0);
    let e = size * 0.72;
    c.fill_round_rect(cx - e / 2.0, cy - e / 2.0, e, e, size * 0.14, color);
}

fn enabled(phase: Phase, b: Btn) -> bool {
    match b {
        Btn::Start => phase == Phase::Ready,
        Btn::Pause | Btn::Stop => matches!(phase, Phase::Recording | Phase::Paused),
        Btn::Discard => phase != Phase::Finishing,
    }
}

impl BarWin {
    fn hit(&self, x: i32, y: i32) -> Option<Btn> {
        self.buttons.iter().find(|(_, r)| r.contains(x, y)).map(|(b, _)| *b)
    }

    fn paint(&mut self, hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let r = rect_from_win(&rc);
            self.buf.ensure(r.w, r.h);
            let (d, pal) = (self.dpi, self.pal);
            {
                let mut c: Canvas = self.buf.canvas();
                c.clear(pal.flyout);
                for &sx in &self.seps {
                    c.fill_rect(Rect::new(sx, dp(14.0, d), 1, r.h - dp(28.0, d)), pal.divider);
                }
                for &(b, br) in &self.buttons {
                    let en = enabled(self.phase, b);
                    let hover = en && self.hover == Some(b);
                    let pressed = hover && self.pressed == Some(b);
                    let fg = if en { pal.text } else { pal.text_disabled };
                    let inner = br.inflate(-dp(2.0, d));
                    match b {
                        Btn::Start => {
                            let rad = dpf(4.0, d);
                            let base = if pal.dark { Color::hex(0x373737) } else { Color::hex(0xFDFDFD) };
                            let fill = if pressed {
                                base.mix(pal.flyout, 0.5)
                            } else if hover {
                                base.mix(if pal.dark { Color::WHITE } else { Color::BLACK }, 0.05)
                            } else {
                                base
                            };
                            let (fx, fy, fw, fh) = (inner.x as f32, inner.y as f32, inner.w as f32, inner.h as f32);
                            if en {
                                c.fill_round_rect(fx, fy, fw, fh, rad, fill);
                                c.stroke_round_rect(fx, fy, fw, fh, rad, 1.0, pal.control_border);
                            }
                            let dot = if en { RED } else { pal.text_disabled };
                            let dx = inner.x as f32 + dpf(16.0, d);
                            c.fill_circle(dx, inner.y as f32 + inner.h as f32 / 2.0, dpf(5.0, d), dot);
                            let lr = Rect::new(inner.x + dp(28.0, d), inner.y, inner.w - dp(32.0, d), inner.h);
                            self.text.draw(&mut c, s().start, lr, dp(14.0, d), NORMAL, fg, Align::Left);
                        }
                        Btn::Pause => {
                            button_bg(&mut c, inner, &pal, hover, pressed, false, dpf(4.0, d));
                            if self.phase == Phase::Paused {
                                draw_play(&mut c, br, dpf(14.0, d), fg);
                            } else {
                                draw_pause(&mut c, br, dpf(14.0, d), fg);
                            }
                        }
                        Btn::Stop => {
                            button_bg(&mut c, inner, &pal, hover, pressed, false, dpf(4.0, d));
                            let col = if en { RED } else { pal.text_disabled };
                            draw_stop(&mut c, br, dpf(14.0, d), col);
                        }
                        Btn::Discard => {
                            button_bg(&mut c, inner, &pal, hover, pressed, false, dpf(4.0, d));
                            icons::draw_centered(&mut c, Icon::Trash, br, dpf(16.0, d), fg);
                        }
                    }
                }
                // Elapsed time with a status dot.
                let tr = self.timer_rect;
                let live = matches!(self.phase, Phase::Recording | Phase::Paused);
                let dot = match self.phase {
                    Phase::Recording => RED,
                    Phase::Paused => AMBER,
                    _ => pal.text_disabled,
                };
                c.fill_circle(tr.x as f32 + dpf(6.0, d), tr.y as f32 + tr.h as f32 / 2.0, dpf(4.0, d), dot);
                let txt = Rect::new(tr.x + dp(14.0, d), tr.y, tr.w - dp(14.0, d), tr.h);
                let col = if live { pal.text } else { pal.text_secondary };
                self.text.draw(&mut c, &self.timer_text, txt, dp(14.0, d), SEMIBOLD, col, Align::Left);
            }
            self.buf.present(hdc, r);
            EndPaint(hwnd, &ps);
        }
    }
}

impl WindowProc for BarWin {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                self.paint(hwnd);
                Some(0)
            }
            WM_NCHITTEST => {
                // Buttons are clickable; the rest of the bar drags it around.
                let mut pt = POINT { x: x_lparam(lp), y: y_lparam(lp) };
                unsafe { ScreenToClient(hwnd, &mut pt) };
                let code = if self.hit(pt.x, pt.y).is_some() { HTCLIENT } else { HTCAPTION };
                Some(code as LRESULT)
            }
            WM_MOUSEACTIVATE => {
                // Keep the recorded app focused once recording runs.
                if matches!(self.phase, Phase::Recording | Phase::Paused) {
                    Some(MA_NOACTIVATE as LRESULT)
                } else {
                    None
                }
            }
            WM_MOUSEMOVE => {
                if !self.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe { TrackMouseEvent(&mut tme) };
                    self.tracking = true;
                }
                let h = self.hit(x_lparam(lp), y_lparam(lp));
                if h != self.hover {
                    self.hover = h;
                    invalidate(hwnd);
                }
                Some(0)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.hover = None;
                self.pressed = None;
                invalidate(hwnd);
                Some(0)
            }
            WM_LBUTTONDOWN => {
                self.pressed = self.hit(x_lparam(lp), y_lparam(lp)).filter(|b| enabled(self.phase, *b));
                invalidate(hwnd);
                Some(0)
            }
            WM_LBUTTONUP => {
                let hit = self.hit(x_lparam(lp), y_lparam(lp));
                if let Some(p) = self.pressed.take() {
                    if hit == Some(p) {
                        defer(move || click(p));
                    }
                }
                invalidate(hwnd);
                Some(0)
            }
            WM_KEYDOWN => {
                let vk = wp as u32;
                if vk == VK_ESCAPE as u32 && matches!(self.phase, Phase::Ready | Phase::Countdown) {
                    defer(|| click(Btn::Discard));
                } else if (vk == VK_RETURN as u32 || vk == VK_SPACE as u32) && self.phase == Phase::Ready {
                    defer(|| click(Btn::Start));
                }
                Some(0)
            }
            WM_TIMER => {
                if wp == TIMER_COUNT {
                    defer(countdown_tick);
                } else if wp == TIMER_TICK {
                    let t = elapsed_text(self.shared.elapsed());
                    if t != self.timer_text {
                        self.timer_text = t;
                        invalidate(hwnd);
                    }
                }
                Some(0)
            }
            WM_RECORD_DONE => {
                defer(worker_done);
                Some(0)
            }
            WM_CLOSE => {
                // Alt+F4: keep what was recorded, or cancel before starting.
                let b = if matches!(self.phase, Phase::Recording | Phase::Paused) { Btn::Stop } else { Btn::Discard };
                defer(move || click(b));
                Some(0)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_is_even_and_inside() {
        let b = Rect::new(0, 0, 1920, 1080);
        let r = normalize_region(Rect::new(10, 10, 301, 201), b);
        assert_eq!(r, Rect::new(10, 10, 300, 200));
        let r = normalize_region(Rect::new(1900, 1060, 100, 100), b);
        assert_eq!(r, Rect::new(1888, 1048, 32, 32));
    }

    #[test]
    fn tiny_region_grows() {
        let b = Rect::new(0, 0, 1920, 1080);
        let r = normalize_region(Rect::new(100, 100, 3, 3), b);
        assert_eq!((r.w, r.h), (32, 32));
        assert!(r.contains(101, 101));
    }

    #[test]
    fn output_fits_encoder() {
        assert_eq!(output_size(1920, 1080), (1920, 1080));
        let (w, h) = output_size(5120, 1440);
        assert!(w <= MAX_W && h <= MAX_H && w % 2 == 0 && h % 2 == 0);
        assert_eq!(w, 4096);
    }

    #[test]
    fn elapsed_format() {
        assert_eq!(elapsed_text(0), "00:00");
        assert_eq!(elapsed_text(65 * 10_000_000), "01:05");
        assert_eq!(elapsed_text(3725 * 10_000_000), "1:02:05");
    }
}
