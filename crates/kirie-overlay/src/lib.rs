//! The snipping overlay: a frozen, dimmed copy of every monitor with a floating toolbar to pick
//! the mode (rectangle, window, full screen, freeform), a delay, or to close.
//!
//! [`select`] runs a modal message loop and returns once the user has made a selection.
//!
//! Everything also works from the keyboard: in rectangle mode the arrow keys move a crosshair
//! (with a magnifier), Enter/Space sets the first corner, the arrows then resize and Enter
//! captures; in window mode Tab/Shift+Tab cycle through the windows and Enter captures.

mod glyphs;
mod strings;

use std::cell::{Cell, RefCell};
use std::mem::zeroed;
use std::ptr::null_mut;
use std::rc::Rc;

use kirie_capture::{capture, monitors, pointer_over, virtual_screen, visible_windows, window_at, Pointer, WindowInfo};
use kirie_core::i18n::t;
use kirie_core::icons::{self, Icon};
use kirie_core::raster::{dim, polygon_mask, Mask};
use kirie_core::settings::DELAYS;
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::Palette;
use kirie_core::ui::{button_bg, show_menu, MenuItem};
use kirie_core::win::{
    create_window, dp, dpf, draw_pixels, force_foreground, x_lparam, y_lparam, WindowProc, WindowSpec,
};
use kirie_core::{Canvas, Color, Image, Rect, SnipMode};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
    VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, IsWindow, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, SetCursor, SetTimer, ShowWindow, TranslateMessage, HCURSOR, HTCLIENT, IDC_ARROW, IDC_CROSS, MSG,
    SW_HIDE, SW_SHOW, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL,
    WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Brightness kept outside the selection (out of 255).
const DIM: u32 = 118;
const TIMER_TOOLTIP: usize = 1;
/// Source pixels across the keyboard magnifier (odd, so one sits in the middle).
const LOUPE_CELLS: i32 = 15;

const K_ESCAPE: u32 = VK_ESCAPE as u32;
const K_LEFT: u32 = VK_LEFT as u32;
const K_RIGHT: u32 = VK_RIGHT as u32;
const K_UP: u32 = VK_UP as u32;
const K_DOWN: u32 = VK_DOWN as u32;
const K_RETURN: u32 = VK_RETURN as u32;
const K_SPACE: u32 = VK_SPACE as u32;
const K_TAB: u32 = VK_TAB as u32;

pub struct Options {
    pub mode: SnipMode,
    pub delay: u32,
    pub palette: Palette,
    pub show_delay: bool,
    /// Start with the snip / recording switch on recording: rectangle selection only, no
    /// delay. The user can still switch either way from the toolbar.
    pub record: bool,
    /// Paste the mouse pointer, where it is now, onto the captured image.
    pub pointer: bool,
}

pub enum Outcome {
    /// `mode` is the snipping mode to remember (never changed by recording).
    Cancelled {
        mode: SnipMode,
    },
    Captured {
        image: Image,
        mode: SnipMode,
        rect: Rect,
    },
    Delay {
        secs: u32,
        mode: SnipMode,
    },
    /// A region to record (screen coordinates).
    Record {
        rect: Rect,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Photo,
    Video,
    Mode(SnipMode),
    Delay,
    Close,
}

fn mode_icon(m: SnipMode) -> Icon {
    match m {
        SnipMode::Rect => Icon::SnipRect,
        SnipMode::Window => Icon::SnipWindow,
        SnipMode::Full => Icon::SnipFull,
        SnipMode::Freeform => Icon::SnipFreeform,
    }
}

pub fn mode_label(m: SnipMode) -> &'static str {
    let s = t();
    match m {
        SnipMode::Rect => s.mode_rect,
        SnipMode::Window => s.mode_window,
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
        Btn::Mode(m) => mode_label(m),
        Btn::Delay => t().delay,
        Btn::Close => t().close,
    }
}

