//! The editor window: standard title bar, Snipping-Tool-style toolbar, zoomable canvas, ink, crop and guides.

use std::cell::Cell;
use std::mem::zeroed;
use std::path::PathBuf;
use std::ptr::null_mut;

use kirie_core::i18n::t;
use kirie_core::icons::{self, Icon};
use kirie_core::raster::polygon_mask;
use kirie_core::raster::{over, Canvas, Color, Mask, Rect};
use kirie_core::scale::scale_part;
use kirie_core::settings::{self, SnipMode, DELAYS};
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::{current_palette, Palette};
use kirie_core::ui::{button_bg, popup_recently_closed, run_popup, show_menu, show_menu_right, MenuItem};
use kirie_core::win::{
    accept_messages, create_window, defer, dp, dpf, dpi_of, dwm_set, force_foreground, handler, monitor_of_point,
    rect_from_win, set_dark_mode, wheel_delta, wide, x_lparam, y_lparam, BackBuffer, WindowProc, WindowSpec,
    WM_MOUSELEAVE,
};
use kirie_core::{clipboard, encode, paths, Image};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GdiFlush, IntersectClipRect, InvalidateRect, RestoreDC, SaveDC, ScreenToClient,
    SetStretchBltMode, StretchBlt, COLORONCOLOR, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowThreadProcessId, IsWindow, KillTimer, LoadCursorW, MessageBoxW, PostMessageW, SetCursor,
    SetTimer, SetWindowPos, SetWindowTextW, ShowWindow, HCURSOR, HTCLIENT, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM,
    IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IDNO, IDYES, MB_ICONWARNING, MB_YESNO,
    MB_YESNOCANCEL, MINMAXINFO, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW, WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE,
    WM_COPYDATA, WM_DPICHANGED, WM_DROPFILES, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER, WS_OVERLAPPEDWINDOW,
};

use crate::actions;
use crate::doc::{blend_ink, constrain, paint_item, Document, Edit, InkKind, Item as Mark, Shape, ShapeKind, Stroke};
use crate::flyout::{InkFlyout, Sample, HIGHLIGHTER_COLORS, PEN_COLORS};
use crate::glyphs::{self, Glyph};
use crate::guides::{Protractor, Ruler};
use crate::ocr::{self, Outcome, WM_APP_OCR};
use crate::redact;
use crate::settings_page::{PageEvent, SettingsPage};
use crate::strings;
use crate::textmark::{contrast, Step, TextEdit};
use crate::textsel::{covered, ordered, OcrText, RectF};
use crate::video::{self, CopyAs, VideoCursor, VideoView, TIMER_EXPORT, WM_APP_EXPORT, WM_APP_VIDEO};

pub const WM_APP_LOAD: u32 = WM_APP + 20;
pub const WM_APP_REFRESH: u32 = WM_APP + 21;
/// Switches the window to the settings page.
pub const WM_APP_SETTINGS: u32 = WM_APP + 23;
/// Turns text actions on (after the image queued with it has loaded).
pub const WM_APP_TEXT_MODE: u32 = WM_APP + 24;
/// Carries the names of dropped files; not in the bindings.
const WM_COPYGLOBALDATA: u32 = 0x0049;
const TIMER_TIP: usize = 1;
const TIMER_FLASH: usize = 2;
/// Automatic copy of the edited image, a moment after the last change.
const TIMER_COPY: usize = 40;
/// Blinking caret of the text being typed.
const TIMER_CARET: usize = 41;
/// Encoding a large image takes a while, so quick successive edits are copied once.
const COPY_DELAY_MS: u32 = 400;
const CARET_BLINK_MS: u32 = 530;
/// Font sizes offered by the text tool, in dp.
const TEXT_SIZE_MIN: u32 = 8;
const TEXT_SIZE_MAX: u32 = 96;
/// `DWMWA_CAPTION_COLOR`: the standard caption takes the toolbar colour, as in the Snipping Tool.
const DWMWA_CAPTION_COLOR: u32 = 35;
const ZOOM_STEPS: [f32; 15] = [0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    New,
    /// Left half of the camera/video switch.
    CaptureSnip,
    /// Right half of the camera/video switch.
    CaptureVideo,
    Mode,
    Delay,
    Pen,
    Highlighter,
    Shapes,
    Eraser,
    Text,
    Steps,
    Mosaic,
    /// Colour and size of texts and numbered steps.
    MarkColor,
    TextBackground,
    Crop,
    TextActions,
    CopyAllText,
    Redact,
    ShapePick(ShapeKind),
    ShapeFill,
    ShapeOutline,
    Undo,
    Redo,
    Zoom,
    Save,
    Copy,
    /// Arrow next to "Copy" for recordings: the other formats.
    CopyMenu,
    Share,
    More,
    CropApply,
    CropCancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Icon,
    /// Drawing tool (pen, highlighter, eraser, shapes): a chevron appears under it when selected.
    Tool,
    /// Icon + small chevron (snip mode, delay).
    Combo,
    /// One half of the camera/video switch.
    Segment,
    /// Bordered "+ New" button.
    New,
    /// Icon + label (+ chevron for menus) on the text actions sub-toolbar.
    Labeled,
    /// Shape picker button on the shapes sub-toolbar.
    Pick,
    /// Colour drop-down on the shapes sub-toolbar.
    Dropdown,
    /// Narrow arrow half of a split button.
    Split,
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
    Shape,
    Eraser,
    Text,
    Step,
    Mosaic,
}

/// Where a colour picked from the image goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickFor {
    Pen,
    Highlighter,
    Outline,
    Fill,
    Mark,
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

/// Shape being dragged, plus the image area its preview currently occupies.
struct LiveShape {
    shape: Shape,
    shown: Rect,
}

/// Area being dragged with the pixelate tool, and what its preview occupies.
struct LiveMosaic {
    a: (f32, f32),
    b: (f32, f32),
    shown: Rect,
}

impl LiveMosaic {
    fn rect(&self, limit: Rect) -> Rect {
        Rect::from_ltrb(
            self.a.0.min(self.b.0).floor() as i32,
            self.a.1.min(self.b.1).floor() as i32,
            self.a.0.max(self.b.0).ceil() as i32,
            self.a.1.max(self.b.1).ceil() as i32,
        )
        .intersect(&limit)
    }
}

/// Preferences of the text and numbered step tools (shared by every editor window for the
/// session).
#[derive(Clone, Copy, Debug)]
struct MarkPrefs {
    color: Color,
    /// Font size, in dp at 100 % zoom.
    text_size: u32,
    background: bool,
    /// Diameter of the step circles, in dp at 100 % zoom.
    step_size: u32,
}

/// Shape tool preferences (shared by every editor window for the session).
#[derive(Clone, Copy, Debug)]
struct ShapePrefs {
    kind: ShapeKind,
    color: Color,
    fill: Option<Color>,
    size: u32,
}

thread_local! {
    static SHAPE_PREFS: Cell<ShapePrefs> = const {
        Cell::new(ShapePrefs { kind: ShapeKind::Rect, color: Color::hex(0xE81224), fill: None, size: 4 })
    };
    static MARK_PREFS: Cell<MarkPrefs> = const {
        Cell::new(MarkPrefs { color: Color::hex(0xE81224), text_size: 20, background: false, step_size: 28 })
    };
}

fn mark_prefs() -> MarkPrefs {
    MARK_PREFS.with(|p| p.get())
}

fn set_mark_prefs(p: MarkPrefs) {
    MARK_PREFS.with(|c| c.set(p));
}

fn shape_prefs() -> ShapePrefs {
    SHAPE_PREFS.with(|p| p.get())
}

fn set_shape_prefs(p: ShapePrefs) {
    SHAPE_PREFS.with(|c| c.set(p));
}

/// State of text recognition for the current image.
enum OcrState {
    Idle,
    Running,
    Ready(OcrText),
    NoLanguage,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Guide {
    Ruler,
    Protractor,
}

enum Drag {
    None,
    Ink,
    Shape,
    Mosaic,
    Select,
    Erase,
    Crop(CropDrag),
    Guide(Guide, f32, f32),
    Pan(i32, i32, f32, f32),
}

/// The visible part of the image, shrunk to the zoom. Shrinking a big image is slow, so it is
/// kept, and only what changes is made again.
struct Shrunk {
    /// Where the whole image goes, in client coordinates.
    dest: Rect,
    /// The part of it on screen.
    vis: Rect,
    /// Size of the image.
    image: (i32, i32),
    pixels: Vec<u32>,
}

impl Shrunk {
    /// Brings `old` up to date with the `image` in `src`, of which `dirty` changed.
    fn refresh(old: Option<Shrunk>, src: &[u32], image: (i32, i32), dirty: Rect, dest: Rect, vis: Rect) -> Shrunk {
        let vis_part = vis.offset(-dest.x, -dest.y);
        let (mut s, part) = match old {
            Some(s) if (s.dest, s.vis, s.image) == (dest, vis, image) => {
                // Every pixel that covers some of the change.
                let map = |v: i32, to: i32, of: i32| v as i64 * to as i64 / of.max(1) as i64;
                let part = Rect::from_ltrb(
                    map(dirty.x, dest.w, image.0) as i32,
                    map(dirty.y, dest.h, image.1) as i32,
                    map(dirty.right(), dest.w, image.0) as i32 + 1,
                    map(dirty.bottom(), dest.h, image.1) as i32 + 1,
                );
                (s, if dirty.is_empty() { Rect::default() } else { part.intersect(&vis_part) })
            }
            _ => (Shrunk { dest, vis, image, pixels: vec![0; (vis.w * vis.h) as usize] }, vis_part),
        };
        if !part.is_empty() && src.len() == (image.0 * image.1) as usize {
            let first = (part.y - vis_part.y) * vis.w + part.x - vis_part.x;
            let size = |w: i32, h: i32| (w as usize, h as usize);
            scale_part(
                src,
                size(image.0, image.1),
                size(dest.w, dest.h),
                part,
                &mut s.pixels[first as usize..],
                vis.w as usize,
            );
        }
        s
    }
}

pub struct Editor {
    dpi: u32,
    pal: Palette,
    size: (i32, i32),
    doc: Option<Document>,
    path: Option<PathBuf>,
    zoom: f32,
    ox: f32,
    oy: f32,
    fit: bool,
    comp: BackBuffer,
    /// Part of `comp` that changed since `shrunk` was brought up to date.
    comp_dirty: Rect,
    /// What the canvas shows of `comp` at less than 100 %.
    shrunk: Option<Shrunk>,
    buf: Option<BackBuffer>,
    text: TextRenderer,
    tool: Tool,
    live: Option<Live>,
    live_shape: Option<LiveShape>,
    live_mosaic: Option<LiveMosaic>,
    /// Text being typed on the canvas.
    typing: Option<TextEdit>,
    /// Where its frame and caret were painted last, in client coordinates.
    typing_shown: Rect,
    caret_on: bool,
    /// The next click on the image picks a colour.
    picking: Option<PickFor>,
    /// The automatic copy of the last change is still to be made.
    copy_pending: bool,
    drag: Drag,
    text_mode: bool,
    ocr: OcrState,
    ocr_job: u64,
    /// Base image the recognition result belongs to ([`Document::base_version`]).
    ocr_base: u64,
    /// Word selection as (anchor, focus) indices into the OCR words.
    sel: Option<(usize, usize)>,
    flash: Option<String>,
    crop: Option<Rect>,
    ruler: Option<Ruler>,
    protractor: Option<Protractor>,
    items: Vec<Item>,
    seps: Vec<Rect>,
    /// Floating sub-toolbar (shapes, or text actions) below the toolbar.
    subbar: Option<Rect>,
    /// The camera/video switch is on video: "New" starts a screen recording.
    video: bool,
    /// The settings page, while it replaces the editor (toolbar and canvas).
    page: Option<SettingsPage>,
    /// A screen recording shown in the player (instead of an image).
    vid: Option<VideoView>,
    toolbar_h: i32,
    hover: Option<Cmd>,
    pressed: Option<Cmd>,
    tip: Option<(Cmd, Rect)>,
    tracking: bool,
    mouse: (i32, i32),
    force_close: bool,
    cursors: [HCURSOR; 8],
    hand: HCURSOR,
}

// --- Public entry points -----------------------------------------------------------------------

/// Outer window size for a client area of `w`×`h` with the standard frame.
fn window_size(w: i32, h: i32, dpi: u32) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: w, bottom: h };
    unsafe { AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, 0, 0, dpi) };
    (r.right - r.left, r.bottom - r.top)
}

pub fn create(image: Option<Image>, path: Option<PathBuf>) -> HWND {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) };
    let (work, _) = monitor_of_point(pt.x, pt.y);
    let editor = Editor {
        dpi: 96,
        pal: current_palette(),
        size: (0, 0),
        doc: None,
        path: None,
        zoom: 1.0,
        ox: 0.0,
        oy: 0.0,
        fit: true,
        comp: BackBuffer::new(),
        comp_dirty: Rect::default(),
        shrunk: None,
        buf: None,
        text: TextRenderer::new(),
        tool: Tool::None,
        live: None,
        live_shape: None,
        live_mosaic: None,
        typing: None,
        typing_shown: Rect::default(),
        caret_on: false,
        picking: None,
        copy_pending: false,
        drag: Drag::None,
        text_mode: false,
        ocr: OcrState::Idle,
        ocr_job: 0,
        ocr_base: 0,
        sel: None,
        flash: None,
        crop: None,
        ruler: None,
        protractor: None,
        items: Vec::new(),
        seps: Vec::new(),
        subbar: None,
        video: false,
        page: None,
        vid: None,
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
                LoadCursorW(null_mut(), IDC_IBEAM),
            ]
        },
        hand: unsafe { LoadCursorW(null_mut(), IDC_HAND) },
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
    let (cw, ch) = match &image {
        Some(img) => {
            let m = dp(40.0, dpi);
            (img.width as i32 + 2 * m, img.height as i32 + dp(48.0, dpi) + 2 * m)
        }
        None => (dp(720.0, dpi), dp(400.0, dpi)),
    };
    let cw = clampi(cw, dp(880.0, dpi).min(work.w), (work.w as f32 * 0.85) as i32);
    let ch = clampi(ch, dp(420.0, dpi).min(work.h), (work.h as f32 * 0.85) as i32);
    let (ww, wh) = window_size(cw, ch, dpi);
    let x = work.x + (work.w - ww) / 2;
    let y = work.y + (work.h - wh) / 2;
    if let Some(e) = unsafe { handler::<Editor>(hwnd) } {
        e.dpi = dpi;
        e.apply_frame_colors(hwnd);
        if let Some(img) = image {
            e.load(hwnd, img, path);
        }
    }
    unsafe {
        DragAcceptFiles(hwnd, 1);
        // Explorer has fewer rights than a Kirie that runs as administrator.
        accept_messages(hwnd, &[WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA]);
        SetWindowPos(hwnd, null_mut(), x, y, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
        ShowWindow(hwnd, SW_SHOW);
    }
    force_foreground(hwnd);
    hwnd
}

