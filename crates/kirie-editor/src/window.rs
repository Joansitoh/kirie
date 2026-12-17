//! The editor window: custom Fluent title bar + toolbar, zoomable canvas, ink, crop and guides.

use std::mem::zeroed;
use std::path::PathBuf;
use std::ptr::null_mut;

use kirie_core::i18n::t;
use kirie_core::icons::{self, Icon};
use kirie_core::raster::{over, Canvas, Color, Mask, Rect};
use kirie_core::settings::{self, SnipMode, DELAYS};
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::{current_palette, Palette};
use kirie_core::ui::{button_bg, popup_recently_closed, run_popup, show_menu, MenuItem};
use kirie_core::win::{
    create_window, defer, dp, dpf, dpi_of, force_foreground, handler, monitor_of_point, rect_from_win, set_backdrop,
    set_dark_mode, wheel_delta, wide, x_lparam, y_lparam, BackBuffer, WindowProc, WindowSpec, DWMSBT_MAINWINDOW,
    WM_MOUSELEAVE, WM_NCMOUSELEAVE,
};
use kirie_core::{clipboard, encode, paths, Image};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GdiFlush, IntersectClipRect, InvalidateRect, RestoreDC, SaveDC, ScreenToClient,
    SetBrushOrgEx, SetStretchBltMode, StretchBlt, COLORONCOLOR, HALFTONE, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, VK_CONTROL,
    VK_ESCAPE, VK_RETURN, VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetClientRect, IsWindow, IsZoomed, KillTimer, LoadCursorW, MessageBoxW, PostMessageW, SetCursor,
    SetTimer, SetWindowPos, SetWindowTextW, ShowWindow, HCURSOR, HTCAPTION, HTCLIENT, HTMAXBUTTON, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, IDC_ARROW, IDC_CROSS, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IDNO, IDYES,
    MB_ICONWARNING, MB_YESNOCANCEL, MINMAXINFO, NCCALCSIZE_PARAMS, SM_CXFRAME, SM_CXPADDEDBORDER, SM_CYFRAME,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, WM_ACTIVATE, WM_APP,
    WM_CLOSE, WM_DPICHANGED, WM_DROPFILES, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE,
    WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SIZE,
    WM_TIMER, WS_OVERLAPPEDWINDOW,
};

use crate::actions;
use crate::doc::{blend_ink, Document, Edit, InkKind, Stroke};
use crate::flyout::{InkFlyout, HIGHLIGHTER_COLORS, PEN_COLORS};
use crate::guides::{Protractor, Ruler};

pub const WM_APP_LOAD: u32 = WM_APP + 20;
pub const WM_APP_REFRESH: u32 = WM_APP + 21;
const TIMER_TIP: usize = 1;
const ZOOM_STEPS: [f32; 15] = [0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    New,
    Mode,
    Delay,
    Pen,
    Highlighter,
    Eraser,
    Guides,
    Crop,
    Undo,
    Redo,
    Zoom,
    Save,
    Copy,
    Share,
    More,
    Minimize,
    Maximize,
    Close,
    CropApply,
    CropCancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Icon,
    Chevron,
    Labeled,
    Caption,
}

#[derive(Clone, Copy, Debug)]
struct Item {
    cmd: Cmd,
    rect: Rect,
    kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    None,
    Pen,
    Highlighter,
    Eraser,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handle {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
    Move,
}

#[derive(Clone, Copy, Debug)]
struct CropDrag {
    handle: Handle,
    start: (f32, f32),
    rect: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Snap {
    None,
    Ruler(f32),
    Circle,
}

struct Live {
    stroke: Stroke,
    mask: Mask,
    snap: Snap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Guide {
    Ruler,
    Protractor,
}

enum Drag {
    None,
    Ink,
    Erase,
    Crop(CropDrag),
    Guide(Guide, f32, f32),
    Pan(i32, i32, f32, f32),
}

pub struct Editor {
    dpi: u32,
    pal: Palette,
    mica: bool,
    size: (i32, i32),
    doc: Option<Document>,
    path: Option<PathBuf>,
    zoom: f32,
    ox: f32,
    oy: f32,
    fit: bool,
    comp: BackBuffer,
    buf: Option<BackBuffer>,
    text: TextRenderer,
    tool: Tool,
    live: Option<Live>,
    drag: Drag,
    crop: Option<Rect>,
    ruler: Option<Ruler>,
    protractor: Option<Protractor>,
    items: Vec<Item>,
    seps: Vec<Rect>,
    toolbar_h: i32,
    hover: Option<Cmd>,
    pressed: Option<Cmd>,
    tip: Option<(Cmd, Rect)>,
    tracking: bool,
    mouse: (i32, i32),
    force_close: bool,
    cursors: [HCURSOR; 7],
}

// --- Public entry points -----------------------------------------------------------------------

fn frame_metrics(dpi: u32) -> (i32, i32) {
    unsafe {
        let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        (GetSystemMetricsForDpi(SM_CXFRAME, dpi) + pad, GetSystemMetricsForDpi(SM_CYFRAME, dpi) + pad)
    }
}

pub fn create(image: Option<Image>, path: Option<PathBuf>) -> HWND {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) };
    let (work, _) = monitor_of_point(pt.x, pt.y);
    let editor = Editor {
        dpi: 96,
        pal: current_palette(),
        mica: false,
        size: (0, 0),
        doc: None,
        path: None,
        zoom: 1.0,
        ox: 0.0,
        oy: 0.0,
        fit: true,
        comp: BackBuffer::new(),
        buf: None,
        text: TextRenderer::new(),
        tool: Tool::None,
        live: None,
        drag: Drag::None,
        crop: None,
        ruler: None,
        protractor: None,
        items: Vec::new(),
        seps: Vec::new(),
        toolbar_h: 48,
        hover: None,
        pressed: None,
        tip: None,
        tracking: false,
        mouse: (0, 0),
        force_close: false,
        cursors: unsafe {
            [
                LoadCursorW(null_mut(), IDC_ARROW),
                LoadCursorW(null_mut(), IDC_CROSS),
                LoadCursorW(null_mut(), IDC_SIZEALL),
                LoadCursorW(null_mut(), IDC_SIZENS),
                LoadCursorW(null_mut(), IDC_SIZEWE),
                LoadCursorW(null_mut(), IDC_SIZENWSE),
                LoadCursorW(null_mut(), IDC_SIZENESW),
            ]
        },
    };
    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.Editor",
            title: "Kirie",
            style: WS_OVERLAPPEDWINDOW,
            ex_style: 0,
            rect: Rect::new(work.x + work.w / 6, work.y + work.h / 6, work.w * 2 / 3, work.h * 2 / 3),
            parent: null_mut(),
            cursor: IDC_ARROW,
            icon: crate::app_icon(),
            class_style: 0,
        },
        editor,
    );
    if hwnd.is_null() {
        return hwnd;
    }
    crate::register(hwnd);
    let dpi = dpi_of(hwnd);
    let (fx, fy) = frame_metrics(dpi);
    let (cw, ch) = match &image {
        Some(img) => {
            let m = dp(40.0, dpi);
            (img.width as i32 + 2 * m, img.height as i32 + dp(48.0, dpi) + 2 * m)
        }
        None => (dp(720.0, dpi), dp(400.0, dpi)),
    };
    let cw = clampi(cw, dp(640.0, dpi).min(work.w), (work.w as f32 * 0.85) as i32);
    let ch = clampi(ch, dp(420.0, dpi).min(work.h), (work.h as f32 * 0.85) as i32);
    let (ww, wh) = (cw + 2 * fx, ch + fy);
    let x = work.x + (work.w - ww) / 2;
    let y = work.y + (work.h - wh) / 2;
    if let Some(e) = unsafe { handler::<Editor>(hwnd) } {
        e.dpi = dpi;
        e.mica = set_backdrop(hwnd, DWMSBT_MAINWINDOW);
        set_dark_mode(hwnd, e.pal.dark);
        if let Some(img) = image {
            e.load(hwnd, img, path);
        }
    }
    unsafe {
        DragAcceptFiles(hwnd, 1);
        SetWindowPos(hwnd, null_mut(), x, y, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        ShowWindow(hwnd, SW_SHOW);
    }
    force_foreground(hwnd);
    hwnd
}

fn with_editor<R>(hwnd: HWND, f: impl FnOnce(&mut Editor) -> R) -> Option<R> {
    unsafe {
        if IsWindow(hwnd) == 0 {
            return None;
        }
        handler::<Editor>(hwnd).map(f)
    }
}

/// `clamp` that never panics (an inverted range resolves to `lo`).
fn clampi(v: i32, lo: i32, hi: i32) -> i32 {
    v.min(hi).max(lo)
}

fn ctrl() -> bool {
    unsafe { GetKeyState(VK_CONTROL as i32) < 0 }
}

fn shift() -> bool {
    unsafe { GetKeyState(VK_SHIFT as i32) < 0 }
}

fn invalidate(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, std::ptr::null(), 0);
    }
}