/// Geometry and labels of the keyboard crosshair and magnifier for one paint.
struct KbView {
    x: i32,
    y: i32,
    anchor: Option<(i32, i32)>,
    loupe: Rect,
    label: Rect,
    line1: String,
    line2: &'static str,
}

struct Overlay {
    shot: Image,
    /// The pointer to paste onto the final image, when screenshots include it.
    pointer: Option<Pointer>,
    origin: (i32, i32),
    windows: Vec<WindowInfo>,
    mode: SnipMode,
    /// Recording instead of snipping (rectangle only).
    record: bool,
    /// Snipping mode to return to when leaving recording.
    photo_mode: SnipMode,
    delay: u32,
    show_delay: bool,
    pal: Palette,
    dpi: u32,
    // Selection state (client coordinates).
    dragging: bool,
    anchor: (i32, i32),
    sel: Rect,
    free: Vec<(f32, f32)>,
    hover_win: Option<Rect>,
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
    loupe: Vec<u32>,
    result: Rc<RefCell<Option<Outcome>>>,
    done: Rc<Cell<bool>>,
    menu_request: Rc<Cell<bool>>,
}

/// Captures the screen and lets the user choose what to keep.
pub fn select(opts: &Options) -> Outcome {
    let vs = virtual_screen();
    let windows = visible_windows();
    let mode = if opts.record { SnipMode::Rect } else { opts.mode };
    let Some(shot) = capture(vs) else {
        return Outcome::Cancelled { mode: opts.mode };
    };
    let pointer = if opts.pointer { pointer_over(&shot, (vs.x, vs.y)) } else { None };
    if mode == SnipMode::Full {
        let mut image = shot;
        if let Some(p) = &pointer {
            p.paste(&mut image, (vs.x, vs.y));
        }
        return Outcome::Captured { image, mode: SnipMode::Full, rect: vs };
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
    let menu_request = Rc::new(Cell::new(false));
    let origin = (vs.x, vs.y);
    let windows =
        windows.into_iter().map(|w| WindowInfo { hwnd: w.hwnd, rect: w.rect.offset(-origin.0, -origin.1) }).collect();
    let mons_client: Vec<Rect> = mons.iter().map(|m| m.rect.offset(-origin.0, -origin.1)).collect();
    let mut ov = Overlay {
        shot,
        pointer,
        origin,
        windows,
        mode,
        record: opts.record,
        photo_mode: opts.mode,
        delay: opts.delay,
        show_delay: opts.show_delay,
        pal: opts.palette,
        dpi,
        dragging: false,
        anchor: (0, 0),
        sel: Rect::default(),
        free: Vec::new(),
        hover_win: None,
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
        result: result.clone(),
        done: done.clone(),
        menu_request: menu_request.clone(),
    };
    ov.layout_toolbar();
    ov.render_toolbar();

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
        return Outcome::Cancelled { mode: opts.mode };
    }
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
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
            if menu_request.replace(false) {
                let args = kirie_core::win::handler::<Overlay>(hwnd).map(|o| (o.delay_menu_args(), o.pal, o.dpi));
                if let Some(((anchor, items), pal, dpi)) = args {
                    let chosen = show_menu(hwnd, anchor, items, pal, dpi);
                    force_foreground(hwnd);
                    if let (Some(id), Some(o)) = (chosen, kirie_core::win::handler::<Overlay>(hwnd)) {
                        o.delay_chosen(hwnd, id);
                    }
                }
            }
        }
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
    }
    let out = result.borrow_mut().take();
    out.unwrap_or(Outcome::Cancelled { mode: opts.mode })
}

impl Overlay {
    fn client(&self) -> Rect {
        Rect::new(0, 0, self.shot.width as i32, self.shot.height as i32)
    }