/// Shows a screen recording in an existing editor window.
pub fn load_video(hwnd: HWND, path: PathBuf) {
    with_editor(hwnd, |e| e.load_video(hwnd, path));
}

/// The window's image or video has edits that are nowhere else. Automatic saves are written first.
pub fn has_unsaved(hwnd: HWND) -> bool {
    let lost = |e: &mut Editor| {
        e.doc.as_ref().is_some_and(|d| d.dirty()) && !e.save_edits() || e.vid.as_ref().is_some_and(|v| v.dirty())
    };
    with_editor(hwnd, lost).unwrap_or(false)
}

fn with_editor<R>(hwnd: HWND, f: impl FnOnce(&mut Editor) -> R) -> Option<R> {
    unsafe {
        if IsWindow(hwnd) == 0 {
            return None;
        }
        handler::<Editor>(hwnd).map(f)
    }
}

/// Runs `f` on the recording shown in an editor window, if there is one. For work deferred by
/// the video editor (its menus), which must run outside the window procedure.
pub(crate) fn with_video<R>(hwnd: HWND, f: impl FnOnce(&mut VideoView) -> R) -> Option<R> {
    with_editor(hwnd, |e| e.vid.as_mut().map(f)).flatten()
}

/// Shows a short message over the canvas of an editor window.
pub(crate) fn flash_message(hwnd: HWND, msg: String) {
    with_editor(hwnd, |e| e.flash(hwnd, msg));
}

/// `clamp` that never panics (an inverted range resolves to `lo`).
fn clampi(v: i32, lo: i32, hi: i32) -> i32 {
    v.min(hi).max(lo)
}

fn ctrl() -> bool {
    unsafe { GetKeyState(VK_CONTROL as i32) < 0 }
}