fn invalidate_rect(hwnd: HWND, r: Rect) {
    let rc = RECT { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() };
    unsafe {
        InvalidateRect(hwnd, &rc, 0);
    }
}

/// White under transparent pixels so freeform snips display like the saved PNG would in most viewers.
fn display_flatten(px: &mut [u32], width: u32, r: Rect) {
    for y in r.y..r.bottom() {
        let row = (y as u32 * width) as usize;
        for x in r.x..r.right() {
            let p = &mut px[row + x as usize];
            if *p >> 24 != 255 {
                *p = over(0xFFFF_FFFF, *p);
            }
        }
    }
}

fn mode_icon(m: SnipMode) -> Icon {
    match m {
        SnipMode::Rect => Icon::SnipRect,
        SnipMode::Window => Icon::SnipWindow,
        SnipMode::Full => Icon::SnipFull,
        SnipMode::Freeform => Icon::SnipFreeform,
    }
}

fn mode_label(m: SnipMode) -> &'static str {
    let s = t();
    match m {
        SnipMode::Rect => s.mode_rect,
        SnipMode::Window => s.mode_window,
        SnipMode::Full => s.mode_full,
        SnipMode::Freeform => s.mode_free,
    }
}

fn delay_label(d: u32) -> &'static str {
    let s = t();
    match d {
        3 => s.delay_3,
        5 => s.delay_5,
        10 => s.delay_10,
        _ => s.no_delay,
    }
}

fn tip_text(cmd: Cmd) -> String {
    let s = t();
    let (label, key) = match cmd {
        Cmd::New => (s.new_snip, "Ctrl+N"),
        Cmd::Mode => (s.snip_mode, ""),
        Cmd::Delay => (s.delay, ""),
        Cmd::Pen => (s.pen, ""),
        Cmd::Highlighter => (s.highlighter, ""),
        Cmd::Eraser => (s.eraser, ""),
        Cmd::Guides => (s.ruler, ""),
        Cmd::Crop => (s.crop, "Ctrl+R"),
        Cmd::Undo => (s.undo, "Ctrl+Z"),
        Cmd::Redo => (s.redo, "Ctrl+Y"),
        Cmd::Zoom => (s.zoom, ""),
        Cmd::Save => (s.save_as, "Ctrl+S"),
        Cmd::Copy => (s.copy, "Ctrl+C"),
        Cmd::Share => (s.share, ""),
        Cmd::More => (s.more, ""),
        Cmd::Minimize | Cmd::Maximize | Cmd::Close => ("", ""),
        Cmd::CropApply => (s.apply, "Enter"),
        Cmd::CropCancel => (s.cancel, "Esc"),
    };
    if key.is_empty() {
        label.to_string()
    } else {
        format!("{label} ({key})")
    }
}

// --- Editor ------------------------------------------------------------------------------------

impl Editor {
    fn canvas_rect(&self) -> Rect {
        Rect::new(0, self.toolbar_h, self.size.0, (self.size.1 - self.toolbar_h).max(0))
    }

    fn origin(&self) -> (f32, f32) {
        (self.ox.round(), self.oy.round())
    }

    fn to_img(&self, x: f32, y: f32) -> (f32, f32) {
        let (ox, oy) = self.origin();
        ((x - ox) / self.zoom, (y - oy) / self.zoom)
    }

    fn img_to_client(&self, r: Rect) -> Rect {
        let (ox, oy) = self.origin();
        let z = self.zoom;
        Rect::from_ltrb(
            (ox + r.x as f32 * z).floor() as i32,
            (oy + r.y as f32 * z).floor() as i32,
            (ox + r.right() as f32 * z).ceil() as i32,
            (oy + r.bottom() as f32 * z).ceil() as i32,
        )
    }

    fn image_dest(&self) -> Rect {
        match &self.doc {
            Some(d) => self.img_to_client(d.rect()),
            None => Rect::default(),
        }
    }

    // --- Document ------------------------------------------------------------------------------

    fn load(&mut self, hwnd: HWND, img: Image, path: Option<PathBuf>) {
        self.doc = Some(Document::new(img));
        self.path = path;
        self.crop = None;
        self.live = None;
        self.drag = Drag::None;
        self.fit = true;
        self.sync_comp();
        self.update_title(hwnd);
        self.layout();
        self.apply_fit();
        invalidate(hwnd);
    }

    fn update_title(&self, hwnd: HWND) {
        let title = match &self.path {
            Some(p) => format!("{} - Kirie", p.file_name().and_then(|n| n.to_str()).unwrap_or("")),
            None => "Kirie".to_string(),
        };
        let w = wide(&title);
        unsafe {
            SetWindowTextW(hwnd, w.as_ptr());
        }
    }

    /// Copies the committed document into the display surface.
    fn sync_comp(&mut self) {
        let Some(doc) = &self.doc else { return };
        let (w, h) = (doc.width() as i32, doc.height() as i32);
        self.comp.ensure(w, h);
        let px = self.comp.pixels();
        if px.len() == doc.committed.len() {
            px.copy_from_slice(&doc.committed);
            display_flatten(px, w as u32, Rect::new(0, 0, w, h));
        }
    }

    /// After any document change: refresh, and auto-copy when enabled.
    fn changed(&mut self, hwnd: HWND) {
        self.sync_comp();
        invalidate(hwnd);
        if settings::current().auto_copy {
            if let Some(doc) = &self.doc {
                clipboard::copy_image(hwnd, &doc.flatten());
            }
        }
    }

    // --- View ----------------------------------------------------------------------------------

    fn fit_zoom(&self) -> f32 {
        let Some(doc) = &self.doc else { return 1.0 };
        let area = self.canvas_rect();
        let m = dpf(24.0, self.dpi) * 2.0;
        let zx = (area.w as f32 - m) / doc.width() as f32;
        let zy = (area.h as f32 - m) / doc.height() as f32;
        zx.min(zy).clamp(0.02, 1.0)
    }

    fn apply_fit(&mut self) {
        self.zoom = self.fit_zoom();
        self.clamp_view();
    }

    fn clamp_view(&mut self) {
        let Some(doc) = &self.doc else { return };
        let area = self.canvas_rect();
        let (iw, ih) = (doc.width() as f32 * self.zoom, doc.height() as f32 * self.zoom);
        let m = dpf(24.0, self.dpi);
        if iw + 2.0 * m <= area.w as f32 {
            self.ox = area.x as f32 + (area.w as f32 - iw) / 2.0;
        } else {
            self.ox = self.ox.clamp(area.right() as f32 - iw - m, area.x as f32 + m);
        }
        if ih + 2.0 * m <= area.h as f32 {
            self.oy = area.y as f32 + (area.h as f32 - ih) / 2.0;
        } else {
            self.oy = self.oy.clamp(area.bottom() as f32 - ih - m, area.y as f32 + m);
        }
    }

    fn set_zoom(&mut self, z: f32, anchor: (f32, f32)) {
        let (ix, iy) = self.to_img(anchor.0, anchor.1);
        self.zoom = z.clamp(0.02, 8.0);
        self.ox = anchor.0 - ix * self.zoom;
        self.oy = anchor.1 - iy * self.zoom;
        self.fit = false;
        self.clamp_view();
    }

    fn zoom_step(&mut self, dir: i32, anchor: Option<(f32, f32)>) {
        let z = self.zoom;
        let next = if dir > 0 {
            ZOOM_STEPS.iter().copied().find(|s| *s > z + 0.001).unwrap_or(8.0)
        } else {
            ZOOM_STEPS.iter().rev().copied().find(|s| *s < z - 0.001).unwrap_or(0.1)
        };
        let a = anchor.unwrap_or_else(|| {
            let c = self.canvas_rect();
            (c.x as f32 + c.w as f32 / 2.0, c.y as f32 + c.h as f32 / 2.0)
        });
        self.set_zoom(next, a);
    }

    // --- Layout --------------------------------------------------------------------------------

