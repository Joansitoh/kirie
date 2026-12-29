//! The snipping overlay: a frozen, dimmed copy of every monitor with a floating toolbar to pick
//! the mode (rectangle, window, element, full screen, freeform), a delay, or to close.
//!
//! [`select`] runs a modal message loop and returns once the user has made a selection.
//!
//! Everything also works from the keyboard: in rectangle mode the arrow keys move a crosshair
//! (with a magnifier), Enter/Space sets the first corner, the arrows then resize and Enter
//! captures; in window mode Tab/Shift+Tab cycle through the windows and Enter captures.
//!
//! While dragging a rectangle, Shift keeps it square and Space moves it. It can also be locked to
//! a proportion (1:1, 16:9…) from the toolbar, or with R. The magnifier can follow the mouse
//! (always, or while Ctrl is held), and C copies the colour under the pointer.
//!
//! Element mode offers the box under the pointer (a field, a panel, a side bar…), and while Ctrl is
//! held also the small ones (text, buttons, rows). The wheel or the up and down arrows go to the
//! box around it and back, and dragging draws a rectangle. The boxes
//! come from accessibility and from the pixels of the frozen screen, both looked for in the
//! background, so the overlay never waits for them.
//!
//! Recordings are selected in the same ways. Only the area is picked then, so full screen
//! means one monitor, and a freeform area is reported as its outline.

mod glyphs;
mod strings;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::zeroed;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use kirie_capture::{
    boxes, capture, elements, monitors, pointer_over, virtual_screen, visible_windows, window_at, Pointer, WindowInfo,
};
use kirie_core::aspect::{self, Aspect};
use kirie_core::i18n::t;
use kirie_core::icons::{self, Icon};
use kirie_core::raster::{dim, polygon_mask, Mask};
use kirie_core::settings::DELAYS;
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::Palette;
use kirie_core::ui::{button_bg, show_menu, MenuItem};
use kirie_core::win::{
    create_window, dp, dpf, draw_pixels, force_foreground, wheel_delta, x_lparam, y_lparam, WindowProc, WindowSpec,
};
use kirie_core::{clipboard, Canvas, Color, Image, Rect, SnipMode};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateRectRgn, DeleteObject, EndPaint, GetRegionData, GetUpdateRgn, InvalidateRect, PAINTSTRUCT,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_C, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_R, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, IsWindow, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, SetCursor, SetTimer, ShowWindow, TranslateMessage, HCURSOR, HTCLIENT, IDC_ARROW, IDC_CROSS, MSG,
    SW_HIDE, SW_SHOW, WM_APP, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NULL, WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

/// Brightness kept outside the selection (out of 255).
const DIM: u32 = 118;
/// The background search for boxes has news in [`Overlay::found`].
const WM_FOUND: u32 = WM_APP + 1;
/// In element mode, how far the mouse goes with the button down before it draws a rectangle.
const DRAG_START: i32 = 4;
const TIMER_TOOLTIP: usize = 1;
const TIMER_COPIED: usize = 2;
/// How long the magnifier says that the colour was copied.
const COPIED_MS: u32 = 1_500;
/// Source pixels across the magnifier (odd, so one sits in the middle).
const LOUPE_CELLS: i32 = 15;

const K_ESCAPE: u32 = VK_ESCAPE as u32;
const K_LEFT: u32 = VK_LEFT as u32;
const K_RIGHT: u32 = VK_RIGHT as u32;
const K_UP: u32 = VK_UP as u32;
const K_DOWN: u32 = VK_DOWN as u32;
const K_RETURN: u32 = VK_RETURN as u32;
const K_SPACE: u32 = VK_SPACE as u32;
const K_TAB: u32 = VK_TAB as u32;
const K_SHIFT: u32 = VK_SHIFT as u32;
const K_CONTROL: u32 = VK_CONTROL as u32;
const K_C: u32 = VK_C as u32;
const K_R: u32 = VK_R as u32;

/// How areas are selected, for snips and for recordings. The overlay starts with these and gives
/// back what the user left, to be remembered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choices {
    pub mode: SnipMode,
    pub aspect: Aspect,
    pub record_mode: SnipMode,
    pub record_aspect: Aspect,
}

pub struct Options {
    pub choices: Choices,
    pub delay: u32,
    pub palette: Palette,
    pub show_delay: bool,
    /// Start with the snip / recording switch on recording (there is no delay then). The user can
    /// still switch either way from the toolbar.
    pub record: bool,
    /// Paste the mouse pointer, where it is now, onto the captured image.
    pub pointer: bool,
    /// Always show the magnifier next to the mouse while selecting a rectangle. When off it
    /// still appears while Ctrl is held.
    pub magnifier: bool,
}

pub enum Outcome {
    Cancelled,
    Captured {
        image: Image,
        mode: SnipMode,
        rect: Rect,
    },
    Delay {
        secs: u32,
    },
    /// A region to record.
    Record {
        /// Screen coordinates.
        rect: Rect,
        /// Outline of a freeform area, as fractions of `rect`. Empty when all of it is recorded.
        shape: Vec<(f32, f32)>,
        /// Proportion the rectangle was locked to.
        aspect: Aspect,
        /// The window that was picked.
        window: Option<isize>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Photo,
    Video,
    Mode(SnipMode),
    Aspect,
    Delay,
    Close,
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

pub fn mode_label(m: SnipMode) -> &'static str {
    let s = t();
    match m {
        SnipMode::Rect => s.mode_rect,
        SnipMode::Window => s.mode_window,
        SnipMode::Element => s.mode_element,
        SnipMode::Full => s.mode_full,
        SnipMode::Freeform => s.mode_free,
    }
}

pub fn delay_label(d: u32) -> &'static str {
    let s = t();
    match d {
        3 => s.delay_3,
        5 => s.delay_5,
        10 => s.delay_10,
        _ => s.no_delay,
    }
}

fn btn_label(b: Btn) -> &'static str {
    match b {
        Btn::Photo => strings::s().photo,
        Btn::Video => strings::s().video,
        Btn::Mode(SnipMode::Element) => strings::s().element,
        Btn::Mode(m) => mode_label(m),
        Btn::Aspect => strings::s().aspect,
        Btn::Delay => t().delay,
        Btn::Close => t().close,
    }
}

/// Geometry and labels of the magnifier (and the keyboard crosshair) for one paint.
struct LoupeView {
    x: i32,
    y: i32,
    /// Selecting by keyboard: full-length crosshair and the first corner.
    keyboard: bool,
    anchor: Option<(i32, i32)>,
    loupe: Rect,
    label: Rect,
    line1: String,
    line2: String,
    /// Width of `line2`, needed to centre it together with the colour sample.
    line2_w: i32,
    /// Colour sample drawn before `line2`.
    swatch: Option<Color>,
}

impl LoupeView {
    /// Everything the magnifier paints next to the pointer (not the crosshair).
    fn bounds(&self) -> Rect {
        self.loupe.inflate(4).union(&self.label.inflate(2))
    }
}

fn key_down(vk: u32) -> bool {
    unsafe { GetKeyState(vk as i32) < 0 }
}

fn dim_row(dst: &mut [u32], src: &[u32]) {
    for (d, s) in dst.iter_mut().zip(src) {
        *d = dim(*s, DIM);
    }
}

/// The part of every rectangle inside `client`, in the same order, without those that hardly show.
fn clip_targets(targets: impl IntoIterator<Item = WindowInfo>, client: Rect) -> Vec<WindowInfo> {
    let clipped = targets.into_iter().map(|w| WindowInfo { hwnd: w.hwnd, rect: w.rect.intersect(&client) });
    clipped.filter(|w| w.rect.w >= 2 && w.rect.h >= 2).collect()
}

/// `pts` as fractions of `bbox`.
fn outline_in(pts: &[(f32, f32)], bbox: Rect) -> Vec<(f32, f32)> {
    let (w, h) = (bbox.w.max(1) as f32, bbox.h.max(1) as f32);
    let part = |v: f32, from: i32, size: f32| ((v - from as f32) / size).clamp(0.0, 1.0);
    pts.iter().map(|&(x, y)| (part(x, bbox.x, w), part(y, bbox.y, h))).collect()
}

