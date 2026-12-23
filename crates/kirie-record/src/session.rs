//! The recording session on screen: a thin coloured frame around the region, a small control
//! bar (start, pause/resume, stop, discard, elapsed time) and the 3-2-1 countdown. All three
//! windows are excluded from screen capture.
//!
//! Until recording starts the region can still be adjusted: the frame is then a layered window
//! with grips that moves (drag inside) and resizes (drag an edge or a corner), and the control
//! bar follows it. Start swaps it for the thin frame, which lets clicks through to the apps.
//! Until then Esc closes the session, whichever window has the keyboard.
//!
//! The session lives in a thread-local; window procedures only record what happened and queue
//! the actual work with [`defer`], so no handler touches another window's state re-entrantly.

use std::cell::RefCell;
use std::mem::zeroed;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::thread::JoinHandle;

use kirie_core::aspect::{self, Ratio};
use kirie_core::icons::{self, Icon};
use kirie_core::raster::{polygon_mask, Mask};
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::Palette;
use kirie_core::ui::{button_bg, popup_recently_closed, show_menu, MenuItem};
use kirie_core::win::{
    create_window, defer, dp, dpf, dwm_set, force_foreground, handler, rect_from_win, set_corners, set_dark_mode,
    x_lparam, y_lparam, BackBuffer, WindowProc, WindowSpec, DWMWA_BORDER_COLOR, DWMWCP_ROUND, WM_MOUSELEAVE,
};
use kirie_core::{Aspect, Canvas, Color, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, EndPaint, ExtCreateRegion,
    FillRect, InvalidateRect, ScreenToClient, SetWindowRgn, AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, HRGN,
    PAINTSTRUCT, RDH_RECTANGLES, RGN_DIFF,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, TrackMouseEvent, UnregisterHotKey, MOD_NOREPEAT, TME_LEAVE,
    TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN, VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, GetClientRect, GetCursorPos, IsWindow, KillTimer, LoadCursorW, SetCursor, SetTimer,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_DROPSHADOW, HTCAPTION, HTCLIENT,
    HTTRANSPARENT, IDC_ARROW, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, MA_NOACTIVATE,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE,
    WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_ERASEBKGND, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_TIMER, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::encoder::{MAX_H, MAX_W, MIN_SIDE};
use crate::strings::s;
use crate::worker::{self, Job, Shared, WorkerResult, CMD_DISCARD, CMD_PAUSE, CMD_RUN, CMD_STOP};
use crate::{Area, Outcome, Recording};

const WM_RECORD_DONE: u32 = WM_APP + 40;
const TIMER_TICK: usize = 1;
const TIMER_COUNT: usize = 2;
const COUNTDOWN: u32 = 3;
/// Id of the Esc shortcut of the control bar.
const HOTKEY_ESC: i32 = 1;
/// Smallest region recorded (smaller selections grow around their centre).
const MIN_SIZE: i32 = MIN_SIDE as i32;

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
    Aspect,
    Pause,
    Stop,
    Discard,
}