    fn layout(&mut self) {
        let d = self.dpi;
        let (w, _) = self.size;
        let row = dp(48.0, d);
        let b = dp(40.0, d);
        let bc = dp(54.0, d);
        let gap = dp(2.0, d);
        let top = (row - b) / 2;
        let cap = dp(46.0, d);
        self.items.clear();
        self.seps.clear();
        let mut x = w;
        for cmd in [Cmd::Close, Cmd::Maximize, Cmd::Minimize] {
            x -= cap;
            self.items.push(Item { cmd, rect: Rect::new(x, 0, cap, row), kind: Kind::Caption });
        }
        let right_end = x - dp(8.0, d);
        let mut lx = dp(8.0, d);
        let (tw, _) = self.text.measure(t().new_snip, dp(14.0, d), NORMAL);
        let nw = dp(40.0, d) + tw + dp(12.0, d);
        self.items.push(Item { cmd: Cmd::New, rect: Rect::new(lx, top, nw, b), kind: Kind::Labeled });
        lx += nw + gap;
        for cmd in [Cmd::Mode, Cmd::Delay] {
            self.items.push(Item { cmd, rect: Rect::new(lx, top, bc, b), kind: Kind::Chevron });
            lx += bc + gap;
        }
        let left_end = lx;
        let has_doc = self.doc.is_some();
        let right: Vec<Cmd> = if has_doc && self.crop.is_none() {
            vec![Cmd::Zoom, Cmd::Save, Cmd::Copy, Cmd::Share, Cmd::More]
        } else {
            vec![Cmd::More]
        };
        let rw = right.len() as i32 * (b + gap) - gap;
        let mut rx = right_end - rw;
        let right_start = rx;
        for cmd in right {
            self.items.push(Item { cmd, rect: Rect::new(rx, top, b, b), kind: Kind::Icon });
            rx += b + gap;
        }
        self.toolbar_h = row;
        if !has_doc {
            return;
        }
        // Centre group: None entries are separators.
        let center: Vec<Option<(Cmd, i32, Kind)>> = if self.crop.is_some() {
            vec![Some((Cmd::CropApply, b, Kind::Icon)), Some((Cmd::CropCancel, b, Kind::Icon))]
        } else {
            vec![
                Some((Cmd::Pen, bc, Kind::Chevron)),
                Some((Cmd::Highlighter, bc, Kind::Chevron)),
                Some((Cmd::Eraser, b, Kind::Icon)),
                Some((Cmd::Guides, b, Kind::Icon)),
                Some((Cmd::Crop, b, Kind::Icon)),
                None,
                Some((Cmd::Undo, b, Kind::Icon)),
                Some((Cmd::Redo, b, Kind::Icon)),
            ]
        };
        let sep = dp(9.0, d);
        let total: i32 = center.iter().map(|c| c.map(|(_, w, _)| w + gap).unwrap_or(sep)).sum::<i32>() - gap;
        let avail = right_start - left_end - dp(16.0, d);
        let (mut cx, cy) = if total <= avail {
            let ideal = (w - total) / 2;
            (clampi(ideal, left_end + dp(8.0, d), right_start - dp(8.0, d) - total), top)
        } else {
            self.toolbar_h = row * 2;
            (((w - total) / 2).max(dp(8.0, d)), row + top)
        };
        for c in center {
            match c {
                Some((cmd, bw, kind)) => {
                    self.items.push(Item { cmd, rect: Rect::new(cx, cy, bw, b), kind });
                    cx += bw + gap;
                }
                None => {
                    self.seps.push(Rect::new(cx + sep / 2, cy + dp(10.0, d), 1, b - dp(20.0, d)));
                    cx += sep;
                }
            }
        }
    }

    fn item(&self, cmd: Cmd) -> Option<Item> {
        self.items.iter().copied().find(|i| i.cmd == cmd)
    }

    fn hit_item(&self, x: i32, y: i32) -> Option<Item> {
        self.items.iter().copied().find(|i| i.rect.contains(x, y))
    }