/// Areas to repaint when the selection goes from `old` to `new`: all of both, `pad` pixels of
/// border included, except the part that stays selected.
fn changed_areas(old: Rect, new: Rect, pad: i32) -> Vec<Rect> {
    let u = old.union(&new);
    if u.is_empty() {
        return Vec::new();
    }
    let u = u.inflate(pad);
    // One pixel of margin for the anti-aliased border.
    let keep = old.intersect(&new).inflate(-1);
    if keep.is_empty() {
        return vec![u];
    }
    let mut out = vec![
        Rect::from_ltrb(u.x, u.y, u.right(), keep.y),
        Rect::from_ltrb(u.x, keep.bottom(), u.right(), u.bottom()),
        Rect::from_ltrb(u.x, keep.y, keep.x, keep.bottom()),
        Rect::from_ltrb(keep.right(), keep.y, u.right(), keep.bottom()),
    ];
    out.retain(|r| !r.is_empty());
    out
}

/// The separate rectangles waiting to be painted. `BeginPaint` only gives their bounding box,
/// which is nearly the whole screen while a corner of a large selection moves. Empty when they
/// are unknown or too many to be worth it.
fn update_areas(hwnd: HWND) -> Vec<Rect> {
    const MAX_RECTS: usize = 64;
    // RGNDATA: a header of 8 words (its own size first, the rectangle count third), then the
    // rectangles as left, top, right, bottom.
    let mut buf = [0i32; 8 + 4 * MAX_RECTS];
    let got = unsafe {
        let rgn = CreateRectRgn(0, 0, 0, 0);
        if rgn.is_null() {
            return Vec::new();
        }
        GetUpdateRgn(hwnd, rgn, 0);
        let got = GetRegionData(rgn, std::mem::size_of_val(&buf) as u32, buf.as_mut_ptr().cast());
        DeleteObject(rgn);
        got
    };
    if got == 0 {
        return Vec::new();
    }
    let first = buf[0].max(0) as usize / 4;
    let count = (buf[2].max(0) as usize).min(MAX_RECTS);
    let Some(rects) = buf.get(first..first + 4 * count) else { return Vec::new() };
    rects.chunks_exact(4).map(|r| Rect::from_ltrb(r[0], r[1], r[2], r[3])).collect()
}

struct Overlay {
    shot: Arc<Image>,
    /// The pointer to paste onto the final image, when screenshots include it.
    pointer: Option<Pointer>,
    origin: (i32, i32),
    windows: Vec<WindowInfo>,
    /// The monitors, to pick one for a recording in full screen mode (`hwnd` is 0).
    screens: Vec<WindowInfo>,
    mode: SnipMode,
    /// Proportion the rectangle is locked to.
    aspect: Aspect,
    /// Recording instead of snipping.
    record: bool,
    /// What was chosen for snips and for recordings; `mode` and `aspect` hold the live values of
    /// the side in use (see [`Overlay::keep_choices`]).
    choices: Choices,
    delay: u32,
    show_delay: bool,
    pal: Palette,
    dpi: u32,
    // Selection state (client coordinates).
    dragging: bool,
    anchor: (i32, i32),
    sel: Rect,
    free: Vec<(f32, f32)>,
    /// Window, part of one, or monitor that a click would pick.
    hover_win: Option<WindowInfo>,
    // Element mode.
    /// Parts of every window by its handle, and under 0 the boxes seen in the pixels.
    parts: HashMap<isize, Vec<Rect>>,
    /// Where the search leaves them. `None` until element mode is first used.
    found: Option<Receiver<(isize, Vec<Rect>)>>,
    /// Box chosen with the wheel; it stays while the pointer is inside.
    chosen: Option<Rect>,
    /// Where the button went down, until it is a click or a drag.
    pressed: Option<(i32, i32)>,
    // Toolbar.
    tb_mon: Rect,
    tb_rect: Rect,
    tb_buf: Vec<u32>,
    buttons: Vec<(Btn, Rect)>,
    tb_hover: Option<Btn>,
    tb_pressed: Option<Btn>,
    tip: Option<(Btn, Rect)>,
    over_toolbar: bool,
    text: TextRenderer,
    scratch: Vec<u32>,
    cur_cross: HCURSOR,
    cur_arrow: HCURSOR,
    // Keyboard selection.
    /// Monitors in client coordinates (to keep the magnifier on screen).
    mons: Vec<Rect>,
    last_mouse: (i32, i32),
    /// Crosshair position (a pixel corner, client coordinates) while selecting by keyboard.
    kb: Option<(i32, i32)>,
    kb_anchor: Option<(i32, i32)>,
    kb_win: Option<usize>,
    /// Pixels of the magnifier.
    loupe: Vec<u32>,
    // Magnifier next to the mouse.
    magnifier: bool,
    /// Ctrl is held: show the magnifier even when the setting is off, and every box in element mode.
    ctrl: bool,
    /// Where it was painted last.
    loupe_area: Option<Rect>,
    /// Colour copied a moment ago.
    copied: Option<Color>,
    result: Rc<RefCell<Option<(Outcome, Choices)>>>,
    done: Rc<Cell<bool>>,
    /// Toolbar button whose menu has to open.
    menu_request: Rc<Cell<Option<Btn>>>,
}

/// Captures the screen and lets the user choose what to keep. Also returns how areas were being
/// selected when the overlay closed.
pub fn select(opts: &Options) -> (Outcome, Choices) {
    let vs = virtual_screen();
    let windows = visible_windows();
    let choices = opts.choices;
    let (mode, aspect) =
        if opts.record { (choices.record_mode, choices.record_aspect) } else { (choices.mode, choices.aspect) };
    let Some(shot) = capture(vs) else {
        return (Outcome::Cancelled, choices);
    };
    let pointer = if opts.pointer { pointer_over(&shot, (vs.x, vs.y)) } else { None };
    if mode == SnipMode::Full && !opts.record {
        let mut image = shot;
        if let Some(p) = &pointer {
            p.paste(&mut image, (vs.x, vs.y));
        }
        return (Outcome::Captured { image, mode: SnipMode::Full, rect: vs }, choices);
    }

    // Toolbar goes on the monitor under the cursor.
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    let mons = monitors();
    let mon = mons.iter().find(|m| m.rect.contains(pt.x, pt.y)).or_else(|| mons.first()).copied();
    let (mon_rect, dpi) = match mon {
        Some(m) => (m.rect, m.dpi),
        None => (vs, 96),
    };

    let result = Rc::new(RefCell::new(None));
    let done = Rc::new(Cell::new(false));
    let menu_request = Rc::new(Cell::new(None));
    let origin = (vs.x, vs.y);
    let client = Rect::new(0, 0, vs.w, vs.h);
    let to_client = |hwnd: isize, r: Rect| WindowInfo { hwnd, rect: r.offset(-origin.0, -origin.1) };
    let windows = clip_targets(windows.into_iter().map(|w| to_client(w.hwnd, w.rect)), client);
    let mons_client: Vec<Rect> = mons.iter().map(|m| m.rect.offset(-origin.0, -origin.1)).collect();
    let screens = clip_targets(mons.iter().map(|m| to_client(0, m.rect)), client);
    let mut ov = Overlay {
        shot: Arc::new(shot),
        pointer,
        origin,
        windows,
        screens,
        mode,
        aspect,
        record: opts.record,
        choices,
        delay: opts.delay,
        show_delay: opts.show_delay,
        pal: opts.palette,
        dpi,
        dragging: false,
        anchor: (0, 0),
        sel: Rect::default(),
        free: Vec::new(),
        hover_win: None,
        parts: HashMap::new(),
        found: None,
        chosen: None,
        pressed: None,
        tb_mon: mon_rect.offset(-origin.0, -origin.1),
        tb_rect: Rect::default(),
        tb_buf: Vec::new(),
        buttons: Vec::new(),
        tb_hover: None,
        tb_pressed: None,
        tip: None,
        over_toolbar: false,
        text: TextRenderer::new(),
        scratch: Vec::new(),
        cur_cross: unsafe { LoadCursorW(null_mut(), IDC_CROSS) },
        cur_arrow: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        mons: mons_client,
        last_mouse: (pt.x - origin.0, pt.y - origin.1),
        kb: None,
        kb_anchor: None,
        kb_win: None,
        loupe: Vec::new(),
        magnifier: opts.magnifier,
        ctrl: false,
        loupe_area: None,
        copied: None,
        result: result.clone(),
        done: done.clone(),
        menu_request: menu_request.clone(),
    };
    ov.layout_toolbar();
    ov.render_toolbar();
    ov.over_toolbar = ov.on_toolbar(ov.last_mouse.0, ov.last_mouse.1);
    ov.point_at_screen();
    ov.sync_loupe();

    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.Overlay",
            title: "Kirie",
            style: WS_POPUP,
            ex_style: WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            rect: vs,
            parent: null_mut(),
            cursor: IDC_CROSS,
            icon: null_mut(),
            class_style: 0,
        },
        ov,
    );
    if hwnd.is_null() {
        return (Outcome::Cancelled, choices);
    }
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        if let Some(o) = kirie_core::win::handler::<Overlay>(hwnd) {
            o.find_parts(hwnd);
        }
    }
    force_foreground(hwnd);
    unsafe {
        let mut msg: MSG = zeroed();
        while !done.get() {
            let r = GetMessageW(&mut msg, null_mut(), 0, 0);
            if r == 0 {
                PostQuitMessage(msg.wParam as i32);
                break;
            }
            if r == -1 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if let Some(b) = menu_request.take() {
                let args = kirie_core::win::handler::<Overlay>(hwnd).map(|o| (o.menu_args(b), o.pal, o.dpi));
                if let Some(((anchor, items), pal, dpi)) = args {
                    let chosen = show_menu(hwnd, anchor, items, pal, dpi);
                    force_foreground(hwnd);
                    if let (Some(id), Some(o)) = (chosen, kirie_core::win::handler::<Overlay>(hwnd)) {
                        o.menu_chosen(hwnd, b, id);
                    }
                }
            }
        }
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
    }
    let out = result.borrow_mut().take();
    out.unwrap_or((Outcome::Cancelled, choices))
}