struct Session {
    region: Rect,
    /// The region as last left by hand: other proportions are cut from it, so trying several
    /// does not make it smaller and smaller.
    base: Rect,
    /// Outline of a freeform area, as fractions of the region (empty: all of it).
    shape: Vec<(f32, f32)>,
    /// Proportion kept while resizing.
    aspect: Aspect,
    out: (u32, u32),
    pal: Palette,
    dpi: u32,
    phase: Phase,
    countdown: u32,
    /// Thin frame shown while recording (null before).
    frame: HWND,
    /// Adjustable frame shown before recording starts (null after).
    edit: HWND,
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
    let ow = ((w as f64 * s).floor() as u32 & !1).max(MIN_SIDE);
    let oh = ((h as f64 * s).floor() as u32 & !1).max(MIN_SIDE);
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

/// Makes Esc reach the bar even when another window has the keyboard, as happens after a click
/// outside it. Off once recording starts: the recorded apps need their Esc.
fn watch_esc(bar: HWND, on: bool) {
    unsafe {
        if on {
            RegisterHotKey(bar, HOTKEY_ESC, MOD_NOREPEAT, VK_ESCAPE as u32);
        } else {
            UnregisterHotKey(bar, HOTKEY_ESC);
        }
    }
}

/// Starts a session for `area`. Returns `false` if one is already
/// running or the region is empty.
pub fn start(area: Area, pal: Palette, on_done: fn(Outcome)) -> bool {
    if is_active() {
        focus();
        return false;
    }
    let region = normalize_region(area.rect, kirie_capture::virtual_screen());
    if region.w < 2 || region.h < 2 {
        return false;
    }
    let mons = kirie_capture::monitors();
    let (cx, cy) = region.center();
    let mon = mons.iter().find(|m| m.rect.contains(cx, cy)).or_else(|| mons.first()).copied();
    let dpi = mon.map_or(96, |m| m.dpi);
    let edit = create_edit(region, area.shape.clone(), area.aspect, pal, dpi);
    let bar = create_bar(region, area.aspect, pal, dpi);
    if bar.is_null() {
        destroy(edit);
        return false;
    }
    SESSION.with(|s| {
        *s.borrow_mut() = Some(Session {
            region,
            base: region,
            shape: area.shape,
            aspect: area.aspect,
            out: output_size(region.w, region.h),
            pal,
            dpi,
            phase: Phase::Ready,
            countdown: 0,
            frame: null_mut(),
            edit,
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
        if !edit.is_null() {
            ShowWindow(edit, SW_SHOWNOACTIVATE);
        }
        ShowWindow(bar, SW_SHOW);
    }
    force_foreground(bar);
    watch_esc(bar, true);
    true
}

fn frame_border(dpi: u32) -> i32 {
    dp(2.0, dpi).max(2)
}

/// Where the control bar goes for `region`: centred below it, else above it, else inside it,
/// on the work area of the monitor that holds the region's centre.
fn bar_position(region: Rect, w: i32, h: i32, dpi: u32) -> (i32, i32) {
    let mons = kirie_capture::monitors();
    let (cx, cy) = region.center();
    let work = mons.iter().find(|m| m.rect.contains(cx, cy)).or_else(|| mons.first()).map(|m| m.work);
    let work = work.unwrap_or(region);
    let (border, gap) = (frame_border(dpi), dp(8.0, dpi));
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
    (x, y)
}

/// The region was moved or resized before recording: keep it and bring the bar along. Once
/// the countdown has begun the region is final and late reports are ignored.
fn region_changed(region: Rect) {
    let Some(Some((bar, dpi))) = with(|s| {
        if s.phase != Phase::Ready {
            return None;
        }
        s.region = region;
        s.out = output_size(region.w, region.h);
        Some((s.bar, s.dpi))
    }) else {
        return;
    };
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(bar, &mut rc) };
    let r = rect_from_win(&rc);
    let (x, y) = bar_position(region, r.w, r.h, dpi);
    unsafe { SetWindowPos(bar, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// The user moved or resized the region by hand.
fn region_dragged(region: Rect) {
    with(|s| s.base = region);
    region_changed(region);
}

/// Shows the menu of proportions under its button.
fn choose_aspect() {
    if popup_recently_closed() {
        return;
    }
    let Some((bar, pal, dpi, current)) = with(|s| (s.bar, s.pal, s.dpi, s.aspect)) else { return };
    let button = unsafe { handler::<BarWin>(bar) }
        .and_then(|b| b.buttons.iter().find(|(b, _)| *b == Btn::Aspect).map(|(_, r)| *r))
        .unwrap_or_default();
    let mut at = POINT { x: button.x, y: button.y };
    unsafe { ClientToScreen(bar, &mut at) };
    let all = Aspect::ALL.iter().enumerate();
    let items = all.map(|(i, a)| MenuItem::new(i as u32 + 1, a.label()).checked(*a == current)).collect();
    // Esc closes the menu meanwhile.
    watch_esc(bar, false);
    let chosen = show_menu(bar, Rect::new(at.x, at.y, button.w, button.h), items, pal, dpi);
    if with(|s| s.bar == bar && s.phase == Phase::Ready) != Some(true) {
        return;
    }
    watch_esc(bar, true);
    force_foreground(bar);
    if let Some(a) = chosen.and_then(|id| Aspect::ALL.get(id as usize - 1)) {
        set_aspect(*a);
    }
}

/// Gives the region another proportion (`Free` leaves it as it is).
fn set_aspect(a: Aspect) {
    let Some((edit, old, base)) = with(|s| {
        s.aspect = a;
        (s.edit, s.region, s.base)
    }) else {
        return;
    };
    let screen = kirie_capture::virtual_screen();
    let region = a.ratio().map_or(old, |r| normalize_region(aspect::fit(base, r, screen, MIN_SIZE), screen));
    if let Some(e) = unsafe { handler::<EditWin>(edit) } {
        e.aspect = a;
        e.region = region;
        e.render(edit);
    }
    region_changed(region);
    sync_ui();
}

/// Pushes the session phase to the frame colour and the control bar.
fn sync_ui() {
    let Some((phase, frame, bar, pal, aspect, shared)) =
        with(|s| (s.phase, s.frame, s.bar, s.pal, s.aspect, s.shared.clone()))
    else {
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
        b.aspect = aspect;
        b.shared = shared;
        b.timer_text = elapsed_text(b.shared.elapsed());
        invalidate(bar);
    }
}

fn click(b: Btn) {
    let Some(phase) = with(|s| s.phase) else { return };
    match (b, phase) {
        (Btn::Start, Phase::Ready) => begin_countdown(),
        (Btn::Aspect, Phase::Ready) => choose_aspect(),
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
    let Some((region, shape, pal, dpi, bar, edit)) =
        with(|s| (s.region, s.shape.clone(), s.pal, s.dpi, s.bar, s.edit))
    else {
        return;
    };
    // The region is final now: the adjustable frame gives way to the click-through one.
    let region = normalize_region(region, kirie_capture::virtual_screen());
    destroy(edit);
    let frame = create_frame(region, &shape, frame_border(dpi));
    let count = create_countdown(region, pal, dpi);
    with(|s| {
        s.region = region;
        s.out = output_size(region.w, region.h);
        s.edit = null_mut();
        s.frame = frame;
        s.phase = Phase::Countdown;
        s.countdown = COUNTDOWN;
        s.count = count;
    });
    unsafe {
        if !frame.is_null() {
            ShowWindow(frame, SW_SHOWNOACTIVATE);
        }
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
    let Some((region, shape, out, bar, shared)) =
        with(|s| (s.region, s.shape.clone(), s.out, s.bar, s.shared.clone()))
    else {
        return;
    };
    watch_esc(bar, false);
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
    let job = Job {
        region,
        shape,
        out_w: out.0,
        out_h: out.1,
        path,
        pointer,
        shared,
        notify: bar as isize,
        msg: WM_RECORD_DONE,
    };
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
    watch_esc(sess.bar, false);
    destroy(sess.count);
    destroy(sess.bar);
    destroy(sess.edit);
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

/// `shape` (fractions) laid over `r`.
fn outline_points(shape: &[(f32, f32)], r: Rect) -> Vec<(f32, f32)> {
    shape.iter().map(|&(x, y)| (r.x as f32 + x * r.w as f32, r.y as f32 + y * r.h as f32)).collect()
}

/// The pixels of a line `border` thick around the outside of `shape`, as one-pixel-high
/// rectangles from top to bottom. The area it was drawn in is `w`×`h`, `border` pixels in.
fn outline_rows(shape: &[(f32, f32)], w: i32, h: i32, border: i32) -> Vec<Rect> {
    let all = Rect::new(0, 0, w + 2 * border, h + 2 * border);
    let pts = outline_points(shape, Rect::new(border, border, w, h));
    let mut line = Mask::new(all);
    line.polyline(&pts, border as f32, true);
    let inside = polygon_mask(&pts, all);
    let mut rows = Vec::new();
    for y in 0..all.h {
        let mut from = None;
        for x in 0..=all.w {
            let on = line.get(x, y) >= 128 && inside.get(x, y) == 0;
            match (on, from) {
                (true, None) => from = Some(x),
                (false, Some(x0)) => {
                    rows.push(Rect::new(x0, y, x - x0, 1));
                    from = None;
                }
                _ => {}
            }
        }
    }
    rows
}

/// A region made of `rects`, sorted from top to bottom and left to right. Null if it fails.
fn region_of(rects: &[Rect]) -> HRGN {
    // RGNDATA: a header of 8 words (size, kind, count, bytes of rectangles, bounds), then the
    // rectangles as left, top, right, bottom.
    let bounds = rects.iter().fold(Rect::default(), |b, r| b.union(r));
    let mut data = vec![32, RDH_RECTANGLES as i32, rects.len() as i32, rects.len() as i32 * 16];
    for r in std::iter::once(&bounds).chain(rects) {
        data.extend([r.x, r.y, r.right(), r.bottom()]);
    }
    unsafe { ExtCreateRegion(null(), data.len() as u32 * 4, data.as_ptr().cast()) }
}

fn create_frame(region: Rect, shape: &[(f32, f32)], border: i32) -> HWND {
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
        let mut rgn = null_mut();
        if !shape.is_empty() {
            rgn = region_of(&outline_rows(shape, region.w, region.h, border));
        }
        if rgn.is_null() {
            rgn = CreateRectRgn(0, 0, outer.w, outer.h);
            let hole = CreateRectRgn(border, border, outer.w - border, outer.h - border);
            CombineRgn(rgn, rgn, hole, RGN_DIFF);
            DeleteObject(hole);
        }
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

// --- Adjustable frame (before recording) -----------------------------------------------------

/// Part of the region a drag takes: any mix of its edges, or the whole region.
const GRIP_LEFT: u8 = 1;
const GRIP_TOP: u8 = 2;
const GRIP_RIGHT: u8 = 4;
const GRIP_BOTTOM: u8 = 8;
const GRIP_MOVE: u8 = 16;

/// Grip radius and how close to an edge the pointer must be to take it (dp).
const GRIP_RADIUS: f32 = 6.0;
const GRIP_REACH: f32 = 8.0;
/// Room around the region for the grips (dp).
const EDIT_MARGIN: f32 = 10.0;

/// What a press at `(x, y)` (screen) would drag: edges within `reach` of the pointer, else the
/// whole region when inside it, else nothing (0).
fn grip_at(region: Rect, x: i32, y: i32, reach: i32) -> u8 {
    let outer = region.inflate(reach);
    if !outer.contains(x, y) {
        return 0;
    }
    let mut g = 0;
    let (dl, dr) = ((x - region.x).abs(), (x - region.right()).abs());
    if dl <= reach || dr <= reach {
        g |= if dl <= dr { GRIP_LEFT } else { GRIP_RIGHT };
    }
    let (dt, db) = ((y - region.y).abs(), (y - region.bottom()).abs());
    if dt <= reach || db <= reach {
        g |= if dt <= db { GRIP_TOP } else { GRIP_BOTTOM };
    }
    if g == 0 && region.contains(x, y) {
        GRIP_MOVE
    } else {
        g
    }
}

/// `start` dragged by `(dx, dy)` through `grip`, kept inside `bounds` and at least `min` wide
/// and tall.
fn drag_region(start: Rect, grip: u8, dx: i32, dy: i32, bounds: Rect, min: i32) -> Rect {
    if grip & GRIP_MOVE != 0 {
        let x = (start.x + dx).clamp(bounds.x, (bounds.right() - start.w).max(bounds.x));
        let y = (start.y + dy).clamp(bounds.y, (bounds.bottom() - start.h).max(bounds.y));
        return Rect::new(x, y, start.w, start.h);
    }
    let (mut l, mut t, mut r, mut b) = (start.x, start.y, start.right(), start.bottom());
    if grip & GRIP_LEFT != 0 {
        l = (l + dx).clamp(bounds.x, (r - min).max(bounds.x));
    }
    if grip & GRIP_RIGHT != 0 {
        r = (r + dx).clamp((l + min).min(bounds.right()), bounds.right());
    }
    if grip & GRIP_TOP != 0 {
        t = (t + dy).clamp(bounds.y, (b - min).max(bounds.y));
    }
    if grip & GRIP_BOTTOM != 0 {
        b = (b + dy).clamp((t + min).min(bounds.bottom()), bounds.bottom());
    }
    Rect::new(l, t, r - l, b - t)
}

/// [`drag_region`] for a grip that resizes a region locked to `ratio`. The corner opposite to the
/// grip stays put; when an edge is dragged, so does the top or left end of the opposite edge.
fn drag_locked(start: Rect, grip: u8, dx: i32, dy: i32, ratio: Ratio, bounds: Rect, min: i32) -> Rect {
    let k = ratio.0 as f64 / ratio.1 as f64;
    let (left, top) = (grip & GRIP_LEFT != 0, grip & GRIP_TOP != 0);
    let (sx, sy) = (if left { -1 } else { 1 }, if top { -1 } else { 1 });
    let (x, y) = (if left { start.right() } else { start.x }, if top { start.bottom() } else { start.y });
    // Width asked for by each side, and the most there is room for.
    let by_w = (start.w + sx * dx) as f64;
    let by_h = (start.h + sy * dy) as f64 * k;
    let room_x = if left { x - bounds.x } else { bounds.right() - x };
    let room_y = if top { y - bounds.y } else { bounds.bottom() - y };
    let most = (room_x as f64).min(room_y as f64 * k);
    let wanted = if grip & (GRIP_TOP | GRIP_BOTTOM) == 0 {
        by_w
    } else if grip & (GRIP_LEFT | GRIP_RIGHT) == 0 {
        by_h
    } else {
        by_w.max(by_h)
    };
    let w = wanted.max(min as f64 * k.max(1.0)).min(most);
    let (w, h) = (w.round() as i32, (w / k).round() as i32);
    Rect::from_points(x, y, x + sx * w, y + sy * h)
}

fn grip_cursor(grip: u8) -> windows_sys::core::PCWSTR {
    let (h, v) = (grip & (GRIP_LEFT | GRIP_RIGHT), grip & (GRIP_TOP | GRIP_BOTTOM));
    if grip & GRIP_MOVE != 0 {
        IDC_SIZEALL
    } else if grip == (GRIP_LEFT | GRIP_TOP) || grip == (GRIP_RIGHT | GRIP_BOTTOM) {
        IDC_SIZENWSE
    } else if h != 0 && v != 0 {
        IDC_SIZENESW
    } else if h != 0 {
        IDC_SIZEWE
    } else if v != 0 {
        IDC_SIZENS
    } else {
        IDC_ARROW
    }
}

/// The region before recording: border and grips drawn on a per-pixel-alpha window. The inside
/// is almost transparent (alpha 1) so it still takes the mouse for moving.
struct EditWin {
    region: Rect,
    /// See [`Session::shape`].
    shape: Vec<(f32, f32)>,
    aspect: Aspect,
    pal: Palette,
    dpi: u32,
    buf: BackBuffer,
    /// Grip being dragged, pointer and region when the drag began.
    drag: Option<(u8, POINT, Rect)>,
}

fn create_edit(region: Rect, shape: Vec<(f32, f32)>, aspect: Aspect, pal: Palette, dpi: u32) -> HWND {
    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.RecordAdjust",
            title: "",
            style: WS_POPUP,
            ex_style: WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            rect: region.inflate(dp(EDIT_MARGIN, dpi)),
            parent: null_mut(),
            cursor: IDC_ARROW,
            icon: null_mut(),
            class_style: 0,
        },
        EditWin { region, shape, aspect, pal, dpi, buf: BackBuffer::new(), drag: None },
    );
    if hwnd.is_null() {
        return hwnd;
    }
    exclude_from_capture(hwnd);
    if let Some(e) = unsafe { handler::<EditWin>(hwnd) } {
        e.render(hwnd);
    }
    hwnd
}

impl EditWin {
    /// Draws the frame and moves the window around the current region.
    fn render(&mut self, hwnd: HWND) {
        let d = self.dpi;
        let m = dp(EDIT_MARGIN, d);
        let outer = self.region.inflate(m);
        self.buf.ensure(outer.w, outer.h);
        let (w, h) = self.buf.size();
        if w != outer.w || h != outer.h {
            return;
        }
        let accent = self.pal.accent;
        {
            let mut c = self.buf.canvas();
            c.set_rect(Rect::new(0, 0, w, h), 0);
            let inner = Rect::new(m, m, self.region.w, self.region.h);
            c.set_rect(inner, 0x0100_0000);
            let b = frame_border(d);
            let ring = inner.inflate(b);
            if !self.shape.is_empty() {
                // What stays out of the video is darkened, and the outline drawn over its edge.
                let pts = outline_points(&self.shape, inner);
                let mask = polygon_mask(&pts, inner);
                let px = c.pixels();
                for (y, row) in (inner.y..).zip(mask.data.chunks_exact(inner.w as usize)) {
                    let at = (y * w + inner.x) as usize;
                    for (p, m) in px[at..].iter_mut().zip(row) {
                        if *m == 0 {
                            *p = 0x9000_0000;
                        }
                    }
                }
                let mut line = Mask::new(ring);
                line.polyline(&pts, b as f32 / 2.0, true);
                c.blend_mask(&line, accent);
            }
            c.fill_rect(Rect::new(ring.x, ring.y, ring.w, b), accent);
            c.fill_rect(Rect::new(ring.x, inner.bottom(), ring.w, b), accent);
            c.fill_rect(Rect::new(ring.x, inner.y, b, inner.h), accent);
            c.fill_rect(Rect::new(inner.right(), inner.y, b, inner.h), accent);
            let (l, t, r, btm) = (inner.x as f32, inner.y as f32, inner.right() as f32, inner.bottom() as f32);
            let (mx, my) = ((l + r) / 2.0, (t + btm) / 2.0);
            let rad = dpf(GRIP_RADIUS, d);
            for (gx, gy) in [(l, t), (mx, t), (r, t), (r, my), (r, btm), (mx, btm), (l, btm), (l, my)] {
                c.fill_circle(gx, gy, rad, Color::WHITE);
                c.stroke_circle(gx, gy, rad, dpf(1.5, d), accent);
            }
        }
        let pos = POINT { x: outer.x, y: outer.y };
        let size = SIZE { cx: w, cy: h };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe { UpdateLayeredWindow(hwnd, null_mut(), &pos, &size, self.buf.dc(), &src, 0, &blend, ULW_ALPHA) };
    }

    fn grip_under_pointer(&self) -> (u8, POINT) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        (grip_at(self.region, p.x, p.y, dp(GRIP_REACH, self.dpi)), p)
    }
}

impl WindowProc for EditWin {
    fn handle(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            // The control bar keeps the keyboard (Enter starts, Esc cancels).
            WM_MOUSEACTIVATE => Some(MA_NOACTIVATE as LRESULT),
            WM_SETCURSOR => {
                let grip = match self.drag {
                    Some((g, _, _)) => g,
                    None => self.grip_under_pointer().0,
                };
                unsafe { SetCursor(LoadCursorW(null_mut(), grip_cursor(grip))) };
                Some(1)
            }
            WM_LBUTTONDOWN => {
                let (grip, p) = self.grip_under_pointer();
                if grip != 0 {
                    self.drag = Some((grip, p, self.region));
                    unsafe { SetCapture(hwnd) };
                }
                Some(0)
            }
            WM_MOUSEMOVE => {
                if let Some((grip, p0, r0)) = self.drag {
                    let mut p = POINT { x: 0, y: 0 };
                    unsafe { GetCursorPos(&mut p) };
                    let bounds = kirie_capture::virtual_screen();
                    let (dx, dy) = (p.x - p0.x, p.y - p0.y);
                    let r = match self.aspect.ratio() {
                        Some(ratio) if grip & GRIP_MOVE == 0 => {
                            drag_locked(r0, grip, dx, dy, ratio, bounds, MIN_SIZE)
                        }
                        _ => drag_region(r0, grip, dx, dy, bounds, MIN_SIZE),
                    };
                    if r != self.region {
                        self.region = r;
                        self.render(hwnd);
                        defer(move || region_dragged(r));
                    }
                }
                Some(0)
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                if self.drag.take().is_some() {
                    if msg == WM_LBUTTONUP {
                        unsafe { ReleaseCapture() };
                    }
                    // Even sizes for the encoder, settled when the drag ends.
                    let r = normalize_region(self.region, kirie_capture::virtual_screen());
                    if r != self.region {
                        self.region = r;
                        self.render(hwnd);
                    }
                    defer(move || region_dragged(r));
                }
                Some(0)
            }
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
    aspect: Aspect,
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
    buttons.push((Btn::Aspect, Rect::new(x, pad, btn, btn)));
    x += btn;
    seps.push(x + sep / 2);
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

fn create_bar(region: Rect, aspect: Aspect, pal: Palette, dpi: u32) -> HWND {
    let mut text = TextRenderer::new();
    let (w, h, buttons, seps, timer_rect) = layout_bar(&mut text, dpi);
    let (x, y) = bar_position(region, w, h, dpi);
    let state = BarWin {
        pal,
        dpi,
        phase: Phase::Ready,
        aspect,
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
        Btn::Start | Btn::Aspect => phase == Phase::Ready,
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
                        Btn::Aspect => {
                            button_bg(&mut c, inner, &pal, hover, pressed, false, dpf(4.0, d));
                            if self.aspect == Aspect::Free {
                                icons::draw_centered(&mut c, Icon::Aspect, br, dpf(16.0, d), fg);
                            } else {
                                let col = if en { pal.accent } else { fg };
                                let key = self.aspect.key();
                                self.text.draw(&mut c, key, br, dp(12.0, d), SEMIBOLD, col, Align::Center);
                            }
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
            WM_HOTKEY => {
                if wp as i32 == HOTKEY_ESC && matches!(self.phase, Phase::Ready | Phase::Countdown) {
                    defer(|| click(Btn::Discard));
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
        assert_eq!(r, Rect::new(1872, 1032, 48, 48));
    }

    #[test]
    fn tiny_region_grows() {
        let b = Rect::new(0, 0, 1920, 1080);
        let r = normalize_region(Rect::new(100, 100, 3, 3), b);
        assert_eq!((r.w, r.h), (48, 48));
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
    fn grips_follow_the_pointer() {
        let r = Rect::new(100, 100, 200, 100);
        assert_eq!(grip_at(r, 150, 150, 8), GRIP_MOVE);
        assert_eq!(grip_at(r, 102, 150, 8), GRIP_LEFT);
        assert_eq!(grip_at(r, 297, 150, 8), GRIP_RIGHT);
        assert_eq!(grip_at(r, 200, 95, 8), GRIP_TOP);
        assert_eq!(grip_at(r, 200, 204, 8), GRIP_BOTTOM);
        assert_eq!(grip_at(r, 95, 95, 8), GRIP_LEFT | GRIP_TOP);
        assert_eq!(grip_at(r, 305, 205, 8), GRIP_RIGHT | GRIP_BOTTOM);
        assert_eq!(grip_at(r, 50, 50, 8), 0);
        // A region narrower than the reach still picks the nearer edge.
        let thin = Rect::new(100, 100, 10, 100);
        assert_eq!(grip_at(thin, 102, 150, 8), GRIP_LEFT);
        assert_eq!(grip_at(thin, 109, 150, 8), GRIP_RIGHT);
    }

    #[test]
    fn drag_moves_inside_the_screen() {
        let b = Rect::new(0, 0, 1920, 1080);
        let r = Rect::new(100, 100, 200, 100);
        assert_eq!(drag_region(r, GRIP_MOVE, 50, -20, b, 32), Rect::new(150, 80, 200, 100));
        assert_eq!(drag_region(r, GRIP_MOVE, -500, -500, b, 32), Rect::new(0, 0, 200, 100));
        assert_eq!(drag_region(r, GRIP_MOVE, 5000, 5000, b, 32), Rect::new(1720, 980, 200, 100));
    }

    #[test]
    fn drag_resizes_and_keeps_a_minimum() {
        let b = Rect::new(0, 0, 1920, 1080);
        let r = Rect::new(100, 100, 200, 100);
        assert_eq!(drag_region(r, GRIP_RIGHT | GRIP_BOTTOM, 40, 30, b, 32), Rect::new(100, 100, 240, 130));
        assert_eq!(drag_region(r, GRIP_LEFT | GRIP_TOP, -40, -30, b, 32), Rect::new(60, 70, 240, 130));
        // Pushing an edge past the other one stops at the minimum size.
        assert_eq!(drag_region(r, GRIP_LEFT, 500, 0, b, 32), Rect::new(268, 100, 32, 100));
        assert_eq!(drag_region(r, GRIP_TOP, 0, 500, b, 32), Rect::new(100, 168, 200, 32));
        // And edges stop at the screen.
        assert_eq!(drag_region(r, GRIP_RIGHT, 5000, 0, b, 32), Rect::new(100, 100, 1820, 100));
        assert_eq!(drag_region(r, GRIP_LEFT, -5000, 0, b, 32), Rect::new(0, 100, 300, 100));
    }

    #[test]
    fn locked_drags_keep_the_proportion() {
        let b = Rect::new(0, 0, 1920, 1080);
        let r = Rect::new(100, 100, 160, 90);
        let drag = |grip, dx, dy| drag_locked(r, grip, dx, dy, (16, 9), b, 48);
        assert_eq!(drag(GRIP_RIGHT, 160, 0), Rect::new(100, 100, 320, 180));
        assert_eq!(drag(GRIP_BOTTOM, 0, 90), Rect::new(100, 100, 320, 180));
        assert_eq!(drag(GRIP_LEFT | GRIP_TOP, -80, 0), Rect::new(20, 55, 240, 135));
        // Stops at the screen, and at the smallest size on the short side.
        assert_eq!(drag(GRIP_LEFT | GRIP_TOP, -500, -500), Rect::new(0, 44, 260, 146));
        assert_eq!(drag(GRIP_RIGHT, -500, 0), Rect::new(100, 100, 85, 48));
    }

    #[test]
    fn the_outline_goes_around_the_area() {
        // A square over the whole area: the line is a frame 2 pixels thick around it.
        let square = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let rows = outline_rows(&square, 10, 10, 2);
        assert!(rows.iter().all(|r| r.h == 1 && r.intersect(&Rect::new(2, 2, 10, 10)).is_empty()));
        for y in 2..12 {
            let row: Vec<_> = rows.iter().filter(|r| r.y == y).map(|r| (r.x, r.w)).collect();
            assert_eq!(row, [(0, 2), (12, 2)]);
        }
    }

    #[test]
    fn elapsed_format() {
        assert_eq!(elapsed_text(0), "00:00");
        assert_eq!(elapsed_text(65 * 10_000_000), "01:05");
        assert_eq!(elapsed_text(3725 * 10_000_000), "1:02:05");
    }
}