fn alt() -> bool {
    unsafe { GetKeyState(VK_MENU as i32) < 0 }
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

/// Shows `item` over `base` (the image without it) in the display surface, replacing the preview
/// that covered `shown`. Returns the area of the new preview and the area that changed.
fn paint_preview(comp: &mut BackBuffer, limit: Rect, base: &[u32], item: Option<&Mark>, shown: Rect) -> (Rect, Rect) {
    let now = item.map(|i| i.bounds().intersect(&limit)).unwrap_or_default();
    let dirty = shown.union(&now).intersect(&limit);
    let px = comp.pixels();
    if px.len() != base.len() || dirty.is_empty() {
        return (now, Rect::default());
    }
    let w = limit.w as usize;
    for y in dirty.y as usize..dirty.bottom() as usize {
        let (a, b) = (y * w + dirty.x as usize, y * w + dirty.right() as usize);
        px[a..b].copy_from_slice(&base[a..b]);
    }
    if let Some(it) = item {
        paint_item(px, limit.w as u32, limit, it);
    }
    display_flatten(px, limit.w as u32, dirty);
    (now, dirty)
}

fn mode_icon(m: SnipMode) -> Icon {
    match m {
        SnipMode::Rect => Icon::SnipRect,
        SnipMode::Window => Icon::SnipWindow,
        SnipMode::Element => Icon::SnipElement,
        SnipMode::Full => Icon::SnipFull,
        SnipMode::Freeform => Icon::SnipFreeform,
    }
}

fn mode_label(m: SnipMode) -> &'static str {
    let s = t();
    match m {
        SnipMode::Rect => s.mode_rect,
        SnipMode::Window => s.mode_window,
        SnipMode::Element => s.mode_element,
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

fn shape_label(k: ShapeKind) -> &'static str {
    let s = strings::s();
    match k {
        ShapeKind::Line => s.shape_line,
        ShapeKind::Arrow => s.shape_arrow,
        ShapeKind::Rect => s.shape_rect,
        ShapeKind::Ellipse => s.shape_ellipse,
    }
}

fn tip_text(cmd: Cmd) -> String {
    let s = t();
    let (label, key) = match cmd {
        Cmd::New => (s.new_snip, "Ctrl+N"),
        Cmd::CaptureSnip => (strings::s().capture_snip, ""),
        Cmd::CaptureVideo => (strings::s().capture_video, ""),
        Cmd::Mode => (s.snip_mode, ""),
        Cmd::Delay => (s.delay, ""),
        Cmd::Pen => (s.pen, "P"),
        Cmd::Highlighter => (s.highlighter, "H"),
        Cmd::Shapes => (strings::s().shapes, "S"),
        Cmd::Eraser => (s.eraser, "E"),
        Cmd::Text => (strings::s().text_tool, "T"),
        Cmd::Steps => (strings::s().step_tool, "N"),
        Cmd::Mosaic => (strings::s().mosaic_tool, "B"),
        Cmd::MarkColor => (strings::s().color, ""),
        Cmd::TextBackground => (strings::s().text_background, ""),
        Cmd::Crop => (s.crop, ""),
        Cmd::TextActions => (strings::s().text_actions, ""),
        Cmd::CopyAllText => (strings::s().copy_all_text, ""),
        Cmd::Redact => (strings::s().redact, ""),
        Cmd::ShapePick(k) => (shape_label(k), strings::s().shape_hint),
        Cmd::ShapeFill => (strings::s().fill, ""),
        Cmd::ShapeOutline => (strings::s().outline, ""),
        Cmd::Undo => (s.undo, "Ctrl+Z"),
        Cmd::Redo => (s.redo, "Ctrl+Y"),
        Cmd::Zoom => (s.zoom, ""),
        Cmd::Save => (s.save_as, "Ctrl+S"),
        Cmd::Copy => (s.copy, "Ctrl+C"),
        Cmd::CopyMenu => (video::vs().more_formats, ""),
        Cmd::Share => (s.share, ""),
        Cmd::More => (s.more, ""),
        Cmd::CropApply => (s.apply, "Enter"),
        Cmd::CropCancel => (s.cancel, "Esc"),
    };
    if key.is_empty() {
        label.to_string()
    } else {
        format!("{label} ({key})")
    }
}

/// Pen or highlighter glyph with its body tinted in the current ink colour.
fn tinted_tool(c: &mut Canvas, r: Rect, size: f32, pen: bool, tint: Color, fg: Color) {
    let ox = (r.x as f32 + (r.w as f32 - size) / 2.0).round();
    let oy = (r.y as f32 + (r.h as f32 - size) / 2.0).round();
    let s = size / 16.0;
    let body: &[(f32, f32)] = if pen {
        &[(2.5, 13.5), (3.3, 10.2), (7.0, 6.5), (9.5, 9.0), (5.8, 12.7)]
    } else {
        &[(4.0, 10.0), (10.5, 3.5), (13.0, 6.0), (6.5, 12.5)]
    };
    let pts: Vec<(f32, f32)> = body.iter().map(|&(x, y)| (ox + x * s, oy + y * s)).collect();
    let bounds = Rect::new(ox as i32 - 1, oy as i32 - 1, size.ceil() as i32 + 3, size.ceil() as i32 + 3);
    c.blend_mask(&polygon_mask(&pts, bounds), Color(tint.0 | 0xFF00_0000));
    icons::draw(c, if pen { Icon::Pen } else { Icon::Highlighter }, ox, oy, size, fg);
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

    /// Repaints the part of the canvas where `r` (image coordinates) is.
    fn invalidate_image(&self, hwnd: HWND, r: Rect) {
        if !r.is_empty() {
            // Shrunk pixels reach a little further.
            invalidate_rect(hwnd, self.img_to_client(r).inflate(3));
        }
    }

    fn image_dest(&self) -> Rect {
        match &self.doc {
            Some(d) => self.img_to_client(d.rect()),
            None => Rect::default(),
        }
    }

    // --- Document ------------------------------------------------------------------------------

    fn load(&mut self, hwnd: HWND, img: Image, path: Option<PathBuf>) {
        // Edits of the snip being replaced go back to its file first. A copy still pending is
        // dropped: the clipboard may already hold the new snip.
        self.finish_typing(hwnd);
        self.cancel_copy(hwnd);
        self.save_edits();
        self.page = None;
        self.vid = None;
        self.picking = None;
        self.live_mosaic = None;
        self.doc = Some(Document::new(img));
        self.path = path;
        self.crop = None;
        self.live = None;
        self.live_shape = None;
        self.drag = Drag::None;
        self.fit = true;
        self.ocr = OcrState::Idle;
        self.sel = None;
        self.sync_comp();
        self.update_title(hwnd);
        self.layout();
        self.apply_fit();
        if self.text_mode {
            self.ensure_ocr(hwnd);
        }
        invalidate(hwnd);
    }

    /// Shows a screen recording in the player.
    fn load_video(&mut self, hwnd: HWND, path: PathBuf) {
        self.finish_typing(hwnd);
        self.cancel_copy(hwnd);
        self.save_edits();
        self.picking = None;
        self.live_mosaic = None;
        self.page = None;
        self.doc = None;
        self.crop = None;
        self.live = None;
        self.live_shape = None;
        self.drag = Drag::None;
        self.text_mode = false;
        self.ocr = OcrState::Idle;
        self.sel = None;
        self.tool = Tool::None;
        self.ruler = None;
        self.protractor = None;
        self.video = true;
        self.path = Some(path.clone());
        self.update_title(hwnd);
        self.layout();
        let area = self.canvas_rect();
        self.vid = Some(VideoView::open(hwnd, path, area, self.dpi));
        // Again, now with the recording's buttons (save, copy + formats, share).
        self.layout();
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

    /// Brings the display surface up to date with the committed document (only the area that
    /// changed).
    fn sync_comp(&mut self) {
        let Some(doc) = self.doc.as_mut() else { return };
        let (w, h) = (doc.width() as i32, doc.height() as i32);
        let resized = self.comp.size() != (w, h);
        self.comp.ensure(w, h);
        let changed = doc.take_dirty();
        let area = if resized { doc.rect() } else { changed };
        let px = self.comp.pixels();
        if px.len() != doc.committed.len() || area.is_empty() {
            return;
        }
        for y in area.y as usize..area.bottom() as usize {
            let row = y * w as usize;
            let (a, b) = (row + area.x as usize, row + area.right() as usize);
            px[a..b].copy_from_slice(&doc.committed[a..b]);
        }
        display_flatten(px, w as u32, area);
        self.comp_dirty = self.comp_dirty.union(&area);
    }

    /// After any document change: refresh, and auto-copy (a moment later) when enabled.
    fn changed(&mut self, hwnd: HWND) {
        self.sync_comp();
        if self.text_mode {
            self.ensure_ocr(hwnd);
        }
        invalidate(hwnd);
        if settings::current().auto_copy {
            self.copy_pending = true;
            unsafe {
                SetTimer(hwnd, TIMER_COPY, COPY_DELAY_MS, None);
            }
        }
    }

    /// Forgets the pending automatic copy (something newer goes to the clipboard).
    fn cancel_copy(&mut self, hwnd: HWND) {
        if std::mem::take(&mut self.copy_pending) {
            unsafe {
                KillTimer(hwnd, TIMER_COPY);
            }
        }
    }

    /// Makes the pending automatic copy now, so the clipboard is right when the user leaves.
    fn flush_copy(&mut self, hwnd: HWND) {
        if self.copy_pending {
            self.cancel_copy(hwnd);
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
        let b = dp(36.0, d);
        let gap = dp(4.0, d);
        let top = (row - b) / 2;
        self.items.clear();
        self.seps.clear();
        self.subbar = None;
        self.toolbar_h = row;
        // Left: "+ New", the camera/video switch, then snip mode and delay (snips only).
        let bh = dp(32.0, d);
        let by = (row - bh) / 2;
        let mut lx = dp(16.0, d);
        let (tw, _) = self.text.measure(t().new_snip, dp(14.0, d), NORMAL);
        let nw = (dp(12.0, d) + dp(16.0, d) + dp(8.0, d) + tw + dp(12.0, d)).max(dp(89.0, d));
        self.items.push(Item { cmd: Cmd::New, rect: Rect::new(lx, by, nw, bh), kind: Kind::New });
        lx += nw + dp(16.0, d);
        let half = dp(38.0, d);
        for cmd in [Cmd::CaptureSnip, Cmd::CaptureVideo] {
            self.items.push(Item { cmd, rect: Rect::new(lx, by, half, bh), kind: Kind::Segment });
            lx += half;
        }
        lx += dp(8.0, d);
        if !self.video {
            let (cw, ch) = (dp(52.0, d), dp(40.0, d));
            for cmd in [Cmd::Mode, Cmd::Delay] {
                self.items.push(Item { cmd, rect: Rect::new(lx, (row - ch) / 2, cw, ch), kind: Kind::Combo });
                lx += cw + gap;
            }
        }
        let left_end = lx;
        // Right: save, copy, share | "...".
        let more = dp(48.0, d);
        self.items.push(Item { cmd: Cmd::More, rect: Rect::new(w - more, 0, more, row), kind: Kind::Icon });
        let has_doc = self.doc.is_some();
        let has_vid = self.vid.is_some();
        let mut right_start = w - more;
        if (has_doc || has_vid) && self.crop.is_none() {
            let sep = dp(13.0, d);
            self.seps.push(Rect::new(w - more - sep / 2 - 1, dp(14.0, d), 1, row - dp(28.0, d)));
            // Recordings get an arrow next to "Copy" with the other formats.
            let split = if has_vid { dp(20.0, d) } else { 0 };
            let mut rx = w - more - sep - 3 * b - 2 * gap - split;
            right_start = rx;
            for cmd in [Cmd::Save, Cmd::Copy, Cmd::Share] {
                self.items.push(Item { cmd, rect: Rect::new(rx, top, b, b), kind: Kind::Icon });
                rx += b + gap;
                if cmd == Cmd::Copy && has_vid {
                    rx -= gap;
                    self.items.push(Item { cmd: Cmd::CopyMenu, rect: Rect::new(rx, top, split, b), kind: Kind::Split });
                    rx += split + gap;
                }
            }
        }
        if !has_doc {
            let area = self.canvas_rect();
            let dpi = self.dpi;
            if let Some(v) = self.vid.as_mut() {
                v.layout(area, dpi);
            }
            return;
        }
        // Centre: pen, highlighter, eraser, shapes, text, steps, pixelate | crop, text actions | undo, redo.
        // `None` entries are separators.
        let center: Vec<Option<(Cmd, Kind)>> = if self.crop.is_some() {
            vec![Some((Cmd::CropApply, Kind::Icon)), Some((Cmd::CropCancel, Kind::Icon))]
        } else {
            vec![
                Some((Cmd::Pen, Kind::Tool)),
                Some((Cmd::Highlighter, Kind::Tool)),
                Some((Cmd::Eraser, Kind::Tool)),
                Some((Cmd::Shapes, Kind::Tool)),
                Some((Cmd::Text, Kind::Tool)),
                Some((Cmd::Steps, Kind::Tool)),
                Some((Cmd::Mosaic, Kind::Tool)),
                None,
                Some((Cmd::Crop, Kind::Icon)),
                Some((Cmd::TextActions, Kind::Icon)),
                None,
                Some((Cmd::Undo, Kind::Icon)),
                Some((Cmd::Redo, Kind::Icon)),
            ]
        };
        let sep = dp(17.0, d);
        let total: i32 = center.iter().map(|c| if c.is_some() { b + gap } else { sep - gap }).sum::<i32>() - gap;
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
                Some((cmd, kind)) => {
                    self.items.push(Item { cmd, rect: Rect::new(cx, cy, b, b), kind });
                    cx += b + gap;
                }
                None => {
                    cx -= gap;
                    self.seps.push(Rect::new(cx + sep / 2, cy + dp(8.0, d), 1, b - dp(16.0, d)));
                    cx += sep;
                }
            }
        }
        self.layout_subbar();
    }

    /// Floating sub-toolbar under the toolbar: the shape picker | fill | outline while the shape
    /// tool is active, colour and background for the text tool, or "copy all text" + "redact" while
    /// text actions are on.
    fn layout_subbar(&mut self) {
        self.subbar = None;
        if self.doc.is_none() || self.crop.is_some() {
            return;
        }
        if self.tool == Tool::Shape {
            self.layout_shapes_bar();
        } else if matches!(self.tool, Tool::Text | Tool::Step) {
            self.layout_marks_bar();
        } else if self.text_mode {
            self.layout_text_bar();
        }
    }

    /// Colour (and size) of texts and numbered steps, plus the background switch of texts.
    fn layout_marks_bar(&mut self) {
        let text = self.tool == Tool::Text;
        let Some(anchor) = self.item(if text { Cmd::Text } else { Cmd::Steps }) else { return };
        let d = self.dpi;
        let (pb, gap, pad) = (dp(32.0, d), dp(4.0, d), dp(6.0, d));
        let es = strings::s();
        let fs = dp(14.0, d);
        let color_w = dp(32.0, d) + self.text.measure(es.color, fs, NORMAL).0 + dp(26.0, d);
        let back_w = dp(32.0, d) + self.text.measure(es.text_background, fs, NORMAL).0 + dp(12.0, d);
        let total = pad + color_w + if text { gap + back_w } else { 0 } + pad;
        let x = clampi(anchor.rect.x + anchor.rect.w / 2 - total / 2, dp(8.0, d), self.size.0 - total - dp(8.0, d));
        let y = self.toolbar_h + dp(6.0, d);
        self.subbar = Some(Rect::new(x, y, total, pb + 2 * pad));
        let bx = x + pad;
        self.items.push(Item { cmd: Cmd::MarkColor, rect: Rect::new(bx, y + pad, color_w, pb), kind: Kind::Dropdown });
        if text {
            let rect = Rect::new(bx + color_w + gap, y + pad, back_w, pb);
            self.items.push(Item { cmd: Cmd::TextBackground, rect, kind: Kind::Labeled });
        }
    }

    fn layout_text_bar(&mut self) {
        let Some(anchor) = self.item(Cmd::TextActions) else { return };
        let d = self.dpi;
        let (pb, gap, pad) = (dp(32.0, d), dp(4.0, d), dp(6.0, d));
        let es = strings::s();
        let fs = dp(14.0, d);
        let copy_w =
            dp(8.0, d) + dp(16.0, d) + dp(8.0, d) + self.text.measure(es.copy_all_text, fs, NORMAL).0 + dp(12.0, d);
        let red_w = dp(8.0, d)
            + dp(16.0, d)
            + dp(8.0, d)
            + self.text.measure(es.redact, fs, NORMAL).0
            + dp(8.0, d)
            + dp(10.0, d)
            + dp(10.0, d);
        let total = pad + copy_w + gap + red_w + pad;
        let h = pb + 2 * pad;
        let x = clampi(anchor.rect.x + anchor.rect.w / 2 - total / 2, dp(8.0, d), self.size.0 - total - dp(8.0, d));
        let y = self.toolbar_h + dp(6.0, d);
        self.subbar = Some(Rect::new(x, y, total, h));
        let bx = x + pad;
        self.items.push(Item { cmd: Cmd::CopyAllText, rect: Rect::new(bx, y + pad, copy_w, pb), kind: Kind::Labeled });
        let bx = bx + copy_w + gap;
        self.items.push(Item { cmd: Cmd::Redact, rect: Rect::new(bx, y + pad, red_w, pb), kind: Kind::Labeled });
    }

    fn layout_shapes_bar(&mut self) {
        let Some(anchor) = self.item(Cmd::Shapes) else { return };
        let d = self.dpi;
        let (pb, gap, pad, sep) = (dp(32.0, d), dp(4.0, d), dp(6.0, d), dp(13.0, d));
        let es = strings::s();
        let fs = dp(14.0, d);
        let dd = |tw: i32| dp(8.0, d) + dp(16.0, d) + dp(8.0, d) + tw + dp(8.0, d) + dp(10.0, d) + dp(8.0, d);
        let fill_w = dd(self.text.measure(es.fill, fs, NORMAL).0);
        let out_w = dd(self.text.measure(es.outline, fs, NORMAL).0);
        let n = ShapeKind::ALL.len() as i32;
        let total = pad + n * (pb + gap) - gap + sep + fill_w + gap + out_w + pad;
        let h = pb + 2 * pad;
        let x = clampi(anchor.rect.x - pad, dp(8.0, d), self.size.0 - total - dp(8.0, d));
        let y = self.toolbar_h + dp(6.0, d);
        self.subbar = Some(Rect::new(x, y, total, h));
        let mut bx = x + pad;
        for k in ShapeKind::ALL {
            self.items.push(Item { cmd: Cmd::ShapePick(k), rect: Rect::new(bx, y + pad, pb, pb), kind: Kind::Pick });
            bx += pb + gap;
        }
        bx -= gap;
        self.seps.push(Rect::new(bx + sep / 2, y + pad + dp(6.0, d), 1, pb - dp(12.0, d)));
        bx += sep;
        self.items.push(Item { cmd: Cmd::ShapeFill, rect: Rect::new(bx, y + pad, fill_w, pb), kind: Kind::Dropdown });
        bx += fill_w + gap;
        self.items.push(Item { cmd: Cmd::ShapeOutline, rect: Rect::new(bx, y + pad, out_w, pb), kind: Kind::Dropdown });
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
            Cmd::CopyAllText => self.ocr_text().map(|t| !t.is_empty()).unwrap_or(false),
            Cmd::Redact => {
                self.ocr_text().map(|t| !t.is_empty()).unwrap_or(false)
                    || self.doc.as_ref().map(|d| !d.redactions().is_empty()).unwrap_or(false)
            }
            _ => true,
        }
    }

    fn selected(&self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Pen => self.tool == Tool::Pen,
            Cmd::Highlighter => self.tool == Tool::Highlighter,
            Cmd::Shapes => self.tool == Tool::Shape,
            Cmd::Eraser => self.tool == Tool::Eraser,
            Cmd::Text => self.tool == Tool::Text,
            Cmd::Steps => self.tool == Tool::Step,
            Cmd::Mosaic => self.tool == Tool::Mosaic,
            Cmd::TextBackground => mark_prefs().background,
            Cmd::TextActions => self.text_mode,
            Cmd::ShapePick(k) => shape_prefs().kind == k,
            Cmd::CaptureSnip => !self.video,
            Cmd::CaptureVideo => self.video,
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
                let full = Rect::new(0, 0, w, h);
                // The buffer keeps the rest of the window from the last time.
                let part = if buf.ensure(w, h) { full } else { rect_from_win(&ps.rcPaint).intersect(&full) };
                if self.page.is_some() {
                    let mut c = buf.canvas();
                    c.set_limit(part);
                    c.set_rect(full, self.pal.window.premul());
                    if let Some(page) = self.page.as_mut() {
                        page.paint(&mut c, &mut self.text, full, &self.pal, self.dpi);
                    }
                } else {
                    self.paint_editor(&mut buf, part);
                }
                buf.present(hdc, part);
                self.buf = Some(buf);
            }
            EndPaint(hwnd, &ps);
        }
    }

    /// Paints the part `part` of the toolbar and the canvas.
    fn paint_editor(&mut self, buf: &mut BackBuffer, part: Rect) {
        let area = self.canvas_rect();
        {
            let mut c = buf.canvas();
            c.set_limit(part);
            c.set_rect(Rect::new(0, 0, self.size.0, self.toolbar_h), self.pal.window.premul());
            // The empty window is one plain surface, like the Snipping Tool's.
            let bg = if self.doc.is_some() || self.vid.is_some() { self.pal.canvas } else { self.pal.window };
            c.set_rect(area, bg.premul());
        }
        self.draw_image(buf, area, part);
        let mut c = buf.canvas();
        c.set_limit(part);
        c.set_clip(area);
        if self.doc.is_some() {
            self.draw_overlays(&mut c);
        } else if let Some(v) = self.vid.as_mut() {
            v.paint(&mut c, &mut self.text, &self.pal, self.dpi);
            self.draw_banner(&mut c);
        } else {
            self.draw_empty(&mut c, area);
        }
        c.reset_clip();
        self.draw_toolbar(&mut c);
        self.draw_tip(&mut c);
    }

    fn draw_image(&mut self, buf: &mut BackBuffer, area: Rect, part: Rect) {
        let Some(doc) = &self.doc else { return };
        let (iw, ih) = (doc.width() as i32, doc.height() as i32);
        let dest = self.image_dest();
        let vis = dest.intersect(&area);
        if vis.is_empty() {
            return;
        }
        let z = self.zoom;
        if z >= 1.0 {
            self.shrunk = None;
            self.stretch_image(buf, vis.intersect(&part), (iw, ih));
        } else {
            let dirty = std::mem::take(&mut self.comp_dirty);
            let s = Shrunk::refresh(self.shrunk.take(), self.comp.pixels(), (iw, ih), dirty, dest, vis);
            let mut c = buf.canvas();
            c.set_limit(part);
            c.copy_from(&s.pixels, vis.w, vis.h, vis.x, vis.y);
            self.shrunk = Some(s);
        }
        let mut c = buf.canvas();
        c.set_limit(part);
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

    /// Draws the part of the image inside `vis` (client coordinates) at 100 % or more.
    fn stretch_image(&mut self, buf: &mut BackBuffer, vis: Rect, (iw, ih): (i32, i32)) {
        if vis.is_empty() {
            return;
        }
        let (ox, oy) = self.origin();
        let z = self.zoom;
        let hdc = buf.dc();
        unsafe {
            let saved = SaveDC(hdc);
            IntersectClipRect(hdc, vis.x, vis.y, vis.right(), vis.bottom());
            let sx0 = (((vis.x as f32 - ox) / z).floor() as i32).clamp(0, iw);
            let sy0 = (((vis.y as f32 - oy) / z).floor() as i32).clamp(0, ih);
            let sx1 = (((vis.right() as f32 - ox) / z).ceil() as i32).clamp(0, iw);
            let sy1 = (((vis.bottom() as f32 - oy) / z).ceil() as i32).clamp(0, ih);
            let dx0 = (ox + sx0 as f32 * z).round() as i32;
            let dy0 = (oy + sy0 as f32 * z).round() as i32;
            let dx1 = (ox + sx1 as f32 * z).round() as i32;
            let dy1 = (oy + sy1 as f32 * z).round() as i32;
            let (dw, dh, sw, sh) = (dx1 - dx0, dy1 - dy0, sx1 - sx0, sy1 - sy0);
            SetStretchBltMode(hdc, COLORONCOLOR);
            StretchBlt(hdc, dx0, dy0, dw, dh, self.comp.dc(), sx0, sy0, sw, sh, SRCCOPY);
            RestoreDC(hdc, saved);
            GdiFlush();
        }
        buf.canvas().make_opaque(vis);
    }

    /// "Press ⊞ + Shift + S to start a snip", centred, with the keys in bold.
    fn draw_empty(&mut self, c: &mut Canvas, area: Rect) {
        let d = self.dpi;
        let es = strings::s();
        let pal = self.pal;
        let st = settings::current();
        let (keys, tail, chosen, default) = if self.video {
            (es.empty_record_keys, es.empty_record_tail, st.record_keys, settings::DEFAULT_RECORD_KEYS)
        } else {
            (es.empty_snip_keys, es.empty_snip_tail, st.snip_keys, settings::DEFAULT_SNIP_KEYS)
        };
        // A custom shortcut is spelled out ("Ctrl + Alt + Y"); the default keeps the Windows logo.
        let custom = (chosen != default).then(|| chosen.display());
        let keys: &str = custom.as_deref().unwrap_or(keys);
        let logo = custom.is_none();
        let fs = dp(14.0, d);
        let space = self.text.measure(" ", fs, NORMAL).0.max(dp(4.0, d));
        let key = dp(14.0, d);
        let w_press = self.text.measure(es.empty_press, fs, NORMAL).0;
        let w_keys = self.text.measure(keys, fs, SEMIBOLD).0;
        let w_tail = self.text.measure(tail, fs, NORMAL).0;
        let logo_w = if logo { key + space } else { 0 };
        let total = w_press + space + logo_w + w_keys + space + w_tail;
        let h = dp(24.0, d);
        let mut x = area.x + (area.w - total) / 2;
        let y = area.y + (area.h - h) / 2;
        self.text.draw(c, es.empty_press, Rect::new(x, y, w_press + 2, h), fs, NORMAL, pal.text, Align::Left);
        x += w_press + space;
        if logo {
            glyphs::draw_centered(c, Glyph::WinKey, Rect::new(x, y, key, h), dpf(13.0, d), pal.text);
            x += key + space;
        }
        self.text.draw(c, keys, Rect::new(x, y, w_keys + 2, h), fs, SEMIBOLD, pal.text, Align::Left);
        x += w_keys + space;
        self.text.draw(c, tail, Rect::new(x, y, w_tail + 2, h), fs, NORMAL, pal.text, Align::Left);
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
        if self.text_mode && self.crop.is_none() {
            self.draw_words(c);
        }
        if let Some(r) = self.ruler {
            r.draw(c, &mut self.text, &pal, d);
        }
        if let Some(p) = self.protractor {
            p.draw(c, &mut self.text, &pal, d);
        }
        if self.crop.is_none() {
            self.draw_typing(c);
        }
        self.draw_banner(c);
        if self.picking.is_some() {
            self.draw_pick(c);
            return;
        }
        if self.tool == Tool::Eraser && self.canvas_rect().contains(self.mouse.0, self.mouse.1) && self.crop.is_none() {
            let (mx, my) = (self.mouse.0 as f32, self.mouse.1 as f32);
            let r = dpf(8.0, d);
            c.stroke_circle(mx, my, r + 1.0, 1.0, Color::argb(0xA0, 0, 0, 0));
            c.stroke_circle(mx, my, r, 1.0, Color::WHITE);
        }
    }

    /// Frame and caret of the text being typed (the text itself is in the display surface).
    fn draw_typing(&mut self, c: &mut Canvas) {
        let Some(te) = &self.typing else { return };
        let frame = te.frame(&mut self.text);
        let (cx, cy, ch) = te.caret_box(&mut self.text);
        // Over its own background the caret takes the text colour, which contrasts with it.
        let ink = te.color;
        let halo = contrast(ink);
        let f = self.img_to_client(frame);
        let (x, y, w, h) = (f.x as f32, f.y as f32, f.w as f32, f.h as f32);
        let rad = dpf(3.0, self.dpi);
        c.stroke_round_rect(x - 1.0, y - 1.0, w + 2.0, h + 2.0, rad, 1.0, Color::argb(0x90, 0xFF, 0xFF, 0xFF));
        c.stroke_round_rect(x, y, w, h, rad, 1.0, self.pal.accent);
        if self.caret_on {
            let r = self.img_to_client(Rect::new(cx, cy, 0, ch));
            let t = dp(2.0, self.dpi).max(1);
            c.fill_rect(Rect::new(r.x - 1, r.y, t + 2, r.h), halo.with_alpha(0xB0));
            c.fill_rect(Rect::new(r.x, r.y, t, r.h), ink);
        }
    }

    /// Image colour under a client point, as displayed.
    fn color_at(&self, x: i32, y: i32) -> Option<Color> {
        let doc = self.doc.as_ref()?;
        let (ix, iy) = self.to_img(x as f32, y as f32);
        let (ix, iy) = (ix.floor() as i32, iy.floor() as i32);
        if !doc.rect().contains(ix, iy) {
            return None;
        }
        let p = doc.committed[iy as usize * doc.width() as usize + ix as usize];
        Some(Color(over(0xFFFF_FFFF, p) | 0xFF00_0000))
    }

    /// Area of the colour sample next to the pointer.
    fn pick_box(&self, x: i32, y: i32) -> Rect {
        let d = self.dpi;
        Rect::new(x + dp(14.0, d), y + dp(14.0, d), dp(104.0, d), dp(32.0, d))
    }

    /// Sample of the colour under the pointer while picking one.
    fn draw_pick(&mut self, c: &mut Canvas) {
        let (mx, my) = self.mouse;
        let Some(col) = self.color_at(mx, my) else { return };
        let d = self.dpi;
        let pal = self.pal;
        let r = self.pick_box(mx, my);
        let (x, y, w, h, rad) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32, dpf(6.0, d));
        c.fill_round_rect(x, y, w, h, rad, pal.flyout);
        c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.flyout_border);
        let (cx, cy, cr) = (x + dpf(17.0, d), y + h / 2.0, dpf(9.0, d));
        c.fill_circle(cx, cy, cr, col);
        c.stroke_circle(cx, cy, cr, 1.0, pal.control_border);
        let hex = format!("#{:06X}", col.0 & 0x00FF_FFFF);
        let tr = Rect::from_ltrb(r.x + dp(34.0, d), r.y, r.right(), r.bottom());
        self.text.draw(c, &hex, tr, dp(12.0, d), NORMAL, pal.text, Align::Left);
    }

    /// Recognized words: the image is dimmed slightly and every word gets a soft highlight;
    /// selected words use the accent colour.
    fn draw_words(&self, c: &mut Canvas) {
        let Some(t) = self.ocr_text() else { return };
        if t.is_empty() {
            return;
        }
        c.fill_rect(self.image_dest(), Color::argb(0x38, 0, 0, 0));
        let sel = self.sel.map(|(a, b)| ordered(a, b));
        let (ox, oy) = self.origin();
        let z = self.zoom;
        let pad = dpf(2.0, self.dpi);
        let rad = dpf(2.0, self.dpi);
        let accent = self.pal.accent;
        let hidden = self.doc.as_ref().map(|d| d.hidden_areas()).unwrap_or_default();
        for (i, w) in t.words.iter().enumerate() {
            let r = w.rect;
            if covered(&r, &hidden) {
                continue;
            }
            let (x, y) = (ox + r.x * z - pad, oy + r.y * z - pad);
            let (ww, hh) = (r.w * z + 2.0 * pad, r.h * z + 2.0 * pad);
            if sel.as_ref().map(|s| s.contains(&i)).unwrap_or(false) {
                c.fill_round_rect(x, y, ww, hh, rad, accent.with_alpha(0x80));
            } else {
                c.fill_round_rect(x, y, ww, hh, rad, Color::argb(0x40, 0xFF, 0xFF, 0xFF));
                c.stroke_round_rect(x, y, ww, hh, rad, 1.0, Color::argb(0x90, 0xFF, 0xFF, 0xFF));
            }
        }
    }

    /// Status message shown over the top of the canvas (recognition state or a short notice).
    fn banner_text(&self) -> Option<&'static str> {
        if !self.text_mode || self.crop.is_some() {
            return None;
        }
        let s = strings::s();
        match &self.ocr {
            OcrState::Idle | OcrState::Running => Some(s.ocr_running),
            OcrState::Ready(t) if t.is_empty() => Some(s.ocr_no_text),
            OcrState::Ready(_) => None,
            OcrState::NoLanguage => Some(s.ocr_no_language),
            OcrState::Failed => Some(s.ocr_failed),
        }
    }

    fn draw_banner(&mut self, c: &mut Canvas) {
        let msg = match (&self.flash, self.banner_text()) {
            _ if self.picking.is_some() => strings::s().pick_hint.to_string(),
            (Some(f), _) => f.clone(),
            (None, Some(b)) => b.to_string(),
            (None, None) => return,
        };
        let d = self.dpi;
        let pal = self.pal;
        let area = self.canvas_rect();
        let fs = dp(13.0, d);
        let hpad = dp(16.0, d);
        let maxw = (area.w - dp(48.0, d)).clamp(dp(120.0, d), dp(560.0, d));
        let (tw, _) = self.text.measure(&msg, fs, NORMAL);
        let single = tw + 2 * hpad <= maxw;
        let (w, h) = if single {
            (tw + 2 * hpad, dp(36.0, d))
        } else {
            let (_, th) = self.text.measure_wrapped(&msg, fs, NORMAL, maxw - 2 * hpad);
            (maxw, th + dp(20.0, d))
        };
        let top = self.subbar.map(|r| r.bottom()).unwrap_or(area.y) + dp(12.0, d);
        let r = Rect::new(area.x + (area.w - w) / 2, top, w, h);
        let rad = dpf(6.0, d);
        let (x, y, fw, fh) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
        c.shadow(x, y + 2.0, fw, fh, rad, dpf(8.0, d), 48);
        c.fill_round_rect(x, y, fw, fh, rad, pal.flyout);
        c.stroke_round_rect(x, y, fw, fh, rad, 1.0, pal.flyout_border);
        if single {
            self.text.draw(c, &msg, r, fs, NORMAL, pal.text, Align::Center);
        } else {
            let inner = Rect::new(r.x + hpad, r.y + dp(10.0, d), r.w - 2 * hpad, r.h - dp(20.0, d));
            self.text.draw_wrapped(c, &msg, inner, fs, NORMAL, pal.text);
        }
    }

    fn draw_toolbar(&mut self, c: &mut Canvas) {
        let d = self.dpi;
        let pal = self.pal;
        let settings = settings::current();
        let rad = dpf(4.0, d);
        if let Some(sb) = self.subbar {
            let (x, y, w, h, rad) = (sb.x as f32, sb.y as f32, sb.w as f32, sb.h as f32, dpf(8.0, d));
            c.shadow(x, y + 2.0, w, h, rad, dpf(8.0, d), 48);
            c.fill_round_rect(x, y, w, h, rad, pal.flyout);
            c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.flyout_border);
        }
        for s in &self.seps {
            c.fill_rect(*s, pal.divider);
        }
        if self.doc.is_some() || self.vid.is_some() {
            if self.toolbar_h > dp(48.0, d) {
                c.fill_rect(Rect::new(0, dp(48.0, d), self.size.0, 1), pal.divider);
            }
            c.fill_rect(Rect::new(0, self.toolbar_h - 1, self.size.0, 1), pal.divider);
        }
        // The camera/video switch is one bordered group.
        if let (Some(a), Some(b)) = (self.item(Cmd::CaptureSnip), self.item(Cmd::CaptureVideo)) {
            let g = a.rect.union(&b.rect);
            c.stroke_round_rect(g.x as f32, g.y as f32, g.w as f32, g.h as f32, rad, 1.0, pal.control_border);
        }
        let items = self.items.clone();
        for it in items {
            let enabled = self.enabled(it.cmd);
            let hover = enabled && self.hover == Some(it.cmd);
            let pressed = hover && self.pressed == Some(it.cmd);
            let r = it.rect;
            let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
            let fg = if enabled { pal.text } else { pal.text_disabled };
            match it.kind {
                Kind::New => {
                    let fill = if pressed {
                        pal.control.mix(pal.window, 0.5)
                    } else if hover {
                        pal.control.mix(pal.hover, 0.5)
                    } else {
                        pal.control
                    };
                    c.fill_round_rect(x, y, w, h, rad, fill);
                    c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.control_border);
                    let ir = Rect::new(r.x + dp(12.0, d), r.y, dp(16.0, d), r.h);
                    icons::draw_centered(c, Icon::Plus, ir, dpf(14.0, d), pal.accent);
                    let tr = Rect::new(ir.right() + dp(8.0, d), r.y, r.right() - ir.right() - dp(8.0, d), r.h);
                    let label_col = if pressed { pal.text_secondary } else { pal.text };
                    self.text.draw(c, t().new_snip, tr, dp(14.0, d), NORMAL, label_col, Align::Left);
                }
                Kind::Segment => {
                    let sel = self.selected(it.cmd);
                    if sel {
                        c.fill_round_rect(x, y, w, h, rad, pal.control);
                        c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.control_border);
                    } else if hover {
                        c.fill_round_rect(
                            x + 1.0,
                            y + 1.0,
                            w - 2.0,
                            h - 2.0,
                            rad,
                            if pressed { pal.pressed } else { pal.hover },
                        );
                    }
                    let g = if it.cmd == Cmd::CaptureSnip { Glyph::Camera } else { Glyph::Video };
                    glyphs::draw_centered(c, g, r.offset(0, -dp(1.0, d)), dpf(16.0, d), fg);
                    if sel {
                        let (pw, ph) = (dpf(16.0, d), dpf(3.0, d));
                        let py = y + h - ph - dpf(2.0, d);
                        c.fill_round_rect(x + (w - pw) / 2.0, py, pw, ph, ph / 2.0, pal.accent);
                    }
                }
                Kind::Combo => {
                    button_bg(c, r, &pal, hover, pressed, false, rad);
                    let ir = Rect::new(r.x + dp(8.0, d), r.y, dp(20.0, d), r.h);
                    match it.cmd {
                        Cmd::Mode => icons::draw_centered(c, mode_icon(settings.mode), ir, dpf(16.0, d), fg),
                        _ => {
                            let g = if settings.delay > 0 { Glyph::Timer } else { Glyph::TimerOff };
                            glyphs::draw_centered(c, g, ir, dpf(16.0, d), fg);
                            if settings.delay > 0 {
                                let label = settings.delay.to_string();
                                let bw = dp(14.0, d);
                                let badge = Rect::new(ir.right() - bw / 2, r.y + dp(6.0, d), bw, bw);
                                let (bx, by, bwf) = (badge.x as f32, badge.y as f32, bw as f32);
                                c.fill_round_rect(bx, by, bwf, bwf, bwf / 2.0, pal.accent);
                                self.text.draw(c, &label, badge, dp(10.0, d), NORMAL, pal.on_accent, Align::Center);
                            }
                        }
                    }
                    let cr = Rect::new(r.right() - dp(20.0, d), r.y, dp(12.0, d), r.h);
                    icons::draw_centered(c, Icon::ChevronDown, cr, dpf(8.0, d), pal.text_secondary);
                }
                Kind::Tool => {
                    let sel = self.selected(it.cmd);
                    if sel {
                        c.fill_round_rect(
                            x,
                            y,
                            w,
                            h,
                            rad,
                            if hover { pal.control.mix(pal.hover, 0.5) } else { pal.control },
                        );
                        c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.control_border);
                    } else {
                        button_bg(c, r, &pal, hover, pressed, false, rad);
                    }
                    // A selected tool with options shows a chevron under its glyph.
                    let opts = sel && matches!(it.cmd, Cmd::Pen | Cmd::Highlighter | Cmd::Eraser);
                    let gr = if opts { r.offset(0, -dp(3.0, d)) } else { r };
                    match it.cmd {
                        Cmd::Pen => tinted_tool(c, gr, dpf(16.0, d), true, settings.pen_color, fg),
                        Cmd::Highlighter => tinted_tool(c, gr, dpf(16.0, d), false, settings.highlighter_color, fg),
                        Cmd::Eraser => icons::draw_centered(c, Icon::Eraser, gr, dpf(16.0, d), fg),
                        Cmd::Text => glyphs::draw_centered(c, Glyph::Text, gr, dpf(16.0, d), fg),
                        Cmd::Steps => glyphs::draw_centered(c, Glyph::Step, gr, dpf(16.0, d), fg),
                        Cmd::Mosaic => glyphs::draw_centered(c, Glyph::Mosaic, gr, dpf(16.0, d), fg),
                        _ => glyphs::draw_centered(c, Glyph::Shapes, gr, dpf(16.0, d), fg),
                    }
                    if opts {
                        let cr = Rect::new(r.x, r.bottom() - dp(11.0, d), r.w, dp(8.0, d));
                        icons::draw_centered(c, Icon::ChevronDown, cr, dpf(7.0, d), pal.text_secondary);
                    }
                }
                Kind::Pick => {
                    let sel = self.selected(it.cmd);
                    button_bg(c, r, &pal, hover, pressed, sel, rad);
                    if sel {
                        c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.accent);
                    }
                    if let Cmd::ShapePick(k) = it.cmd {
                        glyphs::draw_centered(c, Glyph::Shape(k), r, dpf(16.0, d), fg);
                    }
                }
                Kind::Dropdown => {
                    button_bg(c, r, &pal, hover, pressed, false, rad);
                    let prefs = shape_prefs();
                    let (cx, cy) = (x + dpf(16.0, d), y + h / 2.0);
                    let cr = dpf(7.0, d);
                    let label = if it.cmd == Cmd::MarkColor {
                        c.fill_circle(cx, cy, cr, mark_prefs().color);
                        c.stroke_circle(cx, cy, cr, 1.0, pal.control_border);
                        strings::s().color
                    } else if it.cmd == Cmd::ShapeFill {
                        match prefs.fill {
                            Some(col) => {
                                c.fill_circle(cx, cy, cr, col);
                                c.stroke_circle(cx, cy, cr, 1.0, pal.control_border);
                            }
                            None => {
                                let k = cr * 0.7;
                                c.stroke_circle(cx, cy, cr, dpf(1.5, d), fg);
                                c.line(cx - k, cy + k, cx + k, cy - k, dpf(1.5, d), fg);
                            }
                        }
                        strings::s().fill
                    } else {
                        c.stroke_circle(cx, cy, cr, dpf(3.5, d), prefs.color);
                        strings::s().outline
                    };
                    let tr = Rect::new(r.x + dp(32.0, d), r.y, r.w - dp(54.0, d), r.h);
                    self.text.draw(c, label, tr, dp(14.0, d), NORMAL, fg, Align::Left);
                    let chev = Rect::new(r.right() - dp(22.0, d), r.y, dp(12.0, d), r.h);
                    icons::draw_centered(c, Icon::ChevronDown, chev, dpf(10.0, d), pal.text_secondary);
                }
                Kind::Labeled => {
                    button_bg(c, r, &pal, hover, pressed, self.selected(it.cmd), rad);
                    let es = strings::s();
                    let (g, label) = match it.cmd {
                        Cmd::Redact => (Glyph::Redact, es.redact),
                        Cmd::TextBackground => (Glyph::TextBox, es.text_background),
                        _ => (Glyph::CopyText, es.copy_all_text),
                    };
                    let ir = Rect::new(r.x + dp(8.0, d), r.y, dp(16.0, d), r.h);
                    glyphs::draw_centered(c, g, ir, dpf(16.0, d), fg);
                    let tr = Rect::new(ir.right() + dp(8.0, d), r.y, r.right() - ir.right() - dp(8.0, d), r.h);
                    self.text.draw(c, label, tr, dp(14.0, d), NORMAL, fg, Align::Left);
                    if it.cmd == Cmd::Redact {
                        let chev = Rect::new(r.right() - dp(20.0, d), r.y, dp(10.0, d), r.h);
                        icons::draw_centered(c, Icon::ChevronDown, chev, dpf(10.0, d), pal.text_secondary);
                    }
                }
                Kind::Split => {
                    button_bg(c, r, &pal, hover, pressed, false, rad);
                    icons::draw_centered(c, Icon::ChevronDown, r, dpf(8.0, d), fg);
                }
                Kind::Icon => {
                    if it.cmd == Cmd::CropApply {
                        let col = if hover { pal.accent.mix(Color::WHITE, 0.12) } else { pal.accent };
                        c.fill_round_rect(x, y, w, h, rad, col);
                        icons::draw_centered(c, Icon::Check, r, dpf(16.0, d), pal.on_accent);
                        continue;
                    }
                    button_bg(c, r, &pal, hover, pressed, self.selected(it.cmd), rad);
                    if it.cmd == Cmd::TextActions {
                        glyphs::draw_centered(c, Glyph::TextActions, r, dpf(16.0, d), fg);
                        continue;
                    }
                    let icon = match it.cmd {
                        Cmd::Crop => Icon::Crop,
                        Cmd::Undo => Icon::Undo,
                        Cmd::Redo => Icon::Redo,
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
        // The toolbar, the button that had the pointer (it may be on the canvas), the one that has
        // it now and the tooltip that goes away.
        let old = self.hover.and_then(|c| self.item(c)).map(|i| i.rect);
        let new = h.and_then(|c| self.item(c)).map(|i| i.rect);
        let tip = self.tip.map(|t| t.1.inflate(dp(10.0, self.dpi)));
        let bar = Rect::new(0, 0, self.size.0, self.toolbar_h);
        for r in [Some(bar), self.subbar, old, new, tip].into_iter().flatten() {
            invalidate_rect(hwnd, r.inflate(2));
        }
        self.hover = h;
        self.tip = None;
        unsafe {
            KillTimer(hwnd, TIMER_TIP);
            if h.is_some() {
                SetTimer(hwnd, TIMER_TIP, 600, None);
            }
        }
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
            self.invalidate_image(hwnd, r);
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
        self.comp_dirty = self.comp_dirty.union(&r);
        Some(r)
    }

    fn move_ink(&mut self, hwnd: HWND, x: i32, y: i32) {
        let Some(live) = &self.live else { return };
        let snap = live.snap;
        let ir = live.stroke.width * self.zoom / 2.0;
        let (sx, sy) = self.snap_point(snap, x as f32, y as f32, ir);
        let p = self.to_img(sx, sy);
        if let Some(r) = self.extend_ink(p, false) {
            self.invalidate_image(hwnd, r);
        }
    }

    fn end_ink(&mut self, hwnd: HWND) {
        if let (Some(live), Some(doc)) = (self.live.take(), self.doc.as_mut()) {
            doc.edit(Edit::Push(Mark::Ink(live.stroke)));
            self.changed(hwnd);
        }
    }

    fn erase_at(&mut self, hwnd: HWND, x: i32, y: i32) {
        let (ix, iy) = self.to_img(x as f32, y as f32);
        let radius = dpf(8.0, self.dpi) / self.zoom;
        let Some(doc) = self.doc.as_mut() else { return };
        let hits = doc.items_near(ix, iy, radius);
        if !hits.is_empty() {
            doc.edit(Edit::Remove(hits));
            self.changed(hwnd);
        }
    }

    // --- Shapes -------------------------------------------------------------------------------

    fn begin_shape(&mut self, x: i32, y: i32) {
        if self.doc.is_none() {
            return;
        }
        let p = shape_prefs();
        let width = dpf(p.size as f32, self.dpi) / self.zoom;
        let a = self.to_img(x as f32, y as f32);
        let shape = Shape { kind: p.kind, color: p.color, fill: p.fill, width, a, b: a };
        self.live_shape = Some(LiveShape { shape, shown: Rect::default() });
        self.drag = Drag::Shape;
    }

    fn move_shape(&mut self, hwnd: HWND, x: i32, y: i32) {
        let b = self.to_img(x as f32, y as f32);
        let Some(ls) = self.live_shape.as_mut() else { return };
        ls.shape.b = if shift() { constrain(ls.shape.kind, ls.shape.a, b) } else { b };
        if let Some(r) = self.refresh_shape_preview() {
            self.invalidate_image(hwnd, r);
        }
    }

    /// Redraws the live shape into the display surface; returns the dirty image rect.
    fn refresh_shape_preview(&mut self) -> Option<Rect> {
        let doc = self.doc.as_ref()?;
        let ls = self.live_shape.as_mut()?;
        let item = (!ls.shape.is_degenerate()).then(|| Mark::Shape(ls.shape.clone()));
        let (now, dirty) = paint_preview(&mut self.comp, doc.rect(), &doc.committed, item.as_ref(), ls.shown);
        ls.shown = now;
        self.comp_dirty = self.comp_dirty.union(&dirty);
        (!dirty.is_empty()).then_some(dirty)
    }

    fn end_shape(&mut self, hwnd: HWND) {
        let Some(ls) = self.live_shape.take() else { return };
        let Some(doc) = self.doc.as_mut() else { return };
        doc.touch(ls.shown);
        if ls.shape.is_degenerate() {
            self.sync_comp();
            invalidate(hwnd);
        } else {
            doc.edit(Edit::Push(Mark::Shape(ls.shape)));
            self.changed(hwnd);
        }
    }

    // --- Pixelate -----------------------------------------------------------------------------

    fn begin_mosaic(&mut self, x: i32, y: i32) {
        if self.doc.is_some() {
            let a = self.to_img(x as f32, y as f32);
            self.live_mosaic = Some(LiveMosaic { a, b: a, shown: Rect::default() });
            self.drag = Drag::Mosaic;
        }
    }

    fn move_mosaic(&mut self, hwnd: HWND, x: i32, y: i32) {
        let b = self.to_img(x as f32, y as f32);
        let (Some(doc), Some(lm)) = (self.doc.as_ref(), self.live_mosaic.as_mut()) else { return };
        lm.b = if shift() { constrain(ShapeKind::Rect, lm.a, b) } else { b };
        let area = lm.rect(doc.rect());
        let item = (!area.is_empty()).then_some(Mark::Mosaic(area));
        let (now, dirty) = paint_preview(&mut self.comp, doc.rect(), &doc.committed, item.as_ref(), lm.shown);
        lm.shown = now;
        self.comp_dirty = self.comp_dirty.union(&dirty);
        self.invalidate_image(hwnd, dirty);
    }

    fn end_mosaic(&mut self, hwnd: HWND) {
        let (Some(lm), Some(doc)) = (self.live_mosaic.take(), self.doc.as_mut()) else { return };
        doc.touch(lm.shown);
        let area = lm.rect(doc.rect());
        if area.w < 4 || area.h < 4 {
            self.sync_comp();
            invalidate(hwnd);
        } else {
            doc.edit(Edit::Push(Mark::Mosaic(area)));
            self.changed(hwnd);
        }
    }

    // --- Numbered steps -----------------------------------------------------------------------

    fn add_step(&mut self, hwnd: HWND, x: i32, y: i32) {
        let center = self.to_img(x as f32, y as f32);
        let prefs = mark_prefs();
        let radius = (dpf(prefs.step_size as f32, self.dpi) / 2.0 / self.zoom).max(4.0);
        let Some(doc) = self.doc.as_mut() else { return };
        if !doc.rect().contains(center.0.floor() as i32, center.1.floor() as i32) {
            return;
        }
        let step = Step::new(&mut self.text, doc.next_step(), prefs.color, center, radius);
        doc.edit(Edit::Push(Mark::Step(step)));
        self.changed(hwnd);
    }

    // --- Text ---------------------------------------------------------------------------------

    /// Font size, in image pixels, of the size chosen in the flyout.
    fn text_px(&self) -> i32 {
        ((dpf(mark_prefs().text_size as f32, self.dpi) / self.zoom).round() as i32).clamp(6, 1000)
    }

    /// A click with the text tool: places the caret, finishes the text being typed, edits an
    /// existing text again or starts a new one.
    fn text_click(&mut self, hwnd: HWND, x: i32, y: i32) {
        let (ix, iy) = self.to_img(x as f32, y as f32);
        let (px, py) = (ix.floor() as i32, iy.floor() as i32);
        if let Some(te) = self.typing.as_mut() {
            if te.frame(&mut self.text).contains(px, py) {
                te.click(&mut self.text, ix, iy);
                self.show_caret(hwnd);
            } else {
                self.finish_typing(hwnd);
            }
            return;
        }
        let Some(doc) = &self.doc else { return };
        if !doc.rect().contains(px, py) {
            return;
        }
        let te = match doc.text_at(ix, iy) {
            Some((i, m)) => {
                // The toolbar follows the text being edited.
                let dp_size = m.size as f32 * self.zoom * 96.0 / self.dpi as f32;
                set_mark_prefs(MarkPrefs {
                    color: m.color,
                    background: m.background,
                    text_size: (dp_size.round() as u32).clamp(TEXT_SIZE_MIN, TEXT_SIZE_MAX),
                    ..mark_prefs()
                });
                let mut te = TextEdit::again(&m, i, doc.without(i));
                te.click(&mut self.text, ix, iy);
                te
            }
            None => {
                let p = mark_prefs();
                let size = self.text_px();
                TextEdit::at_click(&mut self.text, p.color, p.background, size, ix, iy)
            }
        };
        self.typing = Some(te);
        self.refresh_typing(hwnd);
        // The toolbar shows the style of the text.
        invalidate(hwnd);
    }

    /// Restarts the caret blink with the caret visible.
    fn show_caret(&mut self, hwnd: HWND) {
        self.caret_on = true;
        unsafe {
            SetTimer(hwnd, TIMER_CARET, CARET_BLINK_MS, None);
        }
        self.invalidate_typing(hwnd);
    }

    /// Repaints the frame and the caret of the text being typed, where they were and where they
    /// are now.
    fn invalidate_typing(&mut self, hwnd: HWND) {
        let Some(te) = &self.typing else { return };
        let (x, y, h) = te.caret_box(&mut self.text);
        let area = te.frame(&mut self.text).union(&Rect::new(x, y, 1, h));
        let now = self.img_to_client(area).inflate(dp(4.0, self.dpi));
        let before = std::mem::replace(&mut self.typing_shown, now);
        invalidate_rect(hwnd, before.union(&now));
    }

    /// Redraws the text being typed.
    fn refresh_typing(&mut self, hwnd: HWND) {
        let Some(doc) = self.doc.as_ref() else { return };
        let Some(te) = self.typing.as_mut() else { return };
        let item = (!te.text.is_empty()).then(|| Mark::Text(te.mark(&mut self.text)));
        let base: &[u32] = match &te.base {
            Some(b) => b,
            None => &doc.committed,
        };
        let (now, dirty) = paint_preview(&mut self.comp, doc.rect(), base, item.as_ref(), te.shown);
        te.shown = now;
        self.comp_dirty = self.comp_dirty.union(&dirty);
        self.invalidate_image(hwnd, dirty);
        self.show_caret(hwnd);
    }

    /// Applies the colour, background and (when `resize`) size of the toolbar to the text being
    /// typed.
    fn restyle_typing(&mut self, hwnd: HWND, resize: bool) {
        let p = mark_prefs();
        let size = self.text_px();
        if let Some(te) = self.typing.as_mut() {
            te.color = p.color;
            te.background = p.background;
            if resize {
                te.size = size;
            }
            self.refresh_typing(hwnd);
        }
        invalidate(hwnd);
    }

    /// Turns the text being typed into a mark of the document. Blank text leaves nothing (and
    /// removes the text that was being edited again).
    fn finish_typing(&mut self, hwnd: HWND) {
        let Some(te) = self.typing.take() else { return };
        unsafe {
            KillTimer(hwnd, TIMER_CARET);
        }
        let mark = (!te.text.trim().is_empty()).then(|| Mark::Text(te.mark(&mut self.text)));
        let Some(doc) = self.doc.as_mut() else { return };
        // The preview may reach further than the final mark.
        doc.touch(te.shown);
        let edit = match (te.replaces, mark) {
            (None, Some(m)) => Some(Edit::Push(m)),
            (Some(i), Some(m)) if doc.items.get(i) != Some(&m) => Some(Edit::Replace(i, m)),
            (Some(i), None) => Some(Edit::Remove(vec![i])),
            _ => None,
        };
        match edit {
            Some(e) => {
                doc.edit(e);
                self.changed(hwnd);
            }
            None => {
                self.sync_comp();
                invalidate(hwnd);
            }
        }
    }

    /// `WM_CHAR` while typing.
    fn typed(&mut self, hwnd: HWND, unit: u16) {
        if self.typing.as_mut().map(|te| te.insert_unit(unit)).unwrap_or(false) {
            self.refresh_typing(hwnd);
        }
    }

    /// Keys while a text is being typed. `None` lets the key take its usual path (commands such
    /// as Ctrl+S act on the finished text).
    fn typing_key(&mut self, hwnd: HWND, vk: u32) -> Option<bool> {
        const BACK: u32 = VK_BACK as u32;
        const DELETE: u32 = VK_DELETE as u32;
        const LEFT: u32 = VK_LEFT as u32;
        const RIGHT: u32 = VK_RIGHT as u32;
        const UP: u32 = VK_UP as u32;
        const DOWN: u32 = VK_DOWN as u32;
        const HOME: u32 = VK_HOME as u32;
        const END: u32 = VK_END as u32;
        const RETURN: u32 = VK_RETURN as u32;
        const ESCAPE: u32 = VK_ESCAPE as u32;
        self.typing.as_ref()?;
        // AltGr arrives as Ctrl+Alt and types characters: it is not a command.
        if ctrl() && !alt() {
            match vk {
                0x56 => {
                    let pasted = actions::clipboard_text(hwnd).unwrap_or_default();
                    if self.typing.as_mut().map(|te| te.insert(&pasted)).unwrap_or(false) {
                        self.refresh_typing(hwnd);
                    }
                    return Some(true);
                }
                // Zoom.
                0xBB | 0x6B | 0xBD | 0x6D | 0x30 | 0x60 | 0x31 | 0x61 => return None,
                // New, open, save, copy, undo, redo, print, ruler, pin.
                0x4E | 0x4F | 0x53 | 0x43 | 0x5A | 0x59 | 0x50 | 0x52 | 0x54 => {
                    self.finish_typing(hwnd);
                    return None;
                }
                _ => {}
            }
        }
        if vk == ESCAPE {
            self.finish_typing(hwnd);
            return Some(true);
        }
        let te = self.typing.as_mut()?;
        match vk {
            BACK => te.backspace(),
            DELETE => te.delete(),
            LEFT => te.left(),
            RIGHT => te.right(),
            UP => te.vertical(&mut self.text, -1),
            DOWN => te.vertical(&mut self.text, 1),
            HOME => te.home(),
            END => te.end(),
            RETURN => {
                te.insert("\n");
            }
            // Everything else comes back as characters.
            _ => return Some(false),
        }
        self.refresh_typing(hwnd);
        Some(true)
    }

    // --- Picking a colour from the image --------------------------------------------------------

    fn start_picking(&mut self, hwnd: HWND, target: PickFor) {
        self.picking = Some(target);
        invalidate(hwnd);
    }

    fn finish_picking(&mut self, hwnd: HWND, target: PickFor, x: i32, y: i32) {
        if let Some(c) = self.color_at(x, y) {
            match target {
                PickFor::Pen => settings::update(|s| s.pen_color = c),
                PickFor::Highlighter => settings::update(|s| s.highlighter_color = c),
                PickFor::Outline => set_shape_prefs(ShapePrefs { color: c, ..shape_prefs() }),
                PickFor::Fill => set_shape_prefs(ShapePrefs { fill: Some(c), ..shape_prefs() }),
                PickFor::Mark => {
                    set_mark_prefs(MarkPrefs { color: c, ..mark_prefs() });
                    self.restyle_typing(hwnd, false);
                }
            }
        }
        invalidate(hwnd);
    }

    // --- Text actions -------------------------------------------------------------------------

    fn ocr_text(&self) -> Option<&OcrText> {
        match &self.ocr {
            OcrState::Ready(t) => Some(t),
            _ => None,
        }
    }

    /// Starts recognition when the current image has no (or an outdated) result.
    fn ensure_ocr(&mut self, hwnd: HWND) {
        let Some(doc) = &self.doc else { return };
        let base = doc.base_version();
        let needed = match self.ocr {
            OcrState::Idle | OcrState::Failed => true,
            _ => self.ocr_base != base,
        };
        if !needed {
            return;
        }
        let img = doc.flatten();
        self.ocr_job = ocr::next_job();
        self.ocr_base = base;
        self.ocr = OcrState::Running;
        self.sel = None;
        ocr::spawn(hwnd, self.ocr_job, img);
    }

    fn ocr_done(&mut self, hwnd: HWND) {
        for (job, outcome) in ocr::take(hwnd) {
            if job != self.ocr_job {
                continue;
            }
            self.ocr = match outcome {
                Outcome::Text(t) => OcrState::Ready(t),
                Outcome::NoLanguage => OcrState::NoLanguage,
                Outcome::Failed => OcrState::Failed,
            };
            self.sel = None;
        }
        self.layout();
        invalidate(hwnd);
    }

    fn set_text_mode(&mut self, hwnd: HWND, on: bool) {
        if on == self.text_mode {
            return;
        }
        self.text_mode = on;
        self.sel = None;
        if on {
            self.finish_typing(hwnd);
            self.picking = None;
            self.tool = Tool::None;
            self.ensure_ocr(hwnd);
        }
        self.layout();
        invalidate(hwnd);
    }

    /// Index of the recognized word under a client point.
    fn word_under(&self, x: i32, y: i32) -> Option<usize> {
        let t = self.ocr_text()?;
        let (ix, iy) = self.to_img(x as f32, y as f32);
        t.word_at(ix, iy, dpf(3.0, self.dpi) / self.zoom)
    }

    fn select_all(&mut self, hwnd: HWND) {
        let n = self.ocr_text().map(|t| t.words.len()).unwrap_or(0);
        if n > 0 {
            self.sel = Some((0, n - 1));
            invalidate(hwnd);
        }
    }

    /// Text of the selection (or of everything), leaving out words hidden by redactions.
    fn text_for_copy(&self, all: bool) -> Option<String> {
        let t = self.ocr_text()?;
        if t.is_empty() {
            return None;
        }
        let range = if all {
            0..=t.words.len() - 1
        } else {
            let (a, b) = self.sel?;
            ordered(a, b)
        };
        let hidden = self.doc.as_ref().map(|d| d.hidden_areas()).unwrap_or_default();
        let text = t.text_of(range, |w| covered(&w.rect, &hidden));
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }

    /// The selected text (or all of it) as tab-separated columns; `None` when it is no table.
    fn table_for_copy(&self) -> Option<String> {
        let t = self.ocr_text()?;
        let range = match self.sel {
            Some((a, b)) if a != b => ordered(a, b),
            _ => 0..=t.words.len().checked_sub(1)?,
        };
        let hidden = self.doc.as_ref().map(|d| d.hidden_areas()).unwrap_or_default();
        t.table_of(range, |w| covered(&w.rect, &hidden))
    }

    fn copy_table(&mut self, hwnd: HWND) {
        if let Some(text) = self.table_for_copy() {
            self.cancel_copy(hwnd);
            if clipboard::copy_text(hwnd, &text) {
                self.flash(hwnd, strings::s().table_copied.to_string());
            }
        }
    }

    fn copy_text(&mut self, hwnd: HWND, all: bool) {
        if let Some(text) = self.text_for_copy(all) {
            // The image must not replace the text a moment later.
            self.cancel_copy(hwnd);
            if clipboard::copy_text(hwnd, &text) {
                self.flash(hwnd, strings::s().text_copied.to_string());
            }
        }
    }

    fn redact_boxes(&mut self, hwnd: HWND, boxes: &[RectF]) {
        let rects: Vec<Rect> = boxes.iter().map(|r| r.outer((r.h * 0.12).max(2.0))).collect();
        let n = match self.doc.as_mut() {
            Some(doc) => doc.add_redactions(&rects),
            None => return,
        };
        if n > 0 {
            self.changed(hwnd);
            self.flash(hwnd, strings::s().redacted_n.replace("{n}", &n.to_string()));
        } else {
            self.flash(hwnd, strings::s().redact_none.to_string());
        }
    }

    /// Covers every detected e-mail address and phone number.
    fn redact_auto(&mut self, hwnd: HWND) {
        let Some(boxes) = self.ocr_text().map(redact::sensitive_boxes) else { return };
        self.redact_boxes(hwnd, &boxes);
    }

    fn redact_selection(&mut self, hwnd: HWND) {
        let boxes = match (self.ocr_text(), self.sel) {
            (Some(t), Some((a, b))) => t.range_boxes(ordered(a, b)),
            _ => return,
        };
        self.sel = None;
        self.redact_boxes(hwnd, &boxes);
    }

    fn remove_redactions(&mut self, hwnd: HWND) {
        if self.doc.as_mut().map(|d| d.remove_redactions()).unwrap_or(false) {
            self.changed(hwnd);
        }
    }

    /// Shows a short message over the canvas.
    fn flash(&mut self, hwnd: HWND, msg: String) {
        self.flash = Some(msg);
        unsafe {
            SetTimer(hwnd, TIMER_FLASH, 2500, None);
        }
        invalidate(hwnd);
    }

    fn text_context_menu(&mut self, hwnd: HWND, x: i32, y: i32) {
        if !self.text_mode || self.crop.is_some() || !self.canvas_rect().contains(x, y) {
            return;
        }
        if self.ocr_text().map(|t| t.is_empty()).unwrap_or(true) {
            return;
        }
        if let Some(i) = self.word_under(x, y) {
            let inside = self.sel.map(|(a, b)| ordered(a, b).contains(&i)).unwrap_or(false);
            if !inside {
                self.sel = Some((i, i));
                invalidate(hwnd);
            }
        }
        let anchor = self.screen_rect(hwnd, Rect::new(x, y, 1, 1));
        defer(move || text_menu(hwnd, anchor, true));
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
        if let Some(v) = self.vid.as_mut() {
            if self.page.is_none() && v.mouse_down(hwnd, x, y) {
                invalidate(hwnd);
            }
            return;
        }
        if !self.canvas_rect().contains(x, y) || self.doc.is_none() {
            return;
        }
        if let Some(target) = self.picking.take() {
            self.finish_picking(hwnd, target, x, y);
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
        if self.text_mode {
            if let Some(i) = self.word_under(x, y) {
                let anchor = match self.sel {
                    Some((a, _)) if shift() => a,
                    _ => i,
                };
                self.sel = Some((anchor, i));
                self.drag = Drag::Select;
                invalidate(hwnd);
                return;
            }
            if self.sel.take().is_some() {
                invalidate(hwnd);
            }
            if self.can_pan() {
                self.drag = Drag::Pan(x, y, self.ox, self.oy);
            }
            return;
        }
        match self.tool {
            Tool::Pen | Tool::Highlighter => self.begin_ink(hwnd, x, y),
            Tool::Shape => self.begin_shape(x, y),
            Tool::Text => self.text_click(hwnd, x, y),
            Tool::Step => self.add_step(hwnd, x, y),
            Tool::Mosaic => self.begin_mosaic(x, y),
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
            Drag::Shape => {
                self.move_shape(hwnd, x, y);
                return;
            }
            Drag::Mosaic => {
                self.move_mosaic(hwnd, x, y);
                return;
            }
            Drag::Select => {
                let (ix, iy) = self.to_img(x as f32, y as f32);
                let focus = self.ocr_text().and_then(|t| t.nearest_word(ix, iy));
                if let (Some(f), Some((a, b))) = (focus, self.sel) {
                    if f != b {
                        self.sel = Some((a, f));
                        invalidate(hwnd);
                    }
                }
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
        if let Some(v) = self.vid.as_mut() {
            if v.mouse_move(x, y) {
                invalidate(hwnd);
            }
        }
        let h = self.hit_item(x, y).map(|i| i.cmd).filter(|c| self.enabled(*c));
        self.set_hover(hwnd, h);
        if self.picking.is_some() {
            invalidate_rect(hwnd, self.pick_box(prev.0, prev.1).inflate(2));
            invalidate_rect(hwnd, self.pick_box(x, y).inflate(2));
        }
        if self.tool == Tool::Eraser {
            let r = dp(10.0, self.dpi);
            invalidate_rect(hwnd, Rect::new(prev.0 - r, prev.1 - r, 2 * r, 2 * r));
            invalidate_rect(hwnd, Rect::new(x - r, y - r, 2 * r, 2 * r));
        }
    }

    fn mouse_up(&mut self, hwnd: HWND, x: i32, y: i32) {
        unsafe { ReleaseCapture() };
        if let Some(v) = self.vid.as_mut() {
            if v.mouse_up(hwnd, x, y) {
                invalidate(hwnd);
            }
        }
        if let Some(p) = self.pressed.take() {
            invalidate(hwnd);
            if self.hit_item(x, y).map(|i| i.cmd) == Some(p) {
                self.command(hwnd, p);
            }
            return;
        }
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Ink => self.end_ink(hwnd),
            Drag::Shape => self.end_shape(hwnd),
            Drag::Mosaic => self.end_mosaic(hwnd),
            Drag::Crop(_) | Drag::Guide(..) => invalidate(hwnd),
            _ => {}
        }
    }

    fn cursor_for(&self, x: i32, y: i32) -> HCURSOR {
        let [arrow, cross, all, ns, we, nwse, nesw, ibeam] = self.cursors;
        match self.drag {
            Drag::Pan(..) => return all,
            Drag::Select => return ibeam,
            _ => {}
        }
        if let Some(v) = &self.vid {
            if self.hit_item(x, y).is_some() {
                return arrow;
            }
            return match v.cursor(x, y) {
                VideoCursor::Arrow => arrow,
                VideoCursor::Hand => self.hand,
                VideoCursor::Cross => cross,
                VideoCursor::Move => all,
                VideoCursor::SizeWE => we,
                VideoCursor::SizeNS => ns,
                VideoCursor::SizeNWSE => nwse,
                VideoCursor::SizeNESW => nesw,
            };
        }
        if !self.canvas_rect().contains(x, y) || self.doc.is_none() || self.hit_item(x, y).is_some() {
            return arrow;
        }
        if self.picking.is_some() {
            return cross;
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
        if self.text_mode {
            return if self.word_under(x, y).is_some() {
                ibeam
            } else if self.can_pan() {
                all
            } else {
                arrow
            };
        }
        match self.tool {
            Tool::Text => ibeam,
            Tool::Pen | Tool::Highlighter | Tool::Shape | Tool::Eraser | Tool::Step | Tool::Mosaic => cross,
            Tool::None if self.can_pan() => all,
            Tool::None => arrow,
        }
    }

    fn select_tool(&mut self, hwnd: HWND, tool: Tool) {
        self.finish_typing(hwnd);
        self.picking = None;
        self.tool = tool;
        if tool != Tool::None {
            self.text_mode = false;
            self.sel = None;
        }
        self.layout();
        invalidate(hwnd);
    }

    fn enter_crop(&mut self, hwnd: HWND) {
        self.finish_typing(hwnd);
        self.picking = None;
        let Some(doc) = &self.doc else { return };
        self.crop = Some(doc.rect());
        self.tool = Tool::None;
        self.text_mode = false;
        self.sel = None;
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
        self.finish_typing(hwnd);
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
        self.finish_typing(hwnd);
        self.cancel_copy(hwnd);
        if let Some(doc) = &self.doc {
            clipboard::copy_image(hwnd, &doc.flatten());
        }
        self.save_edits();
    }

    /// With "Save edits automatically" on, writes the annotated image back over the file it was
    /// automatically saved to (same name and format). Returns `true` when it was written.
    fn save_edits(&mut self) -> bool {
        let Some(doc) = self.doc.as_mut() else { return false };
        let Some(path) = self.path.as_ref() else { return false };
        if !doc.dirty() || !settings::current().save_edits || !paths::is_auto_saved(path) {
            return false;
        }
        if encode::save(&doc.flatten(), path).is_err() {
            return false;
        }
        doc.saved_version = doc.version;
        true
    }

    /// Pins the current image (with its annotations) on screen.
    fn pin(&self) {
        if let Some(doc) = &self.doc {
            let img = doc.flatten();
            defer(move || {
                crate::pin(img, None);
            });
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
        self.picking = None;
        // Every command but the text options works on the finished text.
        if !matches!(cmd, Cmd::MarkColor | Cmd::TextBackground) {
            self.finish_typing(hwnd);
        }
        match cmd {
            Cmd::New => {
                let cb = crate::callbacks();
                (if self.video { cb.new_recording } else { cb.new_snip })(hwnd)
            }
            Cmd::CaptureSnip | Cmd::CaptureVideo => {
                let video = cmd == Cmd::CaptureVideo;
                if video != self.video {
                    self.video = video;
                    self.tip = None;
                    self.layout();
                    invalidate(hwnd);
                }
            }
            Cmd::Pen | Cmd::Highlighter => {
                let tool = if cmd == Cmd::Pen { Tool::Pen } else { Tool::Highlighter };
                if self.tool == tool {
                    if !popup_recently_closed() {
                        let anchor = self.item(cmd).map(|i| self.screen_rect(hwnd, i.rect)).unwrap_or_default();
                        defer(move || ink_flyout(hwnd, tool, anchor));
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
            Cmd::Shapes | Cmd::Text | Cmd::Steps | Cmd::Mosaic => {
                let tool = match cmd {
                    Cmd::Text => Tool::Text,
                    Cmd::Steps => Tool::Step,
                    Cmd::Mosaic => Tool::Mosaic,
                    _ => Tool::Shape,
                };
                self.select_tool(hwnd, if self.tool == tool { Tool::None } else { tool });
            }
            Cmd::MarkColor => {
                if !popup_recently_closed() {
                    let tool = self.tool;
                    let anchor = self.item(cmd).map(|i| self.screen_rect(hwnd, i.rect)).unwrap_or_default();
                    defer(move || ink_flyout(hwnd, tool, anchor));
                }
            }
            Cmd::TextBackground => {
                let p = mark_prefs();
                set_mark_prefs(MarkPrefs { background: !p.background, ..p });
                self.restyle_typing(hwnd, false);
            }
            Cmd::ShapePick(k) => {
                set_shape_prefs(ShapePrefs { kind: k, ..shape_prefs() });
                invalidate(hwnd);
            }
            Cmd::ShapeFill | Cmd::ShapeOutline => {
                if !popup_recently_closed() {
                    let anchor = self.item(cmd).map(|i| self.screen_rect(hwnd, i.rect)).unwrap_or_default();
                    if cmd == Cmd::ShapeFill {
                        defer(move || fill_flyout(hwnd, anchor));
                    } else {
                        defer(move || ink_flyout(hwnd, Tool::Shape, anchor));
                    }
                }
            }
            Cmd::TextActions => {
                let on = !self.text_mode;
                self.set_text_mode(hwnd, on);
            }
            Cmd::CopyAllText => self.copy_text(hwnd, true),
            Cmd::Redact => {
                if !popup_recently_closed() {
                    let anchor = self.item(cmd).map(|i| self.screen_rect(hwnd, i.rect)).unwrap_or_default();
                    defer(move || text_menu(hwnd, anchor, false));
                }
            }
            Cmd::Undo => self.undo(hwnd, false),
            Cmd::Redo => self.undo(hwnd, true),
            Cmd::Crop => self.enter_crop(hwnd),
            Cmd::CropApply => self.exit_crop(hwnd, true),
            Cmd::CropCancel => self.exit_crop(hwnd, false),
            Cmd::Copy if self.vid.is_some() => {
                if let Some(msg) = self.vid.as_mut().and_then(|v| v.copy_default(hwnd)) {
                    self.flash(hwnd, msg);
                }
                invalidate(hwnd);
            }
            Cmd::Copy => self.copy(hwnd),
            Cmd::CopyMenu => {
                self.tip = None;
                unsafe { KillTimer(hwnd, TIMER_TIP) };
                if !popup_recently_closed() {
                    let anchor = self.item(cmd).map(|i| self.screen_rect(hwnd, i.rect)).unwrap_or_default();
                    defer(move || copy_menu(hwnd, anchor));
                }
            }
            Cmd::Save if self.vid.is_some() => defer(move || save_video(hwnd, 1)),
            Cmd::Save => defer(move || {
                save_as(hwnd);
            }),
            Cmd::Share if self.vid.is_some() => {
                if let Some(v) = self.vid.as_mut() {
                    v.hand_over(hwnd, false);
                }
                invalidate(hwnd);
            }
            Cmd::Share => defer(move || share(hwnd)),
            Cmd::Mode | Cmd::Delay | Cmd::Zoom | Cmd::More => {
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
        if vk == VK_SHIFT as u32 {
            // Re-apply (or release) the Shift constraint of a shape being dragged.
            if let Drag::Shape = self.drag {
                self.move_shape(hwnd, self.mouse.0, self.mouse.1);
            }
            return false;
        }
        // The video editor sees every key first (Esc leaves its own modes, Ctrl+Z undoes a cut).
        if let Some(v) = self.vid.as_mut() {
            if v.key(hwnd, vk, c, shift()) {
                self.tip = None;
                invalidate(hwnd);
                return true;
            }
        }
        if vk == VK_ESCAPE as u32 && self.picking.take().is_some() {
            invalidate(hwnd);
            return true;
        }
        if let Some(done) = self.typing_key(hwnd, vk) {
            return done;
        }
        if vk == VK_ESCAPE as u32 {
            if self.crop.is_some() {
                self.exit_crop(hwnd, false);
            } else if self.text_mode {
                if self.sel.take().is_some() {
                    invalidate(hwnd);
                } else {
                    self.set_text_mode(hwnd, false);
                }
            } else if self.tool != Tool::None {
                self.select_tool(hwnd, Tool::None);
            }
            return true;
        }
        if vk == VK_RETURN as u32 && self.crop.is_some() {
            self.exit_crop(hwnd, true);
            return true;
        }
        if self.vid.is_some() {
            match vk {
                0x43 if c => {
                    self.command(hwnd, Cmd::Copy);
                    return true;
                }
                0x53 if c => {
                    self.command(hwnd, Cmd::Save);
                    return true;
                }
                _ => {}
            }
        }
        let has_doc = self.doc.is_some();
        if !c {
            // Single letters pick a tool.
            let cmd = match vk {
                0x50 => Cmd::Pen,
                0x48 => Cmd::Highlighter,
                0x45 => Cmd::Eraser,
                0x53 => Cmd::Shapes,
                0x54 => Cmd::Text,
                0x4E => Cmd::Steps,
                0x42 => Cmd::Mosaic,
                _ => return false,
            };
            if !has_doc || self.crop.is_some() || !matches!(self.drag, Drag::None) {
                return false;
            }
            // Pressing the key of the current tool again puts it away (its options stay a click
            // on the toolbar).
            if self.selected(cmd) {
                self.select_tool(hwnd, Tool::None);
            } else {
                self.command(hwnd, cmd);
            }
            return true;
        }
        match vk {
            0x4E => self.command(hwnd, Cmd::New),
            0x4F => defer(move || open_file(hwnd)),
            0x53 if has_doc => defer(move || {
                save_as(hwnd);
            }),
            0x43 if has_doc => {
                if self.text_mode && self.sel.is_some() {
                    self.copy_text(hwnd, false);
                } else {
                    self.copy(hwnd);
                }
            }
            0x41 if self.text_mode => self.select_all(hwnd),
            0x5A if has_doc => self.undo(hwnd, shift()),
            0x59 if has_doc => self.undo(hwnd, true),
            0x50 if has_doc => defer(move || print(hwnd)),
            0x52 if has_doc => self.toggle_guide(hwnd, Guide::Ruler),
            0x54 if has_doc => self.pin(),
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
        if let Some(v) = self.vid.as_mut() {
            if v.wheel(pt.x, pt.y, notches, ctrl()) {
                invalidate(hwnd);
            }
            return;
        }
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

    // --- Settings page ----------------------------------------------------------------------

    fn show_settings(&mut self, hwnd: HWND) {
        self.finish_typing(hwnd);
        self.picking = None;
        if self.page.is_none() {
            if self.crop.is_some() {
                self.exit_crop(hwnd, false);
            }
            self.page = Some(SettingsPage::new());
        }
        self.hover = None;
        self.pressed = None;
        self.tip = None;
        self.drag = Drag::None;
        invalidate(hwnd);
    }

    fn page_event(&mut self, hwnd: HWND, ev: PageEvent) {
        match ev {
            PageEvent::None => {}
            PageEvent::Redraw => invalidate(hwnd),
            PageEvent::Back => {
                self.page = None;
                unsafe { ReleaseCapture() };
                self.layout();
                invalidate(hwnd);
            }
        }
    }

    /// Input while the settings page is shown. `None` lets the message take its usual path.
    fn page_message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let (arrow, hand) = (self.cursors[0], self.hand);
        let page = self.page.as_mut()?;
        let ev = match msg {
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
                let (x, y) = (x_lparam(lp), y_lparam(lp));
                self.mouse = (x, y);
                unsafe { SetCursor(if page.wants_hand_cursor(x, y) { hand } else { arrow }) };
                page.mouse_move(x, y)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.mouse = (-1000, -1000);
                page.mouse_leave()
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                unsafe { SetCapture(hwnd) };
                page.mouse_down(x_lparam(lp), y_lparam(lp))
            }
            WM_LBUTTONUP => {
                unsafe { ReleaseCapture() };
                page.mouse_up(hwnd, x_lparam(lp), y_lparam(lp))
            }
            WM_MOUSEWHEEL => page.wheel(wheel_delta(wp)),
            kirie_core::hotkey::WM_KEY_CAPTURED => page.key_captured(wp as u32, lp as u8),
            WM_KEYDOWN | WM_SYSKEYDOWN => match page.key(wp as u32) {
                // Unhandled keys (Alt+F4, ...) go on to the default processing.
                PageEvent::None => return None,
                ev => ev,
            },
            WM_SETCURSOR if (lp & 0xFFFF) as u32 == HTCLIENT => {
                let (x, y) = self.mouse;
                unsafe { SetCursor(if page.wants_hand_cursor(x, y) { hand } else { arrow }) };
                return Some(1);
            }
            WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_KEYUP => return Some(0),
            _ => return None,
        };
        self.page_event(hwnd, ev);
        Some(0)
    }

    fn apply_frame_colors(&self, hwnd: HWND) {
        set_dark_mode(hwnd, self.pal.dark);
        dwm_set(hwnd, DWMWA_CAPTION_COLOR, self.pal.window.colorref());
    }

    fn refresh(&mut self, hwnd: HWND) {
        self.pal = current_palette();
        self.apply_frame_colors(hwnd);
        self.layout();
        invalidate(hwnd);
    }
}

impl WindowProc for Editor {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if self.page.is_some() {
            if let Some(r) = self.page_message(hwnd, msg, wp, lp) {
                return Some(r);
            }
        }
        match msg {
            WM_APP_SETTINGS => {
                self.show_settings(hwnd);
                Some(0)
            }
            WM_APP_TEXT_MODE => {
                if self.doc.is_some() {
                    self.page = None;
                    self.set_text_mode(hwnd, true);
                }
                Some(0)
            }
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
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
                } else {
                    // Menus and flyouts of Kirie itself can wait for the timer.
                    let to = lp as HWND;
                    let own =
                        !to.is_null() && unsafe { GetWindowThreadProcessId(to, null_mut()) == GetCurrentThreadId() };
                    if !own {
                        self.flush_copy(hwnd);
                    }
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
                if let Some(v) = self.vid.as_mut() {
                    v.mouse_leave();
                }
                self.set_hover(hwnd, None);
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
            WM_CHAR if self.typing.is_some() => {
                self.typed(hwnd, wp as u16);
                Some(0)
            }
            WM_KEYUP => {
                if wp as u32 == VK_SHIFT as u32 {
                    if let Drag::Shape = self.drag {
                        self.move_shape(hwnd, self.mouse.0, self.mouse.1);
                    }
                }
                None
            }
            WM_RBUTTONUP if self.vid.is_some() => {
                if let Some(v) = self.vid.as_mut() {
                    v.right_click(hwnd, x_lparam(lp), y_lparam(lp));
                }
                invalidate(hwnd);
                Some(0)
            }
            WM_RBUTTONUP => {
                self.text_context_menu(hwnd, x_lparam(lp), y_lparam(lp));
                Some(0)
            }
            WM_TIMER if wp == TIMER_FLASH => {
                unsafe { KillTimer(hwnd, TIMER_FLASH) };
                self.flash = None;
                invalidate(hwnd);
                Some(0)
            }
            WM_TIMER if wp == TIMER_COPY => {
                self.flush_copy(hwnd);
                Some(0)
            }
            WM_TIMER if wp == TIMER_CARET => {
                if self.typing.is_some() {
                    self.caret_on = !self.caret_on;
                    self.invalidate_typing(hwnd);
                } else {
                    unsafe { KillTimer(hwnd, TIMER_CARET) };
                }
                Some(0)
            }
            WM_APP_OCR => {
                self.ocr_done(hwnd);
                Some(0)
            }
            WM_APP_VIDEO => {
                if let Some(v) = self.vid.as_mut() {
                    v.on_player();
                    let area = self.canvas_rect();
                    invalidate_rect(hwnd, area);
                }
                Some(0)
            }
            WM_APP_EXPORT => {
                if let Some(msg) = self.vid.as_mut().and_then(|v| v.export_done(hwnd)) {
                    self.flash(hwnd, msg);
                }
                invalidate(hwnd);
                Some(0)
            }
            WM_TIMER if wp == TIMER_EXPORT => {
                if self.vid.is_none() {
                    unsafe { KillTimer(hwnd, TIMER_EXPORT) };
                }
                invalidate(hwnd);
                Some(0)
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
                self.finish_typing(hwnd);
                self.flush_copy(hwnd);
                if self.force_close {
                    return None;
                }
                // Edits of an automatically saved snip are written back without asking.
                let dirty = self.doc.as_ref().map(|d| d.dirty()).unwrap_or(false) && !self.save_edits();
                if dirty && settings::current().ask_save {
                    defer(move || confirm_close(hwnd));
                    return Some(0);
                }
                if self.vid.as_ref().map(|v| v.dirty()).unwrap_or(false) && settings::current().ask_save {
                    defer(move || confirm_close_video(hwnd));
                    return Some(0);
                }
                None
            }
            WM_NCDESTROY => {
                ocr::take(hwnd);
                crate::unregister(hwnd);
                None
            }
            _ => None,
        }
    }
}

// --- Deferred actions (run outside the window procedure) ---------------------------------------

fn toolbar_menu(hwnd: HWND, cmd: Cmd, anchor: Rect) {
    let Some((pal, dpi, has_doc, ruler, prot, zoom, has_vid)) = with_editor(hwnd, |e| {
        (e.pal, e.dpi, e.doc.is_some(), e.ruler.is_some(), e.protractor.is_some(), e.zoom, e.vid.is_some())
    }) else {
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
        Cmd::Zoom => vec![
            MenuItem::new(0, &format!("{:.0} %", zoom * 100.0)).enabled(false),
            MenuItem::separator(),
            MenuItem::new(1, s.zoom_in).icon(Icon::ZoomIn).shortcut("Ctrl++"),
            MenuItem::new(2, s.zoom_out).icon(Icon::ZoomOut).shortcut("Ctrl+-"),
            MenuItem::new(3, s.zoom_fit).shortcut("Ctrl+0"),
            MenuItem::new(4, s.zoom_actual).shortcut("Ctrl+1"),
        ],
        _ => {
            let es = strings::s();
            vec![
                MenuItem::new(1, s.zoom).icon(Icon::ZoomIn).shortcut("\u{203A}").enabled(has_doc),
                MenuItem::new(2, es.show_ruler).icon(Icon::Ruler).shortcut("Ctrl+R").checked(ruler).enabled(has_doc),
                MenuItem::new(3, es.show_protractor).icon(Icon::Protractor).checked(prot).enabled(has_doc),
                MenuItem::separator(),
                MenuItem::new(4, s.open_file).icon(Icon::Folder).shortcut("Ctrl+O"),
                MenuItem::new(5, es.open_screenshots).icon(Icon::Picture),
                MenuItem::new(6, s.open_with).icon(Icon::OpenWith).enabled(has_doc || has_vid),
                MenuItem::new(7, s.print).icon(Icon::Print).shortcut("Ctrl+P").enabled(has_doc),
                MenuItem::new(9, crate::pin_label()).icon(Icon::Pin).shortcut("Ctrl+T").enabled(has_doc),
                MenuItem::separator(),
                MenuItem::new(8, s.settings).icon(Icon::Settings),
            ]
        }
    };
    let shown = if matches!(cmd, Cmd::More | Cmd::Zoom) {
        show_menu_right(hwnd, anchor, items, pal, dpi)
    } else {
        show_menu(hwnd, anchor, items, pal, dpi)
    };
    let Some(id) = shown else { return };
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
            // Zoom has its own menu at the same place (the toolbar has no zoom button).
            1 => toolbar_menu(hwnd, Cmd::Zoom, anchor),
            2 => {
                with_editor(hwnd, |e| e.toggle_guide(hwnd, Guide::Ruler));
            }
            3 => {
                with_editor(hwnd, |e| e.toggle_guide(hwnd, Guide::Protractor));
            }
            4 => open_file(hwnd),
            5 => actions::open_folder(hwnd, &paths::screenshots_dir()),
            6 => {
                if has_vid {
                    with_video(hwnd, |v| v.hand_over(hwnd, true));
                    invalidate(hwnd);
                } else if let Some(p) = with_editor(hwnd, |e| e.external_file()).flatten() {
                    actions::open_with(hwnd, &p);
                }
            }
            7 => print(hwnd),
            9 => {
                with_editor(hwnd, |e| e.pin());
            }
            _ => {
                with_editor(hwnd, |e| e.show_settings(hwnd));
            }
        },
    }
}

/// Colour + size flyout of the pen, the highlighter, the shape outline, texts or numbered steps.
fn ink_flyout(hwnd: HWND, tool: Tool, anchor: Rect) {
    let Some((pal, dpi)) = with_editor(hwnd, |e| (e.pal, e.dpi)) else { return };
    let s = settings::current();
    let prefs = shape_prefs();
    let marks = mark_prefs();
    let fl = match tool {
        Tool::Highlighter => InkFlyout::new(&HIGHLIGHTER_COLORS, s.highlighter_color, s.highlighter_size, 4, 48),
        Tool::Shape => InkFlyout::new(&PEN_COLORS, prefs.color, prefs.size, 1, 24),
        Tool::Text => {
            InkFlyout::new(&PEN_COLORS, marks.color, marks.text_size, TEXT_SIZE_MIN, TEXT_SIZE_MAX).sample(Sample::Text)
        }
        Tool::Step => InkFlyout::new(&PEN_COLORS, marks.color, marks.step_size, 16, 72).sample(Sample::Step),
        _ => InkFlyout::new(&PEN_COLORS, s.pen_color, s.pen_size, 1, 24),
    };
    let fl = run_popup(hwnd, anchor, fl, pal, dpi);
    match tool {
        Tool::Shape => set_shape_prefs(ShapePrefs { color: fl.color.unwrap_or(prefs.color), size: fl.size, ..prefs }),
        Tool::Text => {
            set_mark_prefs(MarkPrefs { color: fl.color.unwrap_or(marks.color), text_size: fl.size, ..marks });
            with_editor(hwnd, |e| e.restyle_typing(hwnd, fl.size != marks.text_size));
        }
        Tool::Step => {
            set_mark_prefs(MarkPrefs { color: fl.color.unwrap_or(marks.color), step_size: fl.size, ..marks });
        }
        Tool::Highlighter => settings::update(|s| {
            s.highlighter_color = fl.color.unwrap_or(s.highlighter_color);
            s.highlighter_size = fl.size;
        }),
        _ => settings::update(|s| {
            s.pen_color = fl.color.unwrap_or(s.pen_color);
            s.pen_size = fl.size;
        }),
    }
    if fl.pick {
        let target = match tool {
            Tool::Highlighter => PickFor::Highlighter,
            Tool::Shape => PickFor::Outline,
            Tool::Text | Tool::Step => PickFor::Mark,
            _ => PickFor::Pen,
        };
        with_editor(hwnd, |e| e.start_picking(hwnd, target));
    }
    invalidate(hwnd);
}

/// Fill colour flyout of the shape tool ("no fill" first).
fn fill_flyout(hwnd: HWND, anchor: Rect) {
    let Some((pal, dpi)) = with_editor(hwnd, |e| (e.pal, e.dpi)) else { return };
    let prefs = shape_prefs();
    let fl = run_popup(hwnd, anchor, InkFlyout::fill(&PEN_COLORS, prefs.fill), pal, dpi);
    set_shape_prefs(ShapePrefs { fill: fl.color, ..prefs });
    if fl.pick {
        with_editor(hwnd, |e| e.start_picking(hwnd, PickFor::Fill));
    }
    invalidate(hwnd);
}

/// Text actions menu: the full context menu (`full`) or only the redaction commands.
fn text_menu(hwnd: HWND, anchor: Rect, full: bool) {
    let Some((pal, dpi, has_text, has_sel, has_red, has_table)) = with_editor(hwnd, |e| {
        (
            e.pal,
            e.dpi,
            e.ocr_text().map(|t| !t.is_empty()).unwrap_or(false),
            e.sel.is_some(),
            e.doc.as_ref().map(|d| !d.redactions().is_empty()).unwrap_or(false),
            e.table_for_copy().is_some(),
        )
    }) else {
        return;
    };
    let s = strings::s();
    let mut items = Vec::new();
    if full {
        items.push(MenuItem::new(1, s.copy_text).icon(Icon::Copy).shortcut("Ctrl+C").enabled(has_sel));
        items.push(MenuItem::new(2, s.select_all_text).shortcut("Ctrl+A").enabled(has_text));
        items.push(MenuItem::new(3, s.copy_all_text).enabled(has_text));
    }
    items.push(MenuItem::new(7, s.copy_table).enabled(has_table));
    items.push(MenuItem::separator());
    items.push(MenuItem::new(4, s.redact_selection).enabled(has_sel));
    items.push(MenuItem::new(5, s.redact_auto).enabled(has_text));
    if !full {
        items.push(MenuItem::separator());
        items.push(MenuItem::new(6, s.remove_redactions).icon(Icon::Trash).enabled(has_red));
    }
    let Some(id) = show_menu(hwnd, anchor, items, pal, dpi) else { return };
    with_editor(hwnd, |e| match id {
        1 => e.copy_text(hwnd, false),
        2 => e.select_all(hwnd),
        3 => e.copy_text(hwnd, true),
        4 => e.redact_selection(hwnd),
        5 => e.redact_auto(hwnd),
        7 => e.copy_table(hwnd),
        _ => e.remove_redactions(hwnd),
    });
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
    if video::is_video(&path) {
        with_editor(hwnd, |e| e.load_video(hwnd, path));
        return;
    }
    match encode::load(&path) {
        Ok(img) => {
            with_editor(hwnd, |e| e.load(hwnd, img, Some(path)));
        }
        Err(_) => kirie_core::win::error_box(hwnd, "Kirie", t().open_failed),
    }
}

/// The formats under the arrow next to "Copy" (recordings).
fn copy_menu(hwnd: HWND, anchor: Rect) {
    let Some((pal, dpi)) = with_editor(hwnd, |e| (e.pal, e.dpi)) else { return };
    let s = video::vs();
    let default = settings::current().video_copy;
    let key = |c: settings::VideoCopy| if c == default { "Ctrl+C" } else { "" };
    let items = vec![
        MenuItem::new(1, s.copy_gif).icon(Icon::Copy).shortcut(key(settings::VideoCopy::Gif)),
        MenuItem::new(2, s.copy_mp4).shortcut(key(settings::VideoCopy::Mp4)),
        MenuItem::new(3, s.copy_small),
        MenuItem::new(4, s.copy_frame).icon(Icon::Picture),
        MenuItem::separator(),
        MenuItem::new(5, s.save_gif).icon(Icon::Save),
        MenuItem::new(6, s.save_small),
    ];
    let Some(id) = show_menu_right(hwnd, anchor, items, pal, dpi) else { return };
    let how = match id {
        1 => CopyAs::Gif,
        2 => CopyAs::Mp4,
        3 => CopyAs::Small,
        4 => CopyAs::Frame,
        5 | 6 => {
            save_video(hwnd, if id == 5 { 2 } else { 3 });
            return;
        }
        _ => return,
    };
    with_editor(hwnd, |e| {
        if let Some(msg) = e.vid.as_mut().and_then(|v| v.copy_as(hwnd, how)) {
            e.flash(hwnd, msg);
        }
        invalidate(hwnd);
    });
}

/// "Save as" for a recording, with file type `index` preselected (1 MP4, 2 GIF, 3 light MP4).
fn save_video(hwnd: HWND, index: u32) {
    let Some(stem) = with_editor(hwnd, |e| e.vid.as_ref().map(|v| v.stem())).flatten() else { return };
    let Some((dest, kind)) = video::ask_save(hwnd, &stem, index) else { return };
    with_editor(hwnd, |e| {
        if let Some(msg) = e.vid.as_mut().and_then(|v| v.save_to(hwnd, dest, kind)) {
            e.flash(hwnd, msg);
        }
        invalidate(hwnd);
    });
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

/// Closing with edits that were never exported: the original file is safe, the edits are not.
fn confirm_close_video(hwnd: HWND) {
    let s = video::vs();
    let text = wide(&format!("{}\n\n{}", s.unsaved_edits, s.discard_edits));
    let title = wide("Kirie");
    if unsafe { MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING) } == IDYES {
        with_editor(hwnd, |e| e.force_close = true);
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrunk_image_refreshes_only_what_changed() {
        let image = (200, 120);
        let mut src: Vec<u32> = (0..200 * 120u32).map(|i| 0xFF00_0000 | i.wrapping_mul(2_654_435)).collect();
        // Two thirds of the size, partly out of sight.
        let (dest, vis) = (Rect::new(-20, 10, 134, 80), Rect::new(0, 10, 100, 60));
        let mut kept = Some(Shrunk::refresh(None, &src, image, Rect::default(), dest, vis));
        for dirty in [Rect::new(50, 30, 1, 1), Rect::new(0, 0, 200, 3), Rect::new(141, 77, 30, 40)] {
            for y in dirty.y..dirty.bottom() {
                for x in dirty.x..dirty.right() {
                    src[(y * 200 + x) as usize] ^= 0x00FF_FFFF;
                }
            }
            kept = Some(Shrunk::refresh(kept.take(), &src, image, dirty, dest, vis));
            let fresh = Shrunk::refresh(None, &src, image, Rect::default(), dest, vis);
            assert!(kept.as_ref().is_some_and(|k| k.pixels == fresh.pixels), "{dirty:?}");
        }
    }
}