impl Overlay {
    fn client(&self) -> Rect {
        Rect::new(0, 0, self.shot.width as i32, self.shot.height as i32)
    }

    /// Pill toolbar: `[snip | record]  modes  proportion, delay  close`, 32 px buttons.
    fn layout_toolbar(&mut self) {
        let d = self.dpi;
        let mon = self.tb_mon;
        let btn = dp(32.0, d);
        let gap = dp(4.0, d);
        let pad = dp(9.0, d);
        let sep = dp(17.0, d);
        let margin = dp(16.0, d);
        let mut items: Vec<Option<Btn>> = vec![Some(Btn::Photo), Some(Btn::Video), None];
        items.extend(SnipMode::ALL.iter().map(|m| Some(Btn::Mode(*m))));
        items.push(None);
        items.push(Some(Btn::Aspect));
        if self.show_delay && !self.record {
            items.push(Some(Btn::Delay));
        }
        items.push(None);
        items.push(Some(Btn::Close));
        // Relative positions first; a separator replaces the gap around it.
        let mut x = 0;
        let mut rel = Vec::new();
        for it in items {
            match it {
                Some(b) => {
                    rel.push((b, x));
                    x += btn + gap;
                }
                None => x += sep - gap,
            }
        }
        let inner_w = x - gap;
        let pill_w = inner_w + pad * 2;
        let pill_h = btn + pad * 2;
        let pill_x = mon.x + (mon.w - pill_w) / 2;
        let pill_y = mon.y + dp(12.0, d);
        self.tb_rect = Rect::new(pill_x - margin, pill_y - margin, pill_w + margin * 2, pill_h + margin * 2);
        self.buttons =
            rel.into_iter().map(|(b, rx)| (b, Rect::new(pill_x + pad + rx, pill_y + pad, btn, btn))).collect();
    }

    /// Flips the snip / recording switch.
    fn set_record(&mut self, hwnd: HWND, on: bool) {
        if on == self.record {
            return;
        }
        self.keep_choices();
        self.record = on;
        let c = self.choices;
        (self.mode, self.aspect) = if on { (c.record_mode, c.record_aspect) } else { (c.mode, c.aspect) };
        self.reset_selection();
        self.point_at_screen();
        self.find_parts(hwnd);
        self.tip = None;
        self.tb_hover = None;
        self.layout_toolbar();
        self.render_toolbar();
        self.invalidate_all(hwnd);
    }

    /// Notes down the live mode and proportion for the side in use.
    fn keep_choices(&mut self) {
        let c = &mut self.choices;
        if self.record {
            (c.record_mode, c.record_aspect) = (self.mode, self.aspect);
        } else {
            (c.mode, c.aspect) = (self.mode, self.aspect);
        }
    }

    /// A click picks what is under the pointer: a window, or a monitor to record.
    fn picks(&self) -> bool {
        matches!(self.mode, SnipMode::Window | SnipMode::Element) || (self.mode == SnipMode::Full && self.record)
    }

    /// A rectangle is being dragged.
    fn drawing(&self) -> bool {
        self.dragging && matches!(self.mode, SnipMode::Rect | SnipMode::Element)
    }

    /// Element mode: starts looking for boxes, the first time.
    fn find_parts(&mut self, hwnd: HWND) {
        if self.mode != SnipMode::Element {
            return;
        }
        self.point_at_part(hwnd);
        if self.found.is_some() {
            return;
        }
        let (tx, rx) = channel();
        self.found = Some(rx);
        let to = hwnd as isize;
        // Fails once the overlay is gone, which ends the search.
        let send = move |window: isize, parts: Vec<Rect>| {
            let ok = tx.send((window, parts)).is_ok();
            unsafe { PostMessageW(to as HWND, WM_FOUND, 0, 0) };
            ok
        };
        let (shot, seen) = (self.shot.clone(), send.clone());
        let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| {
            // Without the thread there are fewer boxes to pick, nothing worse.
            let _ = std::thread::Builder::new().name(name.into()).spawn(f);
        };
        spawn(
            "kirie-boxes",
            Box::new(move || {
                seen(0, boxes::find(&shot));
            }),
        );
        let (windows, at, o) = (self.windows.clone(), self.last_mouse, self.origin);
        let back = move |r: Rect| r.offset(-o.0, -o.1);
        let on_screen: Vec<WindowInfo> =
            windows.iter().map(|w| WindowInfo { hwnd: w.hwnd, rect: w.rect.offset(o.0, o.1) }).collect();
        spawn(
            "kirie-elements",
            Box::new(move || {
                elements::scan(&on_screen, (at.0 + o.0, at.1 + o.1), |w, parts| {
                    send(w, parts.into_iter().map(back).collect())
                })
            }),
        );
    }

    /// Takes in what the search found so far.
    fn parts_found(&mut self, hwnd: HWND) {
        self.parts.extend(self.found.iter().flat_map(|f| f.try_iter()));
        if self.mode == SnipMode::Element && !self.dragging && self.kb_win.is_none() {
            self.point_at_part(hwnd);
        }
    }

    /// The boxes under the mouse from the smallest to the whole window, with its handle. Without
    /// Ctrl only the main ones that can be seen: accessibility adds plenty that cannot.
    fn parts_at(&self) -> (isize, Vec<Rect>) {
        let (x, y) = self.last_mouse;
        let Some(w) = window_at(&self.windows, x, y) else { return (0, Vec::new()) };
        let sources: &[isize] = if self.ctrl { &[w.hwnd, 0] } else { &[0] };
        let known = sources.iter().filter_map(|k| self.parts.get(k)).flatten().copied();
        let mut parts = elements::nested(w.rect, known, (x, y));
        if !self.ctrl {
            parts.retain(|r| *r == w.rect || elements::is_main(r, self.dpi as f32 / 96.0));
        }
        (w.hwnd, parts)
    }

    /// Highlights the box under the mouse: the smallest, or the one chosen with the wheel.
    fn point_at_part(&mut self, hwnd: HWND) {
        if self.over_toolbar {
            return;
        }
        let (x, y) = self.last_mouse;
        self.chosen = self.chosen.filter(|c| c.contains(x, y));
        let (window, parts) = self.parts_at();
        let rect = self.chosen.or(parts.first().copied());
        self.set_target(hwnd, rect.map(|rect| WindowInfo { hwnd: window, rect }));
    }

    /// Goes to the box around the highlighted one, or back to a smaller one.
    fn resize_part(&mut self, hwnd: HWND, bigger: bool) {
        if self.mode != SnipMode::Element || self.dragging || self.over_toolbar {
            return;
        }
        let area = |r: Rect| r.w as i64 * r.h as i64;
        let now = self.hover_win.map_or(0, |w| area(w.rect));
        let (_, parts) = self.parts_at();
        let next =
            if bigger { parts.iter().find(|r| area(**r) > now) } else { parts.iter().rev().find(|r| area(**r) < now) };
        if let Some(r) = next {
            self.chosen = Some(*r);
            self.kb_win = None;
            self.point_at_part(hwnd);
        }
    }