    fn enabled(&self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Undo => self.doc.as_ref().map(|d| d.can_undo()).unwrap_or(false),
            Cmd::Redo => self.doc.as_ref().map(|d| d.can_redo()).unwrap_or(false),
            _ => true,
        }
    }

    fn selected(&self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Pen => self.tool == Tool::Pen,
            Cmd::Highlighter => self.tool == Tool::Highlighter,
            Cmd::Eraser => self.tool == Tool::Eraser,
            Cmd::Guides => self.ruler.is_some() || self.protractor.is_some(),
            _ => false,
        }
    }

    fn screen_rect(&self, hwnd: HWND, r: Rect) -> Rect {
        let mut p = POINT { x: r.x, y: r.y };
        unsafe { windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut p) };
        Rect::new(p.x, p.y, r.w, r.h)
    }

    // --- Painting ------------------------------------------------------------------------------

    fn paint(&mut self, hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let (w, h) = self.size;
            if w > 0 && h > 0 {
                let mut buf = self.buf.take().unwrap_or_else(BackBuffer::new);
                buf.ensure(w, h);
                let area = self.canvas_rect();
                {
                    let mut c = buf.canvas();
                    let tb = Rect::new(0, 0, w, self.toolbar_h);
                    if self.mica {
                        c.set_rect(tb, 0);
                    } else {
                        c.set_rect(tb, self.pal.window.premul());
                    }
                    c.set_rect(area, self.pal.canvas.premul());
                }
                self.draw_image(&mut buf, area);
                {
                    let mut c = buf.canvas();
                    c.set_clip(area);
                    if self.doc.is_some() {
                        self.draw_overlays(&mut c);
                    } else {
                        self.draw_empty(&mut c, area);
                    }
                    c.reset_clip();
                    self.draw_toolbar(&mut c);
                    self.draw_tip(&mut c);
                }
                buf.present(hdc, Rect::new(0, 0, w, h));
                self.buf = Some(buf);
            }
            EndPaint(hwnd, &ps);
        }
    }

    fn draw_image(&mut self, buf: &mut BackBuffer, area: Rect) {
        let Some(doc) = &self.doc else { return };
        let (iw, ih) = (doc.width() as i32, doc.height() as i32);
        let dest = self.image_dest();
        let vis = dest.intersect(&area);
        if vis.is_empty() {
            return;
        }
        let (ox, oy) = self.origin();
        let z = self.zoom;
        let hdc = buf.dc();
        unsafe {
            let saved = SaveDC(hdc);
            IntersectClipRect(hdc, area.x, area.y, area.right(), area.bottom());
            if z >= 1.0 {
                let sx0 = (((vis.x as f32 - ox) / z).floor() as i32).clamp(0, iw);
                let sy0 = (((vis.y as f32 - oy) / z).floor() as i32).clamp(0, ih);
                let sx1 = (((vis.right() as f32 - ox) / z).ceil() as i32).clamp(0, iw);
                let sy1 = (((vis.bottom() as f32 - oy) / z).ceil() as i32).clamp(0, ih);
                let dx0 = (ox + sx0 as f32 * z).round() as i32;
                let dy0 = (oy + sy0 as f32 * z).round() as i32;
                let dx1 = (ox + sx1 as f32 * z).round() as i32;
                let dy1 = (oy + sy1 as f32 * z).round() as i32;
                SetStretchBltMode(hdc, COLORONCOLOR);
                StretchBlt(
                    hdc,
                    dx0,
                    dy0,
                    dx1 - dx0,
                    dy1 - dy0,
                    self.comp.dc(),
                    sx0,
                    sy0,
                    sx1 - sx0,
                    sy1 - sy0,
                    SRCCOPY,
                );
            } else {
                SetStretchBltMode(hdc, HALFTONE);
                SetBrushOrgEx(hdc, 0, 0, null_mut());
                StretchBlt(hdc, dest.x, dest.y, dest.w, dest.h, self.comp.dc(), 0, 0, iw, ih, SRCCOPY);
            }
            RestoreDC(hdc, saved);
            GdiFlush();
        }
        let mut c = buf.canvas();
        c.make_opaque(vis);
        c.set_clip(area);
        c.stroke_round_rect(
            dest.x as f32 - 1.0,
            dest.y as f32 - 1.0,
            dest.w as f32 + 2.0,
            dest.h as f32 + 2.0,
            0.0,
            1.0,
            self.pal.divider,
        );
    }

    fn draw_empty(&mut self, c: &mut Canvas, area: Rect) {
        let d = self.dpi;
        let s = t();
        let pal = self.pal;
        let cy = area.y + area.h / 2;
        let isz = dpf(48.0, d);
        icons::draw(
            c,
            Icon::Scissors,
            (area.x + area.w / 2) as f32 - isz / 2.0,
            cy as f32 - isz - dpf(24.0, d),
            isz,
            pal.text_secondary,
        );
        let r1 = Rect::new(area.x + dp(16.0, d), cy, area.w - dp(32.0, d), dp(28.0, d));
        self.text.draw(c, s.empty_title, r1, dp(16.0, d), SEMIBOLD, pal.text, Align::Center);
        let r2 = Rect::new(r1.x, r1.bottom() + dp(4.0, d), r1.w, dp(22.0, d));
        self.text.draw(c, s.empty_body, r2, dp(13.0, d), NORMAL, pal.text_secondary, Align::Center);
    }

    fn draw_overlays(&mut self, c: &mut Canvas) {
        let d = self.dpi;
        let pal = self.pal;
        if let (Some(crop), Some(doc)) = (self.crop, &self.doc) {
            let dest = self.img_to_client(doc.rect());
            let cr = self.img_to_client(crop);
            let shade = Color::argb(0x99, 0, 0, 0);
            c.fill_rect(Rect::from_ltrb(dest.x, dest.y, dest.right(), cr.y), shade);
            c.fill_rect(Rect::from_ltrb(dest.x, cr.bottom(), dest.right(), dest.bottom()), shade);
            c.fill_rect(Rect::from_ltrb(dest.x, cr.y, cr.x, cr.bottom()), shade);
            c.fill_rect(Rect::from_ltrb(cr.right(), cr.y, dest.right(), cr.bottom()), shade);
            c.stroke_round_rect(cr.x as f32, cr.y as f32, cr.w as f32, cr.h as f32, 0.0, 1.0, Color::WHITE);
            let (t4, l) = (dpf(4.0, d), dpf(22.0, d));
            let (x0, y0, x1, y1) = (cr.x as f32, cr.y as f32, cr.right() as f32, cr.bottom() as f32);
            let dark = Color::argb(0x80, 0, 0, 0);
            let segs = [
                (x0, y0, x0 + l, y0),
                (x0, y0, x0, y0 + l),
                (x1, y0, x1 - l, y0),
                (x1, y0, x1, y0 + l),
                (x0, y1, x0 + l, y1),
                (x0, y1, x0, y1 - l),
                (x1, y1, x1 - l, y1),
                (x1, y1, x1, y1 - l),
                ((x0 + x1) / 2.0 - l / 2.0, y0, (x0 + x1) / 2.0 + l / 2.0, y0),
                ((x0 + x1) / 2.0 - l / 2.0, y1, (x0 + x1) / 2.0 + l / 2.0, y1),
                (x0, (y0 + y1) / 2.0 - l / 2.0, x0, (y0 + y1) / 2.0 + l / 2.0),
                (x1, (y0 + y1) / 2.0 - l / 2.0, x1, (y0 + y1) / 2.0 + l / 2.0),
            ];
            for (a, b, e, f) in segs {
                c.line(a, b, e, f, t4 + 2.0, dark);
            }
            for (a, b, e, f) in segs {
                c.line(a, b, e, f, t4, Color::WHITE);
            }
        }
        if let Some(r) = self.ruler {
            r.draw(c, &mut self.text, &pal, d);
        }
        if let Some(p) = self.protractor {
            p.draw(c, &mut self.text, &pal, d);
        }
        if self.tool == Tool::Eraser && self.canvas_rect().contains(self.mouse.0, self.mouse.1) && self.crop.is_none() {
            let (mx, my) = (self.mouse.0 as f32, self.mouse.1 as f32);
            let r = dpf(8.0, d);
            c.stroke_circle(mx, my, r + 1.0, 1.0, Color::argb(0xA0, 0, 0, 0));
            c.stroke_circle(mx, my, r, 1.0, Color::WHITE);
        }
    }

    fn draw_toolbar(&mut self, c: &mut Canvas) {
        let d = self.dpi;
        let pal = self.pal;
        let settings = settings::current();
        for s in &self.seps {
            c.fill_rect(*s, pal.divider);
        }
        if self.toolbar_h > dp(48.0, d) {
            c.fill_rect(Rect::new(0, dp(48.0, d), self.size.0, 1), pal.divider);
        }
        c.fill_rect(Rect::new(0, self.toolbar_h - 1, self.size.0, 1), pal.divider);
        let items = self.items.clone();
        for it in items {
            let enabled = self.enabled(it.cmd);
            let hover = enabled && self.hover == Some(it.cmd);
            let pressed = hover && self.pressed == Some(it.cmd);
            let r = it.rect;
            let fg = if enabled { pal.text } else { pal.text_disabled };
            if it.kind == Kind::Caption {
                let icon = match it.cmd {
                    Cmd::Minimize => Icon::Minimize,
                    Cmd::Maximize => {
                        if unsafe { IsZoomed(self.hwnd_hint()) } != 0 {
                            Icon::Restore
                        } else {
                            Icon::Maximize
                        }
                    }
                    _ => Icon::Close,
                };
                let mut col = pal.text;
                if hover && it.cmd == Cmd::Close {
                    c.fill_rect(r, if pressed { Color::hex(0x94141E) } else { Color::hex(0xC42B1C) });
                    col = Color::WHITE;
                } else if hover {
                    c.fill_rect(r, if pressed { pal.pressed } else { pal.hover });
                }
                icons::draw_centered(c, icon, r, dpf(10.0, d), col);
                continue;
            }
            if it.cmd == Cmd::CropApply {
                let col = if hover { pal.accent.mix(Color::WHITE, 0.12) } else { pal.accent };
                c.fill_round_rect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, dpf(4.0, d), col);
                icons::draw_centered(c, Icon::Check, r, dpf(16.0, d), pal.on_accent);
                continue;
            }
            button_bg(c, r, &pal, hover, pressed, self.selected(it.cmd), dpf(4.0, d));
            match it.kind {
                Kind::Labeled => {
                    let ir = Rect::new(r.x + dp(10.0, d), r.y, dp(18.0, d), r.h);
                    icons::draw_centered(c, Icon::Plus, ir, dpf(16.0, d), fg);
                    let tr = Rect::new(r.x + dp(34.0, d), r.y, r.w - dp(38.0, d), r.h);
                    self.text.draw(c, t().new_snip, tr, dp(14.0, d), NORMAL, fg, Align::Left);
                }
                Kind::Chevron => {
                    let icon = match it.cmd {
                        Cmd::Mode => mode_icon(settings.mode),
                        Cmd::Delay => Icon::Clock,
                        Cmd::Pen => Icon::Pen,
                        _ => Icon::Highlighter,
                    };
                    let ir = Rect::new(r.x + dp(4.0, d), r.y, r.w - dp(20.0, d), r.h);
                    icons::draw_centered(c, icon, ir, dpf(16.0, d), fg);
                    let cr = Rect::new(r.right() - dp(18.0, d), r.y, dp(12.0, d), r.h);
                    icons::draw_centered(c, Icon::ChevronDown, cr, dpf(10.0, d), pal.text_secondary);
                    let swatch = match it.cmd {
                        Cmd::Pen => Some(settings.pen_color),
                        Cmd::Highlighter => Some(settings.highlighter_color),
                        _ => None,
                    };
                    if let Some(col) = swatch {
                        let bw = dpf(14.0, d);
                        let bx = ir.x as f32 + (ir.w as f32 - bw) / 2.0;
                        c.fill_round_rect(bx, r.bottom() as f32 - dpf(8.0, d), bw, dpf(3.0, d), dpf(1.5, d), col);
                    }
                    if it.cmd == Cmd::Delay && settings.delay > 0 {
                        let label = settings.delay.to_string();
                        let bw = dp(14.0, d);
                        let badge = Rect::new(ir.right() - bw + dp(2.0, d), r.y + dp(4.0, d), bw, bw);
                        c.fill_round_rect(
                            badge.x as f32,
                            badge.y as f32,
                            bw as f32,
                            bw as f32,
                            bw as f32 / 2.0,
                            pal.accent,
                        );
                        self.text.draw(c, &label, badge, dp(10.0, d), NORMAL, pal.on_accent, Align::Center);
                    }
                }
                _ => {
                    let icon = match it.cmd {
                        Cmd::Eraser => Icon::Eraser,
                        Cmd::Guides => Icon::Ruler,
                        Cmd::Crop => Icon::Crop,
                        Cmd::Undo => Icon::Undo,
                        Cmd::Redo => Icon::Redo,
                        Cmd::Zoom => Icon::ZoomIn,
                        Cmd::Save => Icon::Save,
                        Cmd::Copy => Icon::Copy,
                        Cmd::Share => Icon::Share,
                        Cmd::CropCancel => Icon::Close,
                        _ => Icon::More,
                    };
                    icons::draw_centered(c, icon, r, dpf(16.0, d), fg);
                }
            }
        }
    }

    fn draw_tip(&mut self, c: &mut Canvas) {
        let Some((cmd, r)) = self.tip else { return };
        let label = tip_text(cmd);
        if label.is_empty() {
            return;
        }
        let pal = self.pal;
        let rad = dpf(4.0, self.dpi);
        c.shadow(r.x as f32, r.y as f32 + 1.0, r.w as f32, r.h as f32, rad, dpf(6.0, self.dpi), 40);
        c.fill_round_rect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, rad, pal.flyout);
        c.stroke_round_rect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, rad, 1.0, pal.flyout_border);
        self.text.draw(c, &label, r, dp(12.0, self.dpi), NORMAL, pal.text, Align::Center);
    }

    /// The window handle is not stored; the maximize glyph only needs any handle of ours, so the
    /// paint path records it here.
    fn hwnd_hint(&self) -> HWND {
        HWND_HINT.with(|h| h.get())
    }

    fn tip_rect(&mut self, cmd: Cmd) -> Option<Rect> {
        let it = self.item(cmd)?;
        let label = tip_text(cmd);
        if label.is_empty() {
            return None;
        }
        let (tw, _) = self.text.measure(&label, dp(12.0, self.dpi), NORMAL);
        let w = tw + dp(16.0, self.dpi);
        let h = dp(28.0, self.dpi);
        let x = clampi(it.rect.x + it.rect.w / 2 - w / 2, dp(4.0, self.dpi), self.size.0 - w - dp(4.0, self.dpi));
        Some(Rect::new(x, it.rect.bottom() + dp(6.0, self.dpi), w, h))
    }

    // --- Interaction ---------------------------------------------------------------------------

    fn set_hover(&mut self, hwnd: HWND, h: Option<Cmd>) {
        if h == self.hover {
            return;
        }
        self.hover = h;
        self.tip = None;
        unsafe {
            KillTimer(hwnd, TIMER_TIP);
            if h.is_some() {
                SetTimer(hwnd, TIMER_TIP, 600, None);
            }
        }
        invalidate(hwnd);
    }

    fn ink_width(&self, kind: InkKind) -> f32 {
        let s = settings::current();
        let px = match kind {
            InkKind::Pen => s.pen_size,
            InkKind::Highlighter => s.highlighter_size,
        } as f32;
        dpf(px, self.dpi) / self.zoom
    }

    fn snap_point(&self, snap: Snap, x: f32, y: f32, ink_radius_client: f32) -> (f32, f32) {
        match snap {
            Snap::Ruler(edge) => self.ruler.map(|r| r.project(x, y, edge, ink_radius_client)).unwrap_or((x, y)),
            Snap::Circle => self.protractor.map(|p| p.project(x, y, ink_radius_client)).unwrap_or((x, y)),
            Snap::None => (x, y),
        }
    }

    fn begin_ink(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(doc) = &self.doc else { return };
        let kind = if self.tool == Tool::Highlighter { InkKind::Highlighter } else { InkKind::Pen };
        let s = settings::current();
        let color = if kind == InkKind::Pen { s.pen_color } else { s.highlighter_color };
        let width = self.ink_width(kind);
        let tol = dpf(16.0, self.dpi);
        let (fx, fy) = (x as f32, y as f32);
        let snap = if let Some(e) = self.ruler.and_then(|r| r.edge_near(fx, fy, tol)) {
            Snap::Ruler(e)
        } else if self.protractor.map(|p| p.edge_near(fx, fy, tol)).unwrap_or(false) {
            Snap::Circle
        } else {
            Snap::None
        };
        let ir = width * self.zoom / 2.0;
        let (sx, sy) = self.snap_point(snap, fx, fy, ir);
        let p = self.to_img(sx, sy);
        let mask = Mask::new(doc.rect());
        let stroke = Stroke { kind, color, width, points: vec![p] };
        self.live = Some(Live { stroke, mask, snap });
        self.drag = Drag::Ink;
        if let Some(r) = self.extend_ink(p, true) {
            invalidate_rect(hwnd, self.img_to_client(r).inflate(2));
        }
    }

    /// Adds a point to the live stroke and refreshes the display surface; returns the dirty image rect.
    fn extend_ink(&mut self, p: (f32, f32), first: bool) -> Option<Rect> {
        let doc = self.doc.as_ref()?;
        let live = self.live.as_mut()?;
        let last = *live.stroke.points.last()?;
        if !first {
            if (last.0 - p.0).abs() + (last.1 - p.1).abs() < 0.5 {
                return None;
            }
            live.stroke.points.push(p);
        }
        let r = live.stroke.segment_into(&mut live.mask, last, p);
        if r.is_empty() {
            return None;
        }
        let w = doc.width();
        let px = self.comp.pixels();
        if px.len() != doc.committed.len() {
            return None;
        }
        blend_ink(px, w, &doc.committed, &live.mask, r, live.stroke.kind, live.stroke.color);
        display_flatten(px, w, r);
        Some(r)
    }

    fn move_ink(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(live) = &self.live else { return };
        let snap = live.snap;
        let ir = live.stroke.width * self.zoom / 2.0;
        let (sx, sy) = self.snap_point(snap, x as f32, y as f32, ir);
        let p = self.to_img(sx, sy);
        if let Some(r) = self.extend_ink(p, false) {
            invalidate_rect(hwnd, self.img_to_client(r).inflate(2));
        }
    }

    fn end_ink(&mut self, hwnd: HWND) {
        if let (Some(live), Some(doc)) = (self.live.take(), self.doc.as_mut()) {
            doc.edit(Edit::PushStroke(live.stroke));
            self.changed(hwnd);
        }
    }

    fn erase_at(&mut self, hwnd: HWND, x: i32, y: i32) {
        let (ix, iy) = self.to_img(x as f32, y as f32);
        let radius = dpf(8.0, self.dpi) / self.zoom;
        let Some(doc) = self.doc.as_mut() else { return };
        let hits = doc.strokes_near(ix, iy, radius);
        if !hits.is_empty() {
            doc.edit(Edit::RemoveStrokes(hits));
            self.changed(hwnd);
        }
    }

    fn crop_hit(&self, x: i32, y: i32) -> Option<Handle> {
        let crop = self.crop?;
        let cr = self.img_to_client(crop);
        let tol = dp(12.0, self.dpi);
        let near = |a: i32, b: i32| (a - b).abs() <= tol;
        let in_x = x >= cr.x - tol && x <= cr.right() + tol;
        let in_y = y >= cr.y - tol && y <= cr.bottom() + tol;
        let (l, r, t, b) = (near(x, cr.x), near(x, cr.right()), near(y, cr.y), near(y, cr.bottom()));
        let h = match (l && in_y, r && in_y, t && in_x, b && in_x) {
            (true, _, true, _) => Handle::NW,
            (_, true, true, _) => Handle::NE,
            (true, _, _, true) => Handle::SW,
            (_, true, _, true) => Handle::SE,
            (true, _, _, _) => Handle::W,
            (_, true, _, _) => Handle::E,
            (_, _, true, _) => Handle::N,
            (_, _, _, true) => Handle::S,
            _ if cr.contains(x, y) => Handle::Move,
            _ => return None,
        };
        Some(h)
    }

    fn crop_drag_to(&mut self, cd: CropDrag, x: i32, y: i32) {
        let Some(doc) = &self.doc else { return };
        let (ix, iy) = self.to_img(x as f32, y as f32);
        let (dx, dy) = ((ix - cd.start.0).round() as i32, (iy - cd.start.1).round() as i32);
        let s = cd.rect;
        let (mut l, mut t, mut r, mut b) = (s.x, s.y, s.right(), s.bottom());
        match cd.handle {
            Handle::Move => {
                let bounds = doc.rect();
                let nx = clampi(s.x + dx, 0, bounds.w - s.w);
                let ny = clampi(s.y + dy, 0, bounds.h - s.h);
                self.crop = Some(Rect::new(nx, ny, s.w, s.h));
                return;
            }
            Handle::N => t += dy,
            Handle::S => b += dy,
            Handle::E => r += dx,
            Handle::W => l += dx,
            Handle::NE => {
                t += dy;
                r += dx;
            }
            Handle::NW => {
                t += dy;
                l += dx;
            }
            Handle::SE => {
                b += dy;
                r += dx;
            }
            Handle::SW => {
                b += dy;
                l += dx;
            }
        }
        let min = 4;
        let bounds = doc.rect();
        let min_w = min.min(bounds.w);
        let min_h = min.min(bounds.h);
        l = clampi(l, 0, bounds.w - min_w);
        t = clampi(t, 0, bounds.h - min_h);
        r = clampi(r, l + min_w, bounds.w);
        b = clampi(b, t + min_h, bounds.h);
        self.crop = Some(Rect::from_ltrb(l, t, r, b));
    }

    fn guide_at(&self, x: f32, y: f32) -> Option<Guide> {
        if self.protractor.map(|p| p.contains(x, y)).unwrap_or(false) {
            return Some(Guide::Protractor);
        }
        if self.ruler.map(|r| r.contains(x, y)).unwrap_or(false) {
            return Some(Guide::Ruler);
        }
        None
    }

    fn near_guide_edge(&self, x: f32, y: f32) -> bool {
        let tol = dpf(16.0, self.dpi);
        self.ruler.and_then(|r| r.edge_near(x, y, tol)).is_some()
            || self.protractor.map(|p| p.edge_near(x, y, tol)).unwrap_or(false)
    }

    fn can_pan(&self) -> bool {
        let Some(doc) = &self.doc else { return false };
        let a = self.canvas_rect();
        doc.width() as f32 * self.zoom > a.w as f32 || doc.height() as f32 * self.zoom > a.h as f32
    }

    fn mouse_down(&mut self, hwnd: HWND, x: i32, y: i32) {
        unsafe { SetCapture(hwnd) };
        self.tip = None;
        if let Some(it) = self.hit_item(x, y) {
            if self.enabled(it.cmd) {
                self.pressed = Some(it.cmd);
                invalidate(hwnd);
            }
            return;
        }
        if !self.canvas_rect().contains(x, y) || self.doc.is_none() {
            return;
        }
        let (fx, fy) = (x as f32, y as f32);
        if self.crop.is_some() {
            if let Some(h) = self.crop_hit(x, y) {
                let start = self.to_img(fx, fy);
                self.drag = Drag::Crop(CropDrag { handle: h, start, rect: self.crop.unwrap_or_default() });
            }
            return;
        }
        let inking = matches!(self.tool, Tool::Pen | Tool::Highlighter);
        if !(inking && self.near_guide_edge(fx, fy)) {
            if let Some(g) = self.guide_at(fx, fy) {
                let (cx, cy) = match g {
                    Guide::Ruler => self.ruler.map(|r| (r.cx, r.cy)).unwrap_or_default(),
                    Guide::Protractor => self.protractor.map(|p| (p.cx, p.cy)).unwrap_or_default(),
                };
                self.drag = Drag::Guide(g, cx - fx, cy - fy);
                return;
            }
        }
        match self.tool {
            Tool::Pen | Tool::Highlighter => self.begin_ink(hwnd, x, y),
            Tool::Eraser => {
                self.drag = Drag::Erase;
                self.erase_at(hwnd, x, y);
            }
            Tool::None => {
                if self.can_pan() {
                    self.drag = Drag::Pan(x, y, self.ox, self.oy);
                }
            }
        }
    }

    fn mouse_move(&mut self, hwnd: HWND, x: i32, y: i32) {
        let prev = self.mouse;
        self.mouse = (x, y);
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
        match self.drag {
            Drag::Ink => {
                self.move_ink(hwnd, x, y);
                return;
            }
            Drag::Erase => {
                self.erase_at(hwnd, x, y);
                invalidate(hwnd);
                return;
            }
            Drag::Crop(cd) => {
                self.crop_drag_to(cd, x, y);
                invalidate(hwnd);
                return;
            }
            Drag::Guide(g, dx, dy) => {
                let (nx, ny) = (x as f32 + dx, y as f32 + dy);
                match g {
                    Guide::Ruler => {
                        if let Some(r) = self.ruler.as_mut() {
                            r.cx = nx;
                            r.cy = ny;
                        }
                    }
                    Guide::Protractor => {
                        if let Some(p) = self.protractor.as_mut() {
                            p.cx = nx;
                            p.cy = ny;
                        }
                    }
                }
                invalidate(hwnd);
                return;
            }
            Drag::Pan(sx, sy, ox, oy) => {
                self.ox = ox + (x - sx) as f32;
                self.oy = oy + (y - sy) as f32;
                self.fit = false;
                self.clamp_view();
                invalidate(hwnd);
                return;
            }
            Drag::None => {}
        }
        let h = self.hit_item(x, y).map(|i| i.cmd).filter(|c| self.enabled(*c));
        self.set_hover(hwnd, h);
        if self.tool == Tool::Eraser {
            let r = dp(10.0, self.dpi);
            invalidate_rect(hwnd, Rect::new(prev.0 - r, prev.1 - r, 2 * r, 2 * r));
            invalidate_rect(hwnd, Rect::new(x - r, y - r, 2 * r, 2 * r));
        }
    }

    fn mouse_up(&mut self, hwnd: HWND, x: i32, y: i32) {
        unsafe { ReleaseCapture() };
        if let Some(p) = self.pressed.take() {
            invalidate(hwnd);
            if self.hit_item(x, y).map(|i| i.cmd) == Some(p) {
                self.command(hwnd, p);
            }
            return;
        }
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Ink => self.end_ink(hwnd),
            Drag::Crop(_) | Drag::Guide(..) => invalidate(hwnd),
            _ => {}
        }
    }

    fn cursor_for(&self, x: i32, y: i32) -> HCURSOR {
        let [arrow, cross, all, ns, we, nwse, nesw] = self.cursors;
        if let Drag::Pan(..) = self.drag {
            return all;
        }
        if !self.canvas_rect().contains(x, y) || self.doc.is_none() {
            return arrow;
        }
        if self.crop.is_some() {
            return match self.crop_hit(x, y) {
                Some(Handle::N) | Some(Handle::S) => ns,
                Some(Handle::E) | Some(Handle::W) => we,
                Some(Handle::NW) | Some(Handle::SE) => nwse,
                Some(Handle::NE) | Some(Handle::SW) => nesw,
                Some(Handle::Move) => all,
                None => arrow,
            };
        }
        let (fx, fy) = (x as f32, y as f32);
        let inking = matches!(self.tool, Tool::Pen | Tool::Highlighter);
        if self.guide_at(fx, fy).is_some() && !(inking && self.near_guide_edge(fx, fy)) {
            return all;
        }
        match self.tool {
            Tool::Pen | Tool::Highlighter | Tool::Eraser => cross,
            Tool::None if self.can_pan() => all,
            Tool::None => arrow,
        }
    }

    fn select_tool(&mut self, hwnd: HWND, tool: Tool) {
        self.tool = tool;
        invalidate(hwnd);
    }

    fn enter_crop(&mut self, hwnd: HWND) {
        let Some(doc) = &self.doc else { return };
        self.crop = Some(doc.rect());
        self.tool = Tool::None;
        self.layout();
        invalidate(hwnd);
    }

    fn exit_crop(&mut self, hwnd: HWND, apply: bool) {
        let Some(r) = self.crop.take() else { return };
        self.drag = Drag::None;
        if apply {
            if let Some(doc) = self.doc.as_mut() {
                doc.crop(r);
            }
            self.fit = true;
            self.layout();
            self.apply_fit();
            self.changed(hwnd);
        } else {
            self.layout();
        }
        invalidate(hwnd);
    }

    fn undo(&mut self, hwnd: HWND, redo: bool) {
        let Some(doc) = self.doc.as_mut() else { return };
        let size = (doc.width(), doc.height());
        let done = if redo { doc.redo() } else { doc.undo() };
        if done {
            if (doc.width(), doc.height()) != size {
                self.fit = true;
                self.layout();
                self.apply_fit();
            }
            self.changed(hwnd);
        }
    }

    fn copy(&mut self, hwnd: HWND) {
        if let Some(doc) = &self.doc {
            clipboard::copy_image(hwnd, &doc.flatten());
        }
    }

    fn suggested_name(&self) -> String {
        match &self.path {
            Some(p) => p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string()),
            None => None,
        }
        .unwrap_or_else(|| paths::timestamp_name(t().file_prefix))
    }

    /// Exports the current image to a file other programs can open.
    fn external_file(&self) -> Option<PathBuf> {
        let doc = self.doc.as_ref()?;
        if !doc.dirty() {
            if let Some(p) = &self.path {
                if p.exists() {
                    return Some(p.clone());
                }
            }
        }
        actions::export_temp(&doc.flatten(), &self.suggested_name())
    }

    fn command(&mut self, hwnd: HWND, cmd: Cmd) {
        match cmd {
            Cmd::New => (crate::callbacks().new_snip)(hwnd),
            Cmd::Minimize => unsafe {
                ShowWindow(hwnd, SW_MINIMIZE);
            },
            Cmd::Maximize => unsafe {
                ShowWindow(hwnd, if IsZoomed(hwnd) != 0 { SW_RESTORE } else { SW_MAXIMIZE });
            },
            Cmd::Close => unsafe {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            },
            Cmd::Pen | Cmd::Highlighter => {
                let tool = if cmd == Cmd::Pen { Tool::Pen } else { Tool::Highlighter };
                if self.tool == tool {
                    if !popup_recently_closed() {
                        let anchor = self.item(cmd).map(|i| self.screen_rect(hwnd, i.rect)).unwrap_or_default();
                        defer(move || ink_flyout(hwnd, tool == Tool::Pen, anchor));
                    }
                } else {
                    self.select_tool(hwnd, tool);
                }
            }
            Cmd::Eraser => {
                if self.tool == Tool::Eraser {
                    if !popup_recently_closed() {
                        let anchor = self.item(cmd).map(|i| self.screen_rect(hwnd, i.rect)).unwrap_or_default();
                        defer(move || eraser_menu(hwnd, anchor));
                    }
                } else {
                    self.select_tool(hwnd, Tool::Eraser);
                }
            }
            Cmd::Undo => self.undo(hwnd, false),
            Cmd::Redo => self.undo(hwnd, true),
            Cmd::Crop => self.enter_crop(hwnd),
            Cmd::CropApply => self.exit_crop(hwnd, true),
            Cmd::CropCancel => self.exit_crop(hwnd, false),
            Cmd::Copy => self.copy(hwnd),
            Cmd::Save => defer(move || {
                save_as(hwnd);
            }),
            Cmd::Share => defer(move || share(hwnd)),
            Cmd::Mode | Cmd::Delay | Cmd::Guides | Cmd::Zoom | Cmd::More => {
                if popup_recently_closed() {
                    return;
                }
                let anchor = self.item(cmd).map(|i| self.screen_rect(hwnd, i.rect)).unwrap_or_default();
                defer(move || toolbar_menu(hwnd, cmd, anchor));
            }
        }
    }

    fn key(&mut self, hwnd: HWND, vk: u32) -> bool {
        let c = ctrl();
        if vk == VK_ESCAPE as u32 {
            if self.crop.is_some() {
                self.exit_crop(hwnd, false);
            } else if self.tool != Tool::None {
                self.select_tool(hwnd, Tool::None);
            }
            return true;
        }
        if vk == VK_RETURN as u32 && self.crop.is_some() {
            self.exit_crop(hwnd, true);
            return true;
        }
        if !c {
            return false;
        }
        let has_doc = self.doc.is_some();
        match vk {
            0x4E => self.command(hwnd, Cmd::New),
            0x4F => defer(move || open_file(hwnd)),
            0x53 if has_doc => defer(move || {
                save_as(hwnd);
            }),
            0x43 if has_doc => self.copy(hwnd),
            0x5A if has_doc => self.undo(hwnd, shift()),
            0x59 if has_doc => self.undo(hwnd, true),
            0x50 if has_doc => defer(move || print(hwnd)),
            0x52 if has_doc => {
                if self.crop.is_some() {
                    self.exit_crop(hwnd, false);
                } else {
                    self.enter_crop(hwnd);
                }
            }
            0xBB | 0x6B if has_doc => {
                self.zoom_step(1, None);
                invalidate(hwnd);
            }
            0xBD | 0x6D if has_doc => {
                self.zoom_step(-1, None);
                invalidate(hwnd);
            }
            0x30 | 0x60 if has_doc => {
                self.fit = true;
                self.apply_fit();
                invalidate(hwnd);
            }
            0x31 | 0x61 if has_doc => {
                let c = self.canvas_rect();
                self.set_zoom(1.0, (c.x as f32 + c.w as f32 / 2.0, c.y as f32 + c.h as f32 / 2.0));
                invalidate(hwnd);
            }
            _ => return false,
        }
        true
    }

    fn wheel(&mut self, hwnd: HWND, wp: WPARAM, lp: LPARAM) {
        let mut pt = POINT { x: x_lparam(lp), y: y_lparam(lp) };
        unsafe { ScreenToClient(hwnd, &mut pt) };
        let notches = wheel_delta(wp) as f32 / 120.0;
        let (fx, fy) = (pt.x as f32, pt.y as f32);
        if self.doc.is_none() {
            return;
        }
        if ctrl() {
            let z = self.zoom * 1.1f32.powf(notches);
            self.set_zoom(z, (fx, fy));
        } else if let Some(g) = self.guide_at(fx, fy) {
            match g {
                Guide::Ruler => {
                    let step = if shift() { 15.0 } else { 1.0 };
                    if let Some(r) = self.ruler.as_mut() {
                        r.rotate_by(-notches * step);
                    }
                }
                Guide::Protractor => {
                    let dpi = self.dpi;
                    if let Some(p) = self.protractor.as_mut() {
                        p.resize_by(notches * dpf(12.0, dpi), dpi);
                    }
                }
            }
        } else {
            let step = dpf(48.0, self.dpi) * notches;
            if shift() {
                self.ox += step;
            } else {
                self.oy += step;
            }
            self.fit = false;
            self.clamp_view();
        }
        invalidate(hwnd);
    }

    fn toggle_guide(&mut self, hwnd: HWND, g: Guide) {
        let area = self.canvas_rect();
        let (cx, cy) = (area.x as f32 + area.w as f32 / 2.0, area.y as f32 + area.h as f32 / 2.0);
        match g {
            Guide::Ruler => {
                self.ruler = if self.ruler.is_some() { None } else { Some(Ruler::new(cx, cy, self.dpi)) };
            }
            Guide::Protractor => {
                self.protractor =
                    if self.protractor.is_some() { None } else { Some(Protractor::new(cx, cy, self.dpi)) };
            }
        }
        invalidate(hwnd);
    }

    fn refresh(&mut self, hwnd: HWND) {
        self.pal = current_palette();
        set_dark_mode(hwnd, self.pal.dark);
        self.layout();
        invalidate(hwnd);
    }

    // --- Non-client area -------------------------------------------------------------------

    fn nc_hit(&mut self, hwnd: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let def = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, wp, lp) };
        if def != HTCLIENT as LRESULT {
            return def;
        }
        let mut pt = POINT { x: x_lparam(lp), y: y_lparam(lp) };
        unsafe { ScreenToClient(hwnd, &mut pt) };
        let (x, y) = (pt.x, pt.y);
        let zoomed = unsafe { IsZoomed(hwnd) } != 0;
        let (_, fy) = frame_metrics(self.dpi);
        if !zoomed && y < fy {
            let corner = fy * 2;
            return if x < corner {
                HTTOPLEFT as LRESULT
            } else if x >= self.size.0 - corner {
                HTTOPRIGHT as LRESULT
            } else {
                HTTOP as LRESULT
            };
        }
        if let Some(it) = self.hit_item(x, y) {
            return if it.cmd == Cmd::Maximize { HTMAXBUTTON as LRESULT } else { HTCLIENT as LRESULT };
        }
        if y < self.toolbar_h {
            return HTCAPTION as LRESULT;
        }
        HTCLIENT as LRESULT
    }
}

