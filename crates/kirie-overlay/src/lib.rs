//! The snipping overlay: a frozen, dimmed copy of every monitor with a floating toolbar to pick
//! the mode (rectangle, window, full screen, freeform), a delay, or to close.
//!
//! [`select`] runs a modal message loop and returns once the user has made a selection.

use std::cell::{Cell, RefCell};
use std::mem::zeroed;
use std::ptr::null_mut;
use std::rc::Rc;

use kirie_capture::{capture, monitors, virtual_screen, visible_windows, window_at, WindowInfo};
use kirie_core::i18n::t;
use kirie_core::icons::{self, Icon};
use kirie_core::raster::{dim, polygon_mask, Mask};
use kirie_core::settings::DELAYS;
use kirie_core::text::{Align, TextRenderer, NORMAL};
use kirie_core::theme::Palette;
use kirie_core::ui::{button_bg, show_menu, MenuItem};
use kirie_core::win::{
    create_window, dp, dpf, draw_pixels, force_foreground, x_lparam, y_lparam, WindowProc, WindowSpec,
};
use kirie_core::{Canvas, Color, Image, Rect, SnipMode};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, IsWindow, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, SetCursor, SetTimer, ShowWindow, TranslateMessage, HCURSOR, HTCLIENT, IDC_ARROW, IDC_CROSS, MSG,
    SW_HIDE, SW_SHOW, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL,
    WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_TIMER, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Brightness kept outside the selection (out of 255).
const DIM: u32 = 118;
const TIMER_TOOLTIP: usize = 1;

pub struct Options {
    pub mode: SnipMode,
    pub delay: u32,
    pub palette: Palette,
    pub show_delay: bool,
}

pub enum Outcome {
    Cancelled { mode: SnipMode },
    Captured { image: Image, mode: SnipMode, rect: Rect },
    Delay { secs: u32, mode: SnipMode },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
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
        Btn::Mode(m) => mode_label(m),
        Btn::Delay => t().delay,
        Btn::Close => t().close,
    }
}

struct Overlay {
    shot: Image,
    origin: (i32, i32),
    windows: Vec<WindowInfo>,
    mode: SnipMode,
    delay: u32,
    pal: Palette,
    dpi: u32,
    // Selection state (client coordinates).
    dragging: bool,
    anchor: (i32, i32),
    sel: Rect,
    free: Vec<(f32, f32)>,
    hover_win: Option<Rect>,
    // Toolbar.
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
    result: Rc<RefCell<Option<Outcome>>>,
    done: Rc<Cell<bool>>,
    menu_request: Rc<Cell<bool>>,
}

/// Captures the screen and lets the user choose what to keep.
pub fn select(opts: &Options) -> Outcome {
    let vs = virtual_screen();
    let windows = visible_windows();
    let Some(shot) = capture(vs) else {
        return Outcome::Cancelled { mode: opts.mode };
    };
    if opts.mode == SnipMode::Full {
        return Outcome::Captured { image: shot, mode: SnipMode::Full, rect: vs };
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
    let mut ov = Overlay {
        shot,
        origin,
        windows,
        mode: opts.mode,
        delay: opts.delay,
        pal: opts.palette,
        dpi,
        dragging: false,
        anchor: (0, 0),
        sel: Rect::default(),
        free: Vec::new(),
        hover_win: None,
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
        result: result.clone(),
        done: done.clone(),
        menu_request: menu_request.clone(),
    };
    ov.layout_toolbar(mon_rect.offset(-origin.0, -origin.1), opts.show_delay);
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

    fn layout_toolbar(&mut self, mon: Rect, show_delay: bool) {
        let d = self.dpi;
        let btn = dp(40.0, d);
        let pad = dp(4.0, d);
        let sep = dp(9.0, d);
        let margin = dp(16.0, d);
        let mut items: Vec<Option<Btn>> = SnipMode::ALL.iter().map(|m| Some(Btn::Mode(*m))).collect();
        if show_delay {
            items.push(None);
            items.push(Some(Btn::Delay));
        }
        items.push(None);
        items.push(Some(Btn::Close));
        let inner_w: i32 = items.iter().map(|i| if i.is_some() { btn } else { sep }).sum();
        let pill_w = inner_w + pad * 2;
        let pill_h = btn + pad * 2;
        let pill_x = mon.x + (mon.w - pill_w) / 2;
        let pill_y = mon.y + dp(12.0, d);
        self.tb_rect = Rect::new(pill_x - margin, pill_y - margin, pill_w + margin * 2, pill_h + margin * 2);
        self.buttons.clear();
        let mut x = pill_x + pad;
        for it in items {
            match it {
                Some(b) => {
                    self.buttons.push((b, Rect::new(x, pill_y + pad, btn, btn)));
                    x += btn;
                }
                None => x += sep,
            }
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
                if br.x > p.right() + 1 {
                    let sx = (p.right() + br.x) / 2;
                    c.fill_rect(Rect::new(sx, br.y + dp(10.0, d), 1, br.h - dp(20.0, d)), pal.divider);
                }
            }
            prev = Some(*br);
        }
        for (b, br) in &self.buttons {
            let selected = matches!(b, Btn::Mode(m) if *m == self.mode);
            let hover = self.tb_hover == Some(*b);
            let pressed = hover && self.tb_pressed == Some(*b);
            let inner = br.inflate(-dp(2.0, d));
            button_bg(&mut c, inner, &pal, hover, pressed, selected, dpf(4.0, d));
            let icon = match b {
                Btn::Mode(m) => mode_icon(*m),
                Btn::Delay => Icon::Clock,
                Btn::Close => Icon::Close,
            };
            let col = if selected { pal.accent } else { pal.text };
            icons::draw_centered(&mut c, icon, *br, dpf(16.0, d), col);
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
                c.fill_round_rect(bx, br.bottom() as f32 - dpf(5.0, d), bw, dpf(3.0, d), dpf(1.5, d), pal.accent);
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

    fn compose(&mut self, r: Rect) {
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
            let band = 96;
            let mut y = r.y;
            while y < r.bottom() {
                let h = band.min(r.bottom() - y);
                let br = Rect::new(r.x, y, r.w, h);
                self.compose(br);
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

    fn screen_rect(&self, r: Rect) -> Rect {
        r.offset(self.origin.0, self.origin.1)
    }

    fn finish_rect(&mut self, hwnd: HWND, r: Rect) {
        let r = r.intersect(&self.client());
        if r.is_empty() {
            return;
        }
        let image = self.shot.crop(r);
        let rect = self.screen_rect(r);
        self.finish(hwnd, Outcome::Captured { image, mode: self.mode, rect });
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
        self.finish(hwnd, Outcome::Captured { image, mode: SnipMode::Freeform, rect });
    }

    fn reset_selection(&mut self) {
        self.dragging = false;
        self.sel = Rect::default();
        self.free.clear();
        self.hover_win = None;
    }

    fn click(&mut self, hwnd: HWND, b: Btn) {
        match b {
            Btn::Close => self.finish(hwnd, Outcome::Cancelled { mode: self.mode }),
            Btn::Mode(SnipMode::Full) => {
                let r = self.client();
                self.mode = SnipMode::Full;
                let image = self.shot.clone();
                let rect = self.screen_rect(r);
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
        let anchor = self
            .buttons
            .iter()
            .find(|(x, _)| *x == Btn::Delay)
            .map(|(_, r)| self.screen_rect(*r))
            .unwrap_or_default();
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
                if wp as u32 == VK_ESCAPE as u32 {
                    self.finish(hwnd, Outcome::Cancelled { mode: self.mode });
                }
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