    /// What can be picked, topmost first.
    fn targets(&self) -> &[WindowInfo] {
        if self.mode == SnipMode::Full {
            &self.screens
        } else {
            &self.windows
        }
    }

    /// When picking a monitor, starts with the one under the pointer.
    fn point_at_screen(&mut self) {
        if self.mode == SnipMode::Full && self.record {
            self.hover_win = window_at(&self.screens, self.last_mouse.0, self.last_mouse.1);
        }
    }

    fn render_toolbar(&mut self) {
        let r = self.tb_rect;
        self.tb_buf.clear();
        self.tb_buf.resize((r.w * r.h).max(0) as usize, 0);
        let d = self.dpi;
        let margin = dp(16.0, d) as f32;
        let pal = self.pal;
        let mut c = Canvas::with_origin(&mut self.tb_buf, r.w, r.h, r.x, r.y);
        let (px, py) = (r.x as f32 + margin, r.y as f32 + margin);
        let (pw, ph) = (r.w as f32 - 2.0 * margin, r.h as f32 - 2.0 * margin);
        let rad = dpf(8.0, d);
        c.shadow(px, py + dpf(2.0, d), pw, ph, rad, margin * 0.9, 70);
        c.fill_round_rect(px, py, pw, ph, rad, pal.flyout);
        c.stroke_round_rect(px, py, pw, ph, rad, 1.0, pal.flyout_border);
        // Separators.
        let mut prev: Option<Rect> = None;
        for (_, br) in &self.buttons {
            if let Some(p) = prev {
                if br.x > p.right() + dp(8.0, d) {
                    let sx = (p.right() + br.x) / 2;
                    c.fill_rect(Rect::new(sx, br.y + dp(10.0, d), 1, br.h - dp(20.0, d)), pal.divider);
                }
            }
            prev = Some(*br);
        }
        for (b, br) in &self.buttons {
            let selected = match b {
                Btn::Photo => !self.record,
                Btn::Video => self.record,
                Btn::Mode(m) => *m == self.mode,
                _ => false,
            };
            let hover = self.tb_hover == Some(*b);
            let pressed = hover && self.tb_pressed == Some(*b);
            button_bg(&mut c, *br, &pal, hover, pressed, selected, dpf(4.0, d));
            let icon = match b {
                Btn::Photo => {
                    glyphs::camera(&mut c, *br, dpf(16.0, d), pal.text);
                    None
                }
                Btn::Video => {
                    glyphs::video(&mut c, *br, dpf(16.0, d), pal.text);
                    None
                }
                Btn::Mode(m) => Some(mode_icon(*m)),
                Btn::Aspect if self.aspect == Aspect::Free => Some(Icon::Aspect),
                Btn::Aspect => {
                    // The proportion itself; it only counts for the rectangle.
                    let col = if self.mode == SnipMode::Rect { pal.accent } else { pal.text_secondary };
                    self.text.draw(&mut c, self.aspect.key(), *br, dp(11.0, d), SEMIBOLD, col, Align::Center);
                    None
                }
                Btn::Delay => Some(Icon::Clock),
                Btn::Close => Some(Icon::Close),
            };
            if let Some(icon) = icon {
                let col = if selected { pal.accent } else { pal.text };
                icons::draw_centered(&mut c, icon, *br, dpf(16.0, d), col);
            }
            if *b == Btn::Delay && self.delay > 0 {
                // Small badge with the delay in seconds.
                let label = self.delay.to_string();
                let bw = dp(14.0, d);
                let badge = Rect::new(br.right() - bw - dp(3.0, d), br.y + dp(3.0, d), bw, bw);
                c.fill_round_rect(badge.x as f32, badge.y as f32, bw as f32, bw as f32, bw as f32 / 2.0, pal.accent);
                self.text.draw(&mut c, &label, badge, dp(10.0, d), NORMAL, pal.on_accent, Align::Center);
            }
            if selected {
                let bw = dpf(12.0, d);
                let bx = br.x as f32 + (br.w as f32 - bw) / 2.0;
                c.fill_round_rect(bx, br.bottom() as f32 - dpf(4.0, d), bw, dpf(3.0, d), dpf(1.5, d), pal.accent);
            }
        }
    }

    fn hit_toolbar(&self, x: i32, y: i32) -> Option<Btn> {
        if self.dragging {
            return None;
        }
        self.buttons.iter().find(|(_, r)| r.contains(x, y)).map(|(b, _)| *b)
    }

    fn on_toolbar(&self, x: i32, y: i32) -> bool {
        if self.dragging {
            return false;
        }
        let m = dp(16.0, self.dpi);
        self.tb_rect.inflate(-m).contains(x, y)
    }

    fn tip_rect(&mut self, b: Btn) -> Rect {
        let br = self.buttons.iter().find(|(x, _)| *x == b).map(|(_, r)| *r).unwrap_or_default();
        let fs = dp(12.0, self.dpi);
        let (tw, _) = self.text.measure(btn_label(b), fs, NORMAL);
        let w = tw + dp(16.0, self.dpi);
        let h = dp(28.0, self.dpi);
        let y = self.tb_rect.bottom() - dp(10.0, self.dpi);
        Rect::new(br.x + br.w / 2 - w / 2, y, w, h)
    }

    /// Bright (un-dimmed) area for the current state.
    fn highlight(&self) -> Option<Rect> {
        match self.mode {
            SnipMode::Rect | SnipMode::Element if !self.sel.is_empty() => Some(self.sel),
            _ if self.picks() => self.hover_win.map(|w| w.rect),
            _ => None,
        }
    }

    fn border_width(&self) -> i32 {
        dp(1.0, self.dpi).max(1)
    }

    fn invalidate(&self, hwnd: HWND, r: Rect) {
        let r = r.intersect(&self.client());
        if r.is_empty() {
            return;
        }
        let rc = kirie_core::win::rect_to_win(r);
        unsafe {
            InvalidateRect(hwnd, &rc, 0);
        }
    }