thread_local! {
    static HWND_HINT: std::cell::Cell<HWND> = const { std::cell::Cell::new(null_mut()) };
}

impl WindowProc for Editor {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_NCCALCSIZE if wp != 0 => {
                let p = lp as *mut NCCALCSIZE_PARAMS;
                if p.is_null() {
                    return None;
                }
                let dpi = dpi_of(hwnd);
                let (fx, fy) = frame_metrics(dpi);
                unsafe {
                    let r = &mut (*p).rgrc[0];
                    r.left += fx;
                    r.right -= fx;
                    r.bottom -= fy;
                    if IsZoomed(hwnd) != 0 {
                        r.top += fy;
                    }
                }
                Some(0)
            }
            WM_NCHITTEST => Some(self.nc_hit(hwnd, wp, lp)),
            WM_NCMOUSEMOVE => {
                let h = if wp == HTMAXBUTTON as usize { Some(Cmd::Maximize) } else { None };
                if h.is_some() {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe { TrackMouseEvent(&mut tme) };
                }
                self.set_hover(hwnd, h);
                None
            }
            WM_NCMOUSELEAVE => {
                if self.hover == Some(Cmd::Maximize) {
                    self.set_hover(hwnd, None);
                }
                None
            }
            WM_NCLBUTTONDOWN if wp == HTMAXBUTTON as usize => {
                self.pressed = Some(Cmd::Maximize);
                invalidate(hwnd);
                Some(0)
            }
            WM_NCLBUTTONUP if wp == HTMAXBUTTON as usize => {
                if self.pressed.take() == Some(Cmd::Maximize) {
                    self.command(hwnd, Cmd::Maximize);
                }
                invalidate(hwnd);
                Some(0)
            }
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                HWND_HINT.with(|h| h.set(hwnd));
                self.paint(hwnd);
                Some(0)
            }
            WM_SIZE => {
                let mut rc: RECT = unsafe { zeroed() };
                unsafe { GetClientRect(hwnd, &mut rc) };
                let r = rect_from_win(&rc);
                self.size = (r.w, r.h);
                self.layout();
                if self.fit {
                    self.apply_fit();
                } else {
                    self.clamp_view();
                }
                invalidate(hwnd);
                Some(0)
            }
            WM_GETMINMAXINFO => {
                let mmi = lp as *mut MINMAXINFO;
                if !mmi.is_null() {
                    let dpi = dpi_of(hwnd);
                    unsafe {
                        (*mmi).ptMinTrackSize = POINT { x: dp(560.0, dpi), y: dp(360.0, dpi) };
                    }
                }
                Some(0)
            }
            WM_DPICHANGED => {
                self.dpi = (wp & 0xFFFF) as u32;
                let r = lp as *const RECT;
                if !r.is_null() {
                    let r = unsafe { *r };
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            r.left,
                            r.top,
                            r.right - r.left,
                            r.bottom - r.top,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                self.layout();
                invalidate(hwnd);
                Some(0)
            }
            WM_ACTIVATE => {
                if (wp & 0xFFFF) != 0 {
                    crate::set_last(hwnd);
                }
                None
            }
            WM_SETCURSOR => {
                if (lp & 0xFFFF) as u32 == HTCLIENT {
                    let c = self.cursor_for(self.mouse.0, self.mouse.1);
                    unsafe { SetCursor(c) };
                    Some(1)
                } else {
                    None
                }
            }
            WM_MOUSEMOVE => {
                self.mouse_move(hwnd, x_lparam(lp), y_lparam(lp));
                let c = self.cursor_for(x_lparam(lp), y_lparam(lp));
                unsafe { SetCursor(c) };
                Some(0)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.mouse = (-1000, -1000);
                if self.hover != Some(Cmd::Maximize) {
                    self.set_hover(hwnd, None);
                }
                invalidate(hwnd);
                Some(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                self.mouse_down(hwnd, x_lparam(lp), y_lparam(lp));
                Some(0)
            }
            WM_LBUTTONUP => {
                self.mouse_up(hwnd, x_lparam(lp), y_lparam(lp));
                Some(0)
            }
            WM_MBUTTONDOWN => {
                if self.doc.is_some() {
                    unsafe { SetCapture(hwnd) };
                    self.drag = Drag::Pan(x_lparam(lp), y_lparam(lp), self.ox, self.oy);
                }
                Some(0)
            }
            WM_MBUTTONUP => {
                unsafe { ReleaseCapture() };
                if let Drag::Pan(..) = self.drag {
                    self.drag = Drag::None;
                }
                Some(0)
            }
            WM_MOUSEWHEEL => {
                self.wheel(hwnd, wp, lp);
                Some(0)
            }
            WM_KEYDOWN => {
                if self.key(hwnd, wp as u32) {
                    Some(0)
                } else {
                    None
                }
            }
            WM_TIMER if wp == TIMER_TIP => {
                unsafe { KillTimer(hwnd, TIMER_TIP) };
                if let Some(cmd) = self.hover {
                    if self.pressed.is_none() && matches!(self.drag, Drag::None) {
                        self.tip = self.tip_rect(cmd).map(|r| (cmd, r));
                        invalidate(hwnd);
                    }
                }
                Some(0)
            }
            WM_DROPFILES => {
                if let Some(p) = actions::dropped_file(wp as HDROP) {
                    defer(move || open_path(hwnd, p));
                }
                Some(0)
            }
            WM_APP_LOAD => {
                if let Some((img, path)) = crate::take_pending(hwnd) {
                    self.load(hwnd, img, path);
                    force_foreground(hwnd);
                }
                Some(0)
            }
            WM_APP_REFRESH => {
                self.refresh(hwnd);
                Some(0)
            }
            WM_CLOSE => {
                if self.force_close {
                    return None;
                }
                let dirty = self.doc.as_ref().map(|d| d.dirty()).unwrap_or(false);
                if dirty && settings::current().ask_save {
                    defer(move || confirm_close(hwnd));
                    return Some(0);
                }
                None
            }
            WM_NCDESTROY => {
                crate::unregister(hwnd);
                None
            }
            _ => None,
        }
    }
}