    /// Pill toolbar: `[snip | record]  modes  delay  close`, 32 px buttons.
    fn layout_toolbar(&mut self) {
        let d = self.dpi;
        let mon = self.tb_mon;
        let btn = dp(32.0, d);
        let gap = dp(4.0, d);
        let pad = dp(9.0, d);
        let sep = dp(17.0, d);
        let margin = dp(16.0, d);
        let mut items: Vec<Option<Btn>> = vec![Some(Btn::Photo), Some(Btn::Video), None];
        if self.record {
            items.push(Some(Btn::Mode(SnipMode::Rect)));
        } else {
            items.extend(SnipMode::ALL.iter().map(|m| Some(Btn::Mode(*m))));
            if self.show_delay {
                items.push(None);
                items.push(Some(Btn::Delay));
            }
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
        if on {
            self.photo_mode = self.mode;
            self.mode = SnipMode::Rect;
        } else {
            self.mode = self.photo_mode;
        }
        self.record = on;
        self.reset_selection();
        self.tip = None;
        self.tb_hover = None;
        self.layout_toolbar();
        self.render_toolbar();
        self.invalidate_all(hwnd);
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
            SnipMode::Rect if !self.sel.is_empty() => Some(self.sel),
            SnipMode::Window => self.hover_win,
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

    fn compose(&mut self, r: Rect, kbv: Option<&KbView>) {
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
                    for (i, (d, s)) in dst.iter_mut().zip(src).enumerate() {
                        let x = r.x + i as i32;
                        *d = if x >= h.x && x < h.right() { *s } else { dim(*s, DIM) };
                    }
                }
                _ => {
                    for (d, s) in dst.iter_mut().zip(src) {
                        *d = dim(*s, DIM);
                    }
                }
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
        if let Some(k) = kbv {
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
            // Magnifier.
            let l = k.loupe;
            if self.loupe.len() == (l.w * l.h) as usize {
                c.copy_from(&self.loupe, l.w, l.h, l.x, l.y);
            }
            let (fx, fy, fw, fh) = (l.x as f32 - 2.0, l.y as f32 - 2.0, l.w as f32 + 4.0, l.h as f32 + 4.0);
            c.stroke_round_rect(fx, fy, fw, fh, 0.0, 2.0, pal.accent);
            // Position / size and what Enter does next.
            let lb = k.label;
            let rad = dpf(4.0, d);
            c.fill_round_rect(lb.x as f32, lb.y as f32, lb.w as f32, lb.h as f32, rad, pal.flyout);
            c.stroke_round_rect(lb.x as f32, lb.y as f32, lb.w as f32, lb.h as f32, rad, 1.0, pal.flyout_border);
            let lh = dp(20.0, d);
            let top = lb.y + dp(4.0, d);
            let r1 = Rect::new(lb.x, top, lb.w, lh);
            let r2 = Rect::new(lb.x, top + lh, lb.w, lh);
            self.text.draw(&mut c, &k.line1, r1, dp(13.0, d), SEMIBOLD, pal.text, Align::Center);
            self.text.draw(&mut c, k.line2, r2, dp(12.0, d), NORMAL, pal.text_secondary, Align::Center);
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
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let r = kirie_core::win::rect_from_win(&ps.rcPaint).intersect(&self.client());
            // Compose in horizontal bands to keep the scratch buffer small.
            let kbv = self.kb_view();
            let band = 96;
            let mut y = r.y;
            while y < r.bottom() {
                let h = band.min(r.bottom() - y);
                let br = Rect::new(r.x, y, r.w, h);
                self.compose(br, kbv.as_ref());
                draw_pixels(hdc, br.x, br.y, &self.scratch[..(br.w * br.h) as usize], br.w, br.h);
                y += h;
            }
            EndPaint(hwnd, &ps);
        }
    }

    fn finish(&mut self, hwnd: HWND, outcome: Outcome) {
        *self.result.borrow_mut() = Some(outcome);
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

    fn finish_rect(&mut self, hwnd: HWND, r: Rect) {
        let r = r.intersect(&self.client());
        if r.is_empty() {
            return;
        }
        let rect = self.screen_rect(r);
        if self.record {
            self.finish(hwnd, Outcome::Record { rect });
            return;
        }
        let mut image = self.shot.crop(r);
        self.paste_pointer(&mut image, rect);
        self.finish(hwnd, Outcome::Captured { image, mode: self.mode, rect });
    }

    /// Snipping mode to remember when the overlay closes.
    fn snip_mode(&self) -> SnipMode {
        if self.record {
            self.photo_mode
        } else {
            self.mode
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
        self.render_loupe();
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

    /// Fills the magnifier with the pixels around the crosshair.
    fn render_loupe(&mut self) {
        let Some((x, y)) = self.kb else { return };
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

    fn kb_view(&mut self) -> Option<KbView> {
        let (x, y) = self.kb?;
        if self.mode != SnipMode::Rect {
            return None;
        }
        let d = self.dpi;
        let size = self.loupe_zoom() * LOUPE_CELLS;
        let gap = dp(24.0, d);
        let (line1, line2) = match self.kb_anchor {
            Some(a) => {
                let r = Rect::from_points(a.0, a.1, x, y);
                (format!("{} \u{d7} {}", r.w, r.h), strings::s().kb_resize)
            }
            None => (format!("{}, {}", x + self.origin.0, y + self.origin.1), strings::s().kb_first),
        };
        let (w1, _) = self.text.measure(&line1, dp(13.0, d), SEMIBOLD);
        let (w2, _) = self.text.measure(line2, dp(12.0, d), NORMAL);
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
        Some(KbView {
            x,
            y,
            anchor: self.kb_anchor,
            loupe: Rect::new(bx + (total_w - size) / 2, by, size, size),
            label: Rect::new(bx, by + size + space, total_w, label_h),
            line1,
            line2,
        })
    }

    fn cycle_window(&mut self, hwnd: HWND, back: bool) {
        let client = self.client();
        let cands: Vec<Rect> =
            self.windows.iter().map(|w| w.rect.intersect(&client)).filter(|r| r.w >= 2 && r.h >= 2).collect();
        let n = cands.len();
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
        let bw = self.border_width() + 2;
        let old = self.hover_win.unwrap_or_default();
        self.hover_win = Some(cands[i]);
        self.invalidate(hwnd, old.inflate(bw).union(&cands[i].inflate(bw)));
    }

    fn key(&mut self, hwnd: HWND, vk: u32) {
        if vk == K_ESCAPE {
            let mode = self.snip_mode();
            self.finish(hwnd, Outcome::Cancelled { mode });
            return;
        }
        if self.dragging {
            return;
        }
        let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
        match (self.mode, vk) {
            (SnipMode::Rect, K_LEFT | K_RIGHT | K_UP | K_DOWN) => {
                let step = if shift { dp(10.0, self.dpi).max(10) } else { 1 };
                let (dx, dy) = match vk {
                    K_LEFT => (-step, 0),
                    K_RIGHT => (step, 0),
                    K_UP => (0, -step),
                    _ => (0, step),
                };
                let (x, y) = self.kb.unwrap_or_else(|| self.kb_start());
                self.set_kb(hwnd, (x + dx, y + dy));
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
                        self.finish_rect(hwnd, s);
                    }
                }
            },
            (SnipMode::Window, K_TAB) => self.cycle_window(hwnd, shift),
            (SnipMode::Window, K_RETURN | K_SPACE) => {
                if let Some(r) = self.hover_win {
                    self.finish_rect(hwnd, r);
                }
            }
            (SnipMode::Full, K_RETURN | K_SPACE) => self.click(hwnd, Btn::Mode(SnipMode::Full)),
            _ => {}
        }
    }

    fn click(&mut self, hwnd: HWND, b: Btn) {
        match b {
            Btn::Close => {
                let mode = self.snip_mode();
                self.finish(hwnd, Outcome::Cancelled { mode });
            }
            Btn::Photo => self.set_record(hwnd, false),
            Btn::Video => self.set_record(hwnd, true),
            Btn::Mode(SnipMode::Full) => {
                let r = self.client();
                self.mode = SnipMode::Full;
                let mut image = self.shot.clone();
                let rect = self.screen_rect(r);
                self.paste_pointer(&mut image, rect);
                self.finish(hwnd, Outcome::Captured { image, mode: SnipMode::Full, rect });
            }
            Btn::Mode(m) => {
                self.mode = m;
                self.reset_selection();
                self.render_toolbar();
                self.invalidate_all(hwnd);
            }
            Btn::Delay => {
                // The menu runs from `select`'s loop, outside this window procedure.
                self.tip = None;
                self.menu_request.set(true);
                unsafe { PostMessageW(hwnd, WM_NULL, 0, 0) };
            }
        }
    }

    fn delay_menu_args(&self) -> (Rect, Vec<MenuItem>) {
        let anchor =
            self.buttons.iter().find(|(x, _)| *x == Btn::Delay).map(|(_, r)| self.screen_rect(*r)).unwrap_or_default();
        let items = DELAYS.iter().map(|&d| MenuItem::new(d + 1, delay_label(d)).checked(d == self.delay)).collect();
        (anchor, items)
    }

    fn delay_chosen(&mut self, hwnd: HWND, id: u32) {
        let secs = id - 1;
        if secs == 0 {
            self.delay = 0;
            self.render_toolbar();
            self.invalidate(hwnd, self.tb_rect);
        } else {
            self.finish(hwnd, Outcome::Delay { secs, mode: self.mode });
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
        let moved = (x, y) != self.last_mouse;
        self.last_mouse = (x, y);
        if moved {
            self.clear_kb(hwnd);
        } else if self.kb.is_some() || self.kb_win.is_some() {
            return;
        }
        self.over_toolbar = self.on_toolbar(x, y);
        let hb = self.hit_toolbar(x, y);
        self.set_hover(hwnd, hb);
        let bw = self.border_width() + 2;
        match self.mode {
            SnipMode::Rect if self.dragging => {
                let c = self.client();
                let (x, y) = (x.clamp(0, c.w), y.clamp(0, c.h));
                let new = Rect::from_points(self.anchor.0, self.anchor.1, x, y);
                let dirty = self.sel.union(&new).inflate(bw);
                self.sel = new;
                self.invalidate(hwnd, dirty);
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
            SnipMode::Window => {
                let hw = if self.over_toolbar {
                    self.hover_win
                } else {
                    window_at(&self.windows, x, y).map(|w| w.rect.intersect(&self.client()))
                };
                if hw != self.hover_win {
                    let old = self.hover_win.unwrap_or_default();
                    self.hover_win = hw;
                    let dirty = old.inflate(bw).union(&hw.unwrap_or_default().inflate(bw));
                    self.invalidate(hwnd, dirty);
                }
            }
            _ => {}
        }
    }

    fn mouse_down(&mut self, hwnd: HWND, x: i32, y: i32) {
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
            }
            SnipMode::Freeform => {
                self.dragging = true;
                self.free.clear();
                self.free.push((x as f32 + 0.5, y as f32 + 0.5));
                self.invalidate(hwnd, self.tb_rect);
            }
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
        match self.mode {
            SnipMode::Rect if self.dragging => {
                self.dragging = false;
                if self.sel.w >= 2 && self.sel.h >= 2 {
                    let s = self.sel;
                    self.finish_rect(hwnd, s);
                } else {
                    self.sel = Rect::default();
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
            SnipMode::Window if !self.over_toolbar => {
                if let Some(r) = self.hover_win {
                    self.finish_rect(hwnd, r);
                }
            }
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
                    self.invalidate_all(hwnd);
                }
                Some(0)
            }
            WM_KEYDOWN => {
                self.key(hwnd, wp as u32);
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