    fn invalidate_all(&self, hwnd: HWND) {
        unsafe {
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }

    fn compose(&mut self, r: Rect, view: Option<&LoupeView>) {
        let n = (r.w * r.h) as usize;
        if self.scratch.len() < n {
            self.scratch.resize(n, 0);
        }
        let hl = self.highlight();
        let sw = self.shot.width as usize;
        for y in r.y..r.bottom() {
            let src = &self.shot.pixels[y as usize * sw + r.x as usize..y as usize * sw + r.right() as usize];
            let dst = &mut self.scratch[((y - r.y) * r.w) as usize..((y - r.y + 1) * r.w) as usize];
            match hl {
                Some(h) if y >= h.y && y < h.bottom() => {
                    let a = (h.x - r.x).clamp(0, r.w) as usize;
                    let b = (h.right() - r.x).clamp(a as i32, r.w) as usize;
                    dim_row(&mut dst[..a], &src[..a]);
                    dst[a..b].copy_from_slice(&src[a..b]);
                    dim_row(&mut dst[b..], &src[b..]);
                }
                _ => dim_row(dst, src),
            }
        }
        let bw = self.border_width();
        let pal = self.pal;
        let client = self.client();
        let d = self.dpi;
        let mut c = Canvas::with_origin(&mut self.scratch[..n], r.w, r.h, r.x, r.y);
        if let Some(h) = hl {
            let o = h.inflate(bw);
            c.stroke_round_rect(o.x as f32, o.y as f32, o.w as f32, o.h as f32, 0.0, bw as f32, Color::WHITE);
        }
        if self.mode == SnipMode::Freeform && self.free.len() > 1 {
            let mut m = Mask::new(r);
            m.polyline(&self.free, dpf(1.0, self.dpi).max(1.0), false);
            c.blend_mask(&m, Color::WHITE);
        }
        if let Some(k) = view.filter(|k| k.keyboard) {
            // Full-length crosshair with a dark halo so it shows on any background.
            let halo = Color::argb(0x90, 0, 0, 0);
            c.fill_rect(Rect::new(k.x - 1, client.y, 3, client.h), halo);
            c.fill_rect(Rect::new(client.x, k.y - 1, client.w, 3), halo);
            c.fill_rect(Rect::new(k.x, client.y, 1, client.h), Color::WHITE);
            c.fill_rect(Rect::new(client.x, k.y, client.w, 1), Color::WHITE);
            if let Some((ax, ay)) = k.anchor {
                let rad = dpf(4.0, d);
                c.fill_circle(ax as f32, ay as f32, rad, pal.accent);
                c.stroke_circle(ax as f32, ay as f32, rad, 1.0, Color::WHITE);
            }
        }
        if let Some(k) = view.filter(|k| !k.bounds().intersect(&r).is_empty()) {
            // Magnifier.
            let l = k.loupe;
            if self.loupe.len() == (l.w * l.h) as usize {
                c.copy_from(&self.loupe, l.w, l.h, l.x, l.y);
            }
            let (fx, fy, fw, fh) = (l.x as f32 - 2.0, l.y as f32 - 2.0, l.w as f32 + 4.0, l.h as f32 + 4.0);
            c.stroke_round_rect(fx, fy, fw, fh, 0.0, 2.0, pal.accent);
            // Position / size, then what Enter does next or the colour.
            let lb = k.label;
            let rad = dpf(4.0, d);
            c.fill_round_rect(lb.x as f32, lb.y as f32, lb.w as f32, lb.h as f32, rad, pal.flyout);
            c.stroke_round_rect(lb.x as f32, lb.y as f32, lb.w as f32, lb.h as f32, rad, 1.0, pal.flyout_border);
            let lh = dp(20.0, d);
            let top = lb.y + dp(4.0, d);
            let r1 = Rect::new(lb.x, top, lb.w, lh);
            let mut r2 = Rect::new(lb.x, top + lh, lb.w, lh);
            self.text.draw(&mut c, &k.line1, r1, dp(13.0, d), SEMIBOLD, pal.text, Align::Center);
            if let Some(col) = k.swatch {
                let (sz, gap) = (dp(12.0, d), dp(6.0, d));
                let sx = lb.x + (lb.w - sz - gap - k.line2_w) / 2;
                let sy = r2.y + (lh - sz) / 2;
                let (fx, fy, fs) = (sx as f32, sy as f32, sz as f32);
                c.fill_round_rect(fx, fy, fs, fs, dpf(2.0, d), col);
                c.stroke_round_rect(fx, fy, fs, fs, dpf(2.0, d), 1.0, pal.control_border);
                r2 = Rect::new(r2.x + sz + gap, r2.y, r2.w - sz - gap, r2.h);
            }
            self.text.draw(&mut c, &k.line2, r2, dp(12.0, d), NORMAL, pal.text_secondary, Align::Center);
        }
        if !self.dragging {
            c.blit(&self.tb_buf, self.tb_rect.w, self.tb_rect.h, self.tb_rect.x, self.tb_rect.y);
            if let Some((b, tr)) = self.tip {
                let rad = dpf(4.0, self.dpi);
                c.fill_round_rect(tr.x as f32, tr.y as f32, tr.w as f32, tr.h as f32, rad, pal.flyout);
                c.stroke_round_rect(tr.x as f32, tr.y as f32, tr.w as f32, tr.h as f32, rad, 1.0, pal.flyout_border);
                self.text.draw(&mut c, btn_label(b), tr, dp(12.0, self.dpi), NORMAL, pal.text, Align::Center);
            }
        }
    }

    fn paint(&mut self, hwnd: HWND) {
        unsafe {
            // Asked before `BeginPaint`, which marks everything as painted.
            let mut areas = update_areas(hwnd);
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let all = kirie_core::win::rect_from_win(&ps.rcPaint).intersect(&self.client());
            if areas.is_empty() {
                areas.push(all);
            }
            let view = self.kb_view().or_else(|| self.mouse_view());
            // Compose in horizontal bands to keep the scratch buffer small.
            let band = 96;
            for r in areas.iter().map(|a| a.intersect(&all)) {
                let mut y = r.y;
                while y < r.bottom() {
                    let h = band.min(r.bottom() - y);
                    let br = Rect::new(r.x, y, r.w, h);
                    self.compose(br, view.as_ref());
                    draw_pixels(hdc, br.x, br.y, &self.scratch[..(br.w * br.h) as usize], br.w, br.h);
                    y += h;
                }
            }
            EndPaint(hwnd, &ps);
        }
    }

    fn finish(&mut self, hwnd: HWND, outcome: Outcome) {
        self.keep_choices();
        *self.result.borrow_mut() = Some((outcome, self.choices));
        self.done.set(true);
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
            PostMessageW(hwnd, WM_NULL, 0, 0);
        }
    }

    /// Adds the mouse pointer to `image`, the capture of screen area `rect`.
    fn paste_pointer(&self, image: &mut Image, rect: Rect) {
        if let Some(p) = &self.pointer {
            p.paste(image, (rect.x, rect.y));
        }
    }

    fn screen_rect(&self, r: Rect) -> Rect {
        r.offset(self.origin.0, self.origin.1)
    }

    fn finish_rect(&mut self, hwnd: HWND, r: Rect, window: Option<isize>) {
        let r = r.intersect(&self.client());
        if r.is_empty() {
            return;
        }
        let rect = self.screen_rect(r);
        if self.record {
            let drawn = matches!(self.mode, SnipMode::Rect | SnipMode::Element) && window.is_none();
            let aspect = if drawn { self.aspect } else { Aspect::Free };
            self.finish(hwnd, Outcome::Record { rect, shape: Vec::new(), aspect, window });
            return;
        }
        let mut image = self.shot.crop(r);
        self.paste_pointer(&mut image, rect);
        self.finish(hwnd, Outcome::Captured { image, mode: self.mode, rect });
    }

    /// Takes the window or monitor under the pointer (or chosen with Tab), if any.
    fn finish_pick(&mut self, hwnd: HWND) {
        if let Some(w) = self.hover_win {
            self.finish_rect(hwnd, w.rect, (w.hwnd != 0).then_some(w.hwnd));
        }
    }