// --- Deferred actions (run outside the window procedure) ---------------------------------------

fn toolbar_menu(hwnd: HWND, cmd: Cmd, anchor: Rect) {
    let Some((pal, dpi, has_doc, ruler, prot, zoom)) =
        with_editor(hwnd, |e| (e.pal, e.dpi, e.doc.is_some(), e.ruler.is_some(), e.protractor.is_some(), e.zoom))
    else {
        return;
    };
    let s = t();
    let cur = settings::current();
    let items: Vec<MenuItem> = match cmd {
        Cmd::Mode => SnipMode::ALL
            .iter()
            .enumerate()
            .map(|(i, m)| MenuItem::new(i as u32 + 1, mode_label(*m)).icon(mode_icon(*m)).checked(*m == cur.mode))
            .collect(),
        Cmd::Delay => DELAYS.iter().map(|&d| MenuItem::new(d + 1, delay_label(d)).checked(d == cur.delay)).collect(),
        Cmd::Guides => vec![
            MenuItem::new(1, s.ruler).icon(Icon::Ruler).checked(ruler),
            MenuItem::new(2, s.protractor).icon(Icon::Protractor).checked(prot),
        ],
        Cmd::Zoom => vec![
            MenuItem::new(0, &format!("{:.0} %", zoom * 100.0)).enabled(false),
            MenuItem::separator(),
            MenuItem::new(1, s.zoom_in).icon(Icon::ZoomIn).shortcut("Ctrl++"),
            MenuItem::new(2, s.zoom_out).icon(Icon::ZoomOut).shortcut("Ctrl+-"),
            MenuItem::new(3, s.zoom_fit).shortcut("Ctrl+0"),
            MenuItem::new(4, s.zoom_actual).shortcut("Ctrl+1"),
        ],
        _ => vec![
            MenuItem::new(1, s.open_file).icon(Icon::Folder).shortcut("Ctrl+O"),
            MenuItem::new(2, s.open_with).icon(Icon::OpenWith).enabled(has_doc),
            MenuItem::new(3, s.print).icon(Icon::Print).shortcut("Ctrl+P").enabled(has_doc),
            MenuItem::separator(),
            MenuItem::new(4, s.settings).icon(Icon::Settings),
        ],
    };
    let Some(id) = show_menu(hwnd, anchor, items, pal, dpi) else { return };
    match cmd {
        Cmd::Mode => {
            if let Some(m) = SnipMode::ALL.get(id as usize - 1) {
                let m = *m;
                settings::update(|s| s.mode = m);
                invalidate(hwnd);
            }
        }
        Cmd::Delay => {
            settings::update(|s| s.delay = id - 1);
            invalidate(hwnd);
        }
        Cmd::Guides => {
            let g = if id == 1 { Guide::Ruler } else { Guide::Protractor };
            with_editor(hwnd, |e| e.toggle_guide(hwnd, g));
        }
        Cmd::Zoom => {
            with_editor(hwnd, |e| {
                match id {
                    1 => e.zoom_step(1, None),
                    2 => e.zoom_step(-1, None),
                    3 => {
                        e.fit = true;
                        e.apply_fit();
                    }
                    _ => {
                        let c = e.canvas_rect();
                        e.set_zoom(1.0, (c.x as f32 + c.w as f32 / 2.0, c.y as f32 + c.h as f32 / 2.0));
                    }
                }
                invalidate(hwnd);
            });
        }
        _ => match id {
            1 => open_file(hwnd),
            2 => {
                if let Some(p) = with_editor(hwnd, |e| e.external_file()).flatten() {
                    actions::open_with(hwnd, &p);
                }
            }
            3 => print(hwnd),
            _ => (crate::callbacks().open_settings)(hwnd),
        },
    }
}