    fn finish_freeform(&mut self, hwnd: HWND) {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in &self.free {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let bbox = Rect::from_ltrb(x0.floor() as i32, y0.floor() as i32, x1.ceil() as i32, y1.ceil() as i32)
            .intersect(&self.client());
        if bbox.w < 2 || bbox.h < 2 {
            return;
        }
        if self.record {
            let (rect, shape) = (self.screen_rect(bbox), outline_in(&self.free, bbox));
            self.finish(hwnd, Outcome::Record { rect, shape, aspect: Aspect::Free, window: None });
            return;
        }
        let mask = polygon_mask(&self.free, bbox);
        let mut image = self.shot.crop(bbox);
        for (p, m) in image.pixels.iter_mut().zip(mask.data.iter()) {
            if *m == 0 {
                *p = 0;
            }
        }
        let rect = self.screen_rect(bbox);
        self.paste_pointer(&mut image, rect);
        self.finish(hwnd, Outcome::Captured { image, mode: SnipMode::Freeform, rect });
    }

    fn reset_selection(&mut self) {
        self.dragging = false;
        self.sel = Rect::default();
        self.free.clear();
        self.hover_win = None;
        self.chosen = None;
        self.pressed = None;
        self.kb = None;
        self.kb_anchor = None;
        self.kb_win = None;
    }

    // --- Keyboard selection ----------------------------------------------------------------

    fn loupe_zoom(&self) -> i32 {
        dp(8.0, self.dpi).max(4)
    }

    /// Where the crosshair appears first: at the pointer, or in the middle of the screen.
    fn kb_start(&self) -> (i32, i32) {
        let c = self.client();
        if c.contains(self.last_mouse.0, self.last_mouse.1) {
            self.last_mouse
        } else {
            c.center()
        }
    }

    fn set_kb(&mut self, hwnd: HWND, p: (i32, i32)) {
        let c = self.client();
        let p = (p.0.clamp(0, c.w), p.1.clamp(0, c.h));
        self.kb = Some(p);
        if let Some(a) = self.kb_anchor {
            self.sel = Rect::from_points(a.0, a.1, p.0, p.1);
        }
        self.tip = None;
        self.sync_loupe();
        self.invalidate_all(hwnd);
    }

    /// Leaves keyboard selection (the mouse took over).
    fn clear_kb(&mut self, hwnd: HWND) {
        if self.kb.is_none() && self.kb_win.is_none() {
            return;
        }
        self.kb = None;
        self.kb_anchor = None;
        self.kb_win = None;
        if !self.dragging {
            self.sel = Rect::default();
        }
        self.invalidate_all(hwnd);
    }

    /// The pixel the magnifier is centred on: under the crosshair, or under the mouse.
    fn loupe_point(&self) -> (i32, i32) {
        let c = self.client();
        let (x, y) = self.kb.unwrap_or(self.last_mouse);
        (x.clamp(0, (c.w - 1).max(0)), y.clamp(0, (c.h - 1).max(0)))
    }

    /// Fills the magnifier with the pixels around `(x, y)`.
    fn render_loupe(&mut self, (x, y): (i32, i32)) {
        let zoom = self.loupe_zoom();
        let size = zoom * LOUPE_CELLS;
        let half = LOUPE_CELLS / 2;
        let (sw, sh) = (self.shot.width as i32, self.shot.height as i32);
        self.loupe.clear();
        self.loupe.resize((size * size) as usize, 0);
        for ly in 0..size {
            let sy = y - half + ly / zoom;
            for lx in 0..size {
                let sx = x - half + lx / zoom;
                let p = if sx >= 0 && sy >= 0 && sx < sw && sy < sh {
                    self.shot.pixels[(sy * sw + sx) as usize]
                } else {
                    0xFF00_0000
                };
                self.loupe[(ly * size + lx) as usize] = p;
            }
        }
        // Outline the pixel right below/right of the crosshair point.
        let mut c = Canvas::new(&mut self.loupe, size, size);
        let o = (half * zoom) as f32;
        let z = zoom as f32;
        c.stroke_round_rect(o - 1.0, o - 1.0, z + 2.0, z + 2.0, 0.0, 1.0, Color::BLACK);
        c.stroke_round_rect(o, o, z, z, 0.0, 1.0, Color::WHITE);
    }

    /// Places the magnifier and its label next to `(x, y)`, on the same monitor.
    fn place_view(
        &mut self,
        (x, y): (i32, i32),
        keyboard: bool,
        line1: String,
        line2: String,
        swatch: Option<Color>,
    ) -> LoupeView {
        let d = self.dpi;
        let size = self.loupe_zoom() * LOUPE_CELLS;
        let gap = dp(24.0, d);
        let (w1, _) = self.text.measure(&line1, dp(13.0, d), SEMIBOLD);
        let (line2_w, _) = self.text.measure(&line2, dp(12.0, d), NORMAL);
        let w2 = line2_w + if swatch.is_some() { dp(18.0, d) } else { 0 };
        let total_w = w1.max(w2).max(size) + dp(16.0, d);
        let label_h = dp(48.0, d);
        let space = dp(6.0, d);
        let total_h = size + space + label_h;
        let client = self.client();
        let (px, py) = (x.min(client.w - 1), y.min(client.h - 1));
        let mon = self.mons.iter().find(|m| m.contains(px, py)).copied().unwrap_or(client);
        let mut bx = x + gap;
        if bx + total_w > mon.right() {
            bx = x - gap - total_w;
        }
        let mut by = y + gap;
        if by + total_h > mon.bottom() {
            by = y - gap - total_h;
        }
        let bx = bx.clamp(mon.x, (mon.right() - total_w).max(mon.x));
        let by = by.clamp(mon.y, (mon.bottom() - total_h).max(mon.y));
        LoupeView {
            x,
            y,
            keyboard,
            anchor: if keyboard { self.kb_anchor } else { None },
            loupe: Rect::new(bx + (total_w - size) / 2, by, size, size),
            label: Rect::new(bx, by + size + space, total_w, label_h),
            line1,
            line2,
            line2_w,
            swatch,
        }
    }

    fn kb_view(&mut self) -> Option<LoupeView> {
        let (x, y) = self.kb?;
        if self.mode != SnipMode::Rect {
            return None;
        }
        let (line1, hint) = match self.kb_anchor {
            Some(_) => (format!("{} \u{d7} {}", self.sel.w, self.sel.h), strings::s().kb_resize),
            None => (format!("{}, {}", x + self.origin.0, y + self.origin.1), strings::s().kb_first),
        };
        let line2 = match self.copied {
            Some(c) => strings::s().color_copied.replace("{0}", &c.to_hex_string()),
            None => hint.to_string(),
        };
        let swatch = self.copied;
        Some(self.place_view((x, y), true, line1, line2, swatch))
    }

    /// The magnifier next to the mouse: size while dragging, position before, and the colour
    /// under the pointer. `None` when it should not show.
    fn mouse_view(&mut self) -> Option<LoupeView> {
        if self.kb.is_some() {
            return None;
        }
        let wanted =
            (self.mode == SnipMode::Rect || self.drawing()) && (self.magnifier || self.ctrl) && !self.over_toolbar;
        if !wanted && self.copied.is_none() {
            return None;
        }
        let p = self.loupe_point();
        let color = self.color_at(p);
        let line1 = if self.drawing() {
            format!("{} \u{d7} {}", self.sel.w, self.sel.h)
        } else {
            format!("{}, {}", p.0 + self.origin.0, p.1 + self.origin.1)
        };
        let (line2, swatch) = match self.copied {
            Some(c) => (strings::s().color_copied.replace("{0}", &c.to_hex_string()), c),
            None => (format!("{} \u{b7} {}", color.to_hex_string(), strings::s().copy_color), color),
        };
        Some(self.place_view(p, false, line1, line2, Some(swatch)))
    }

    /// Colour of the frozen screen at a pixel inside it.
    fn color_at(&self, (x, y): (i32, i32)) -> Color {
        let i = y as usize * self.shot.width as usize + x as usize;
        Color(self.shot.pixels.get(i).copied().unwrap_or(0) | 0xFF00_0000)
    }

    /// Renders the magnifier for the current state. Returns where it was and where it goes now.
    fn sync_loupe(&mut self) -> [Option<Rect>; 2] {
        let area = self.mouse_view().map(|v| v.bounds());
        if area.is_some() || self.kb.is_some() {
            self.render_loupe(self.loupe_point());
        }
        [std::mem::replace(&mut self.loupe_area, area), area]
    }

    /// Moves, shows or hides the magnifier next to the mouse, repainting only what it covers.
    fn update_loupe(&mut self, hwnd: HWND) {
        for r in self.sync_loupe().into_iter().flatten() {
            self.invalidate(hwnd, r);
        }
    }

    /// Repaints the magnifier after its label changed.
    fn refresh_label(&mut self, hwnd: HWND) {
        self.update_loupe(hwnd);
        if self.kb.is_some() {
            self.invalidate_all(hwnd);
        }
    }

    /// Copies the colour under the crosshair or the mouse as `#RRGGBB`.
    fn copy_color(&mut self, hwnd: HWND) {
        let color = self.color_at(self.loupe_point());
        if clipboard::copy_text(hwnd, &color.to_hex_string()) {
            self.copied = Some(color);
            unsafe { SetTimer(hwnd, TIMER_COPIED, COPIED_MS, None) };
            self.refresh_label(hwnd);
        }
    }

    fn cycle_window(&mut self, hwnd: HWND, back: bool) {
        let n = self.targets().len();
        if n == 0 {
            return;
        }
        let i = match self.kb_win {
            None if back => n - 1,
            None => 0,
            Some(i) if back => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
        };
        self.kb_win = Some(i);
        let target = self.targets()[i];
        self.set_target(hwnd, Some(target));
    }

    /// Highlights what a click or Enter would pick.
    fn set_target(&mut self, hwnd: HWND, target: Option<WindowInfo>) {
        if target == self.hover_win {
            return;
        }
        let old = std::mem::replace(&mut self.hover_win, target);
        let bw = self.border_width() + 2;
        let area = |w: Option<WindowInfo>| w.map(|w| w.rect.inflate(bw)).unwrap_or_default();
        self.invalidate(hwnd, area(old).union(&area(target)));
    }

    /// Locks the rectangle to a proportion, switching to it from the other modes.
    fn set_aspect(&mut self, hwnd: HWND, a: Aspect) {
        self.aspect = a;
        if a != Aspect::Free && self.mode != SnipMode::Rect {
            self.set_mode(hwnd, SnipMode::Rect);
            return;
        }
        self.render_toolbar();
        self.invalidate(hwnd, self.tb_rect);
        self.drag_to(hwnd);
        if let (Some(p), Some(corner)) = (self.kb, self.kb_anchor) {
            let p = a.ratio().map_or(p, |r| aspect::corner(corner, p, r, self.client()));
            self.set_kb(hwnd, p);
        }
        self.update_loupe(hwnd);
    }

    fn set_mode(&mut self, hwnd: HWND, m: SnipMode) {
        self.mode = m;
        self.reset_selection();
        self.point_at_screen();
        self.find_parts(hwnd);
        self.render_toolbar();
        self.sync_loupe();
        self.invalidate_all(hwnd);
    }

    /// Where the arrow keys take the crosshair at `(x, y)`. With a locked proportion the side
    /// that moves decides the other one.
    fn kb_step(&self, (x, y): (i32, i32), (dx, dy): (i32, i32)) -> (i32, i32) {
        let to = (x + dx, y + dy);
        let (Some(a), Some(ratio)) = (self.kb_anchor, self.aspect.ratio()) else { return to };
        // One pixel keeps the direction of the side that follows without having a say in its size.
        let side = |from: i32, v: i32| if v < from { from - 1 } else { from + 1 };
        let to = if dx != 0 { (to.0, side(a.1, y)) } else { (side(a.0, x), to.1) };
        aspect::corner(a, to, ratio, self.client())
    }

    fn key(&mut self, hwnd: HWND, vk: u32) {
        if vk == K_ESCAPE {
            self.finish(hwnd, Outcome::Cancelled);
            return;
        }
        match vk {
            K_C => return self.copy_color(hwnd),
            K_R => return self.set_aspect(hwnd, self.aspect.next()),
            K_SHIFT | K_CONTROL => return self.modifier_changed(hwnd),
            _ => {}
        }
        if self.dragging {
            return;
        }
        let shift = key_down(K_SHIFT);
        match (self.mode, vk) {
            (SnipMode::Rect, K_LEFT | K_RIGHT | K_UP | K_DOWN) => {
                let step = if shift { dp(10.0, self.dpi).max(10) } else { 1 };
                let (dx, dy) = match vk {
                    K_LEFT => (-step, 0),
                    K_RIGHT => (step, 0),
                    K_UP => (0, -step),
                    _ => (0, step),
                };
                let from = self.kb.unwrap_or_else(|| self.kb_start());
                let to = self.kb_step(from, (dx, dy));
                self.set_kb(hwnd, to);
            }
            (SnipMode::Rect, K_RETURN | K_SPACE) => match (self.kb, self.kb_anchor) {
                (None, _) => {
                    let p = self.kb_start();
                    self.set_kb(hwnd, p);
                }
                (Some(p), None) => {
                    self.kb_anchor = Some(p);
                    self.set_kb(hwnd, p);
                }
                (Some(_), Some(_)) => {
                    if self.sel.w >= 2 && self.sel.h >= 2 {
                        let s = self.sel;
                        self.finish_rect(hwnd, s, None);
                    }
                }
            },
            (SnipMode::Element, K_UP | K_DOWN) => self.resize_part(hwnd, vk == K_UP),
            (_, K_TAB) if self.picks() => self.cycle_window(hwnd, shift),
            (_, K_RETURN | K_SPACE) if self.picks() => self.finish_pick(hwnd),
            (SnipMode::Full, K_RETURN | K_SPACE) => self.click(hwnd, Btn::Mode(SnipMode::Full)),
            _ => {}
        }
    }

    /// Notes whether Ctrl is held. Another level of detail starts again from its smallest box.
    fn read_ctrl(&mut self) {
        let ctrl = key_down(K_CONTROL);
        if ctrl != self.ctrl {
            self.chosen = None;
        }
        self.ctrl = ctrl;
    }

    /// Shift (square selection) or Ctrl (magnifier, small boxes) went down or up.
    fn modifier_changed(&mut self, hwnd: HWND) {
        self.read_ctrl();
        if self.mode == SnipMode::Element && !self.dragging && self.pressed.is_none() && self.kb_win.is_none() {
            self.point_at_part(hwnd);
        }
        self.drag_to(hwnd);
        self.update_loupe(hwnd);
    }

    /// Stretches the rectangle being dragged to the mouse, in its proportion if it is locked to
    /// one; with Shift it stays square.
    fn drag_to(&mut self, hwnd: HWND) {
        if !self.drawing() {
            return;
        }
        let c = self.client();
        let mut p = (self.last_mouse.0.clamp(0, c.w), self.last_mouse.1.clamp(0, c.h));
        let ratio = if key_down(K_SHIFT) { Some((1, 1)) } else { self.aspect.ratio() };
        if let Some(ratio) = ratio {
            p = aspect::corner(self.anchor, p, ratio, c);
        }
        let new = Rect::from_points(self.anchor.0, self.anchor.1, p.0, p.1);
        let old = std::mem::replace(&mut self.sel, new);
        if old != new {
            for r in changed_areas(old, new, self.border_width() + 2) {
                self.invalidate(hwnd, r);
            }
        }
    }

    fn click(&mut self, hwnd: HWND, b: Btn) {
        match b {
            Btn::Close => self.finish(hwnd, Outcome::Cancelled),
            Btn::Photo => self.set_record(hwnd, false),
            Btn::Video => self.set_record(hwnd, true),
            Btn::Mode(SnipMode::Full) if self.record => {
                self.set_mode(hwnd, SnipMode::Full);
                // With a single monitor there is nothing to pick.
                if let [only] = self.screens[..] {
                    self.finish_rect(hwnd, only.rect, None);
                }
            }
            Btn::Mode(SnipMode::Full) => {
                let r = self.client();
                self.mode = SnipMode::Full;
                let mut image = Image::clone(&self.shot);
                let rect = self.screen_rect(r);
                self.paste_pointer(&mut image, rect);
                self.finish(hwnd, Outcome::Captured { image, mode: SnipMode::Full, rect });
            }
            Btn::Mode(m) => self.set_mode(hwnd, m),
            Btn::Aspect | Btn::Delay => {
                // The menu runs from `select`'s loop, outside this window procedure.
                self.tip = None;
                self.menu_request.set(Some(b));
                unsafe { PostMessageW(hwnd, WM_NULL, 0, 0) };
            }
        }
    }

    /// Where the menu of a button goes, and its items.
    fn menu_args(&self, b: Btn) -> (Rect, Vec<MenuItem>) {
        let anchor = self.buttons.iter().find(|(x, _)| *x == b).map(|(_, r)| self.screen_rect(*r)).unwrap_or_default();
        let items = if b == Btn::Aspect {
            let all = Aspect::ALL.iter().enumerate();
            all.map(|(i, a)| MenuItem::new(i as u32 + 1, a.label()).checked(*a == self.aspect)).collect()
        } else {
            DELAYS.iter().map(|&d| MenuItem::new(d + 1, delay_label(d)).checked(d == self.delay)).collect()
        };
        (anchor, items)
    }

    fn menu_chosen(&mut self, hwnd: HWND, b: Btn, id: u32) {
        if b == Btn::Aspect {
            if let Some(a) = Aspect::ALL.get(id as usize - 1) {
                self.set_aspect(hwnd, *a);
            }
            return;
        }
        let secs = id - 1;
        if secs == 0 {
            self.delay = 0;
            self.render_toolbar();
            self.invalidate(hwnd, self.tb_rect);
        } else {
            self.finish(hwnd, Outcome::Delay { secs });
        }
    }

    fn set_hover(&mut self, hwnd: HWND, b: Option<Btn>) {
        if b == self.tb_hover {
            return;
        }
        self.tb_hover = b;
        if let Some((_, r)) = self.tip.take() {
            self.invalidate(hwnd, r);
        }
        unsafe {
            KillTimer(hwnd, TIMER_TOOLTIP);
            if b.is_some() {
                SetTimer(hwnd, TIMER_TOOLTIP, 600, None);
            }
        }
        self.render_toolbar();
        self.invalidate(hwnd, self.tb_rect);
    }

    fn mouse_move(&mut self, hwnd: HWND, x: i32, y: i32) {
        // Spurious moves (windows appearing under a still pointer) must not undo keyboard work.
        let prev = self.last_mouse;
        let moved = (x, y) != prev;
        self.last_mouse = (x, y);
        self.read_ctrl();
        if moved {
            self.clear_kb(hwnd);
        } else if self.kb.is_some() || self.kb_win.is_some() {
            return;
        }
        self.over_toolbar = self.on_toolbar(x, y);
        let hb = self.hit_toolbar(x, y);
        self.set_hover(hwnd, hb);
        let bw = self.border_width() + 2;
        if let Some(from) = self.pressed.filter(|p| (x - p.0).abs().max((y - p.1).abs()) >= DRAG_START) {
            // Not a click on the box after all: a rectangle.
            self.pressed = None;
            self.set_target(hwnd, None);
            self.chosen = None;
            self.dragging = true;
            self.anchor = from;
            self.invalidate(hwnd, self.tb_rect);
        }
        match self.mode {
            _ if self.drawing() => {
                if key_down(K_SPACE) {
                    // Space moves the whole selection: the first corner follows the mouse too.
                    let c = self.client();
                    self.anchor.0 = (self.anchor.0 + x - prev.0).clamp(0, c.w);
                    self.anchor.1 = (self.anchor.1 + y - prev.1).clamp(0, c.h);
                }
                self.drag_to(hwnd);
            }
            SnipMode::Freeform if self.dragging => {
                let p = (x as f32 + 0.5, y as f32 + 0.5);
                if let Some(&last) = self.free.last() {
                    if (last.0 - p.0).abs() + (last.1 - p.1).abs() >= 1.0 {
                        self.free.push(p);
                        let r = Rect::from_points(last.0 as i32, last.1 as i32, p.0 as i32, p.1 as i32).inflate(bw + 2);
                        self.invalidate(hwnd, r);
                    }
                }
            }
            SnipMode::Element => {
                if self.pressed.is_none() {
                    self.point_at_part(hwnd);
                }
            }
            _ if self.picks() && !self.over_toolbar => {
                let target = window_at(self.targets(), x, y);
                self.set_target(hwnd, target);
            }
            _ => {}
        }
        self.update_loupe(hwnd);
    }

    fn mouse_down(&mut self, hwnd: HWND, x: i32, y: i32) {
        self.last_mouse = (x, y);
        self.clear_kb(hwnd);
        unsafe { SetCapture(hwnd) };
        if let Some(b) = self.hit_toolbar(x, y) {
            self.tb_pressed = Some(b);
            self.render_toolbar();
            self.invalidate(hwnd, self.tb_rect);
            return;
        }
        if self.over_toolbar {
            return;
        }
        match self.mode {
            SnipMode::Rect => {
                self.dragging = true;
                self.anchor = (x, y);
                self.sel = Rect::default();
                self.invalidate(hwnd, self.tb_rect);
                self.update_loupe(hwnd);
            }
            SnipMode::Freeform => {
                self.dragging = true;
                self.free.clear();
                self.free.push((x as f32 + 0.5, y as f32 + 0.5));
                self.invalidate(hwnd, self.tb_rect);
            }
            SnipMode::Element => self.pressed = Some((x, y)),
            _ => {}
        }
    }

    fn mouse_up(&mut self, hwnd: HWND, x: i32, y: i32) {
        unsafe { ReleaseCapture() };
        if let Some(p) = self.tb_pressed.take() {
            self.render_toolbar();
            self.invalidate(hwnd, self.tb_rect);
            if self.hit_toolbar(x, y) == Some(p) {
                self.click(hwnd, p);
            }
            return;
        }
        self.pressed = None;
        match self.mode {
            _ if self.drawing() => {
                self.dragging = false;
                if self.sel.w >= 2 && self.sel.h >= 2 {
                    let s = self.sel;
                    self.finish_rect(hwnd, s, None);
                } else {
                    self.sel = Rect::default();
                    self.sync_loupe();
                    self.invalidate_all(hwnd);
                }
            }
            SnipMode::Freeform if self.dragging => {
                self.dragging = false;
                if self.free.len() >= 3 {
                    self.finish_freeform(hwnd);
                }
                if !self.done.get() {
                    self.free.clear();
                    self.invalidate_all(hwnd);
                }
            }
            _ if self.picks() && !self.over_toolbar => self.finish_pick(hwnd),
            SnipMode::Full if !self.over_toolbar => self.click(hwnd, Btn::Mode(SnipMode::Full)),
            _ => {}
        }
    }
}

impl WindowProc for Overlay {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                self.paint(hwnd);
                Some(0)
            }
            WM_SETCURSOR => {
                if (lp & 0xFFFF) as u32 == HTCLIENT as u32 {
                    let c = if self.over_toolbar { self.cur_arrow } else { self.cur_cross };
                    unsafe { SetCursor(c) };
                    Some(1)
                } else {
                    None
                }
            }
            WM_MOUSEMOVE => {
                self.mouse_move(hwnd, x_lparam(lp), y_lparam(lp));
                Some(0)
            }
            WM_LBUTTONDOWN => {
                self.mouse_down(hwnd, x_lparam(lp), y_lparam(lp));
                Some(0)
            }
            WM_LBUTTONUP => {
                self.mouse_up(hwnd, x_lparam(lp), y_lparam(lp));
                Some(0)
            }
            WM_RBUTTONDOWN => {
                if self.dragging {
                    unsafe { ReleaseCapture() };
                    self.reset_selection();
                    self.sync_loupe();
                    self.invalidate_all(hwnd);
                }
                Some(0)
            }
            WM_MOUSEWHEEL => {
                self.resize_part(hwnd, wheel_delta(wp) > 0);
                Some(0)
            }
            WM_FOUND => {
                self.parts_found(hwnd);
                Some(0)
            }
            // Holding C or R works once (bit 30: the key was already down).
            WM_KEYDOWN if matches!(wp as u32, K_C | K_R) && lp & (1 << 30) != 0 => Some(0),
            WM_KEYDOWN => {
                self.key(hwnd, wp as u32);
                Some(0)
            }
            WM_KEYUP if matches!(wp as u32, K_SHIFT | K_CONTROL) => {
                self.modifier_changed(hwnd);
                Some(0)
            }
            WM_TIMER if wp == TIMER_COPIED => {
                unsafe { KillTimer(hwnd, TIMER_COPIED) };
                self.copied = None;
                self.refresh_label(hwnd);
                Some(0)
            }
            WM_TIMER if wp == TIMER_TOOLTIP => {
                unsafe { KillTimer(hwnd, TIMER_TOOLTIP) };
                if let Some(b) = self.tb_hover {
                    if self.tb_pressed.is_none() && !self.dragging {
                        let r = self.tip_rect(b);
                        self.tip = Some((b, r));
                        self.invalidate(hwnd, r);
                    }
                }
                Some(0)
            }
            WM_DPICHANGED => Some(0),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_cut_to_the_screen() {
        let w = |hwnd, x, y| WindowInfo { hwnd, rect: Rect::new(x, y, 50, 50) };
        let got = clip_targets([w(1, -10, 20), w(2, 99, 0), w(3, 300, 0), w(4, 0, 0)], Rect::new(0, 0, 100, 100));
        assert_eq!(got, [WindowInfo { hwnd: 1, rect: Rect::new(0, 20, 40, 50) }, w(4, 0, 0)]);
    }

    #[test]
    fn outlines_are_relative() {
        let pts = [(10.0, 20.0), (30.0, 20.0), (20.0, 60.0)];
        assert_eq!(outline_in(&pts, Rect::new(10, 20, 20, 40)), [(0.0, 0.0), (1.0, 0.0), (0.5, 1.0)]);
    }

    #[test]
    fn changed_areas_leave_out_what_stays_selected() {
        let old = Rect::new(10, 10, 100, 80);
        let new = Rect::new(10, 10, 104, 82);
        let areas = changed_areas(old, new, 3);
        let covered = |x: i32, y: i32| areas.iter().filter(|r| r.contains(x, y)).count();
        for y in 0..100 {
            for x in 0..130 {
                let inside = |r: &Rect| r.contains(x, y);
                let kept = inside(&old.intersect(&new).inflate(-1));
                let touched = inside(&new.inflate(3)) && !kept;
                assert_eq!(covered(x, y), usize::from(touched), "{x},{y}");
            }
        }
        // Nothing in common: one area over both.
        assert_eq!(changed_areas(Rect::default(), new, 3), [new.inflate(3)]);
        assert!(changed_areas(Rect::default(), Rect::default(), 3).is_empty());
    }
}