fn ink_flyout(hwnd: HWND, pen: bool, anchor: Rect) {
    let Some((pal, dpi)) = with_editor(hwnd, |e| (e.pal, e.dpi)) else { return };
    let s = settings::current();
    let fl = if pen {
        InkFlyout::new(&PEN_COLORS, s.pen_color, s.pen_size, 1, 24)
    } else {
        InkFlyout::new(&HIGHLIGHTER_COLORS, s.highlighter_color, s.highlighter_size, 4, 48)
    };
    let fl = run_popup(hwnd, anchor, fl, pal, dpi);
    settings::update(|s| {
        if pen {
            s.pen_color = fl.color;
            s.pen_size = fl.size;
        } else {
            s.highlighter_color = fl.color;
            s.highlighter_size = fl.size;
        }
    });
    invalidate(hwnd);
}

fn eraser_menu(hwnd: HWND, anchor: Rect) {
    let Some((pal, dpi)) = with_editor(hwnd, |e| (e.pal, e.dpi)) else { return };
    let items = vec![MenuItem::new(1, t().erase_all).icon(Icon::Trash)];
    if show_menu(hwnd, anchor, items, pal, dpi) == Some(1) {
        with_editor(hwnd, |e| {
            if let Some(doc) = e.doc.as_mut() {
                doc.clear_ink();
            }
            e.changed(hwnd);
        });
    }
}

/// Shows "Save as"; returns `true` if the image was saved.
fn save_as(hwnd: HWND) -> bool {
    let Some((img, name)) = with_editor(hwnd, |e| e.doc.as_ref().map(|d| (d.flatten(), e.suggested_name()))).flatten()
    else {
        return false;
    };
    let Some(path) = actions::save_dialog(hwnd, &name) else { return false };
    match encode::save(&img, &path) {
        Ok(()) => {
            with_editor(hwnd, |e| {
                if let Some(doc) = e.doc.as_mut() {
                    doc.saved_version = doc.version;
                }
                e.path = Some(path);
                e.update_title(hwnd);
            });
            true
        }
        Err(_) => {
            kirie_core::win::error_box(hwnd, "Kirie", t().save_failed);
            false
        }
    }
}

fn open_path(hwnd: HWND, path: PathBuf) {
    match encode::load(&path) {
        Ok(img) => {
            with_editor(hwnd, |e| e.load(hwnd, img, Some(path)));
        }
        Err(_) => kirie_core::win::error_box(hwnd, "Kirie", t().open_failed),
    }
}

fn open_file(hwnd: HWND) {
    if let Some(p) = actions::open_dialog(hwnd) {
        open_path(hwnd, p);
    }
}

fn print(hwnd: HWND) {
    let Some((img, name)) = with_editor(hwnd, |e| e.doc.as_ref().map(|d| (d.flatten(), e.suggested_name()))).flatten()
    else {
        return;
    };
    actions::print(hwnd, &img, &name);
}

fn share(hwnd: HWND) {
    if let Some(p) = with_editor(hwnd, |e| e.external_file()).flatten() {
        crate::share::share_file(hwnd, &p);
    }
}

fn confirm_close(hwnd: HWND) {
    let s = t();
    let text = wide(&format!("{}\n\n{}", s.unsaved_title, s.unsaved_body));
    let title = wide("Kirie");
    let r = unsafe { MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), MB_YESNOCANCEL | MB_ICONWARNING) };
    let close = match r {
        IDYES => save_as(hwnd),
        IDNO => true,
        _ => false,
    };
    if close {
        with_editor(hwnd, |e| e.force_close = true);
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}
