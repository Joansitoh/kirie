//! Shared Fluent-style widgets: popup flyouts and menus, toggles, sliders, buttons, icons.

use std::cell::{Cell, RefCell};
use std::mem::zeroed;
use std::ptr::null_mut;
use std::rc::Rc;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateBitmap, DeleteObject, EndPaint, InvalidateRect, PAINTSTRUCT,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyWindow, DispatchMessageW, GetMessageW, IsWindow, PostMessageW, PostQuitMessage,
    ShowWindow, TranslateMessage, CS_DROPSHADOW, HICON, ICONINFO, IDC_ARROW, MSG, SW_HIDE, SW_SHOW, WA_INACTIVE,
    WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_PAINT,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::icons::{self, Icon};
use crate::image::Image;
use crate::raster::{Canvas, Color, Rect};
use crate::text::{Align, TextRenderer, NORMAL};
use crate::theme::Palette;
use crate::win::{
    create_dib, create_window, dp, dpf, dwm_set, force_foreground, monitor_of_point, set_corners, set_dark_mode,
    x_lparam, y_lparam, BackBuffer, WindowProc, WindowSpec, DWMWA_BORDER_COLOR, DWMWCP_ROUND, WM_MOUSELEAVE,
};

// --- Drawing helpers -------------------------------------------------------------------------

/// Background of a subtle (toolbar) button.
pub fn button_bg(c: &mut Canvas, r: Rect, pal: &Palette, hover: bool, pressed: bool, selected: bool, radius: f32) {
    let col = if pressed {
        Some(pal.pressed)
    } else if selected && hover {
        Some(pal.selected.mix(pal.hover, 0.5))
    } else if selected {
        Some(pal.selected)
    } else if hover {
        Some(pal.hover)
    } else {
        None
    };
    if let Some(col) = col {
        c.fill_round_rect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, radius, col);
    }
}

/// Accent ("primary") button.
pub fn accent_button(
    c: &mut Canvas,
    text: &mut TextRenderer,
    r: Rect,
    label: &str,
    pal: &Palette,
    hover: bool,
    dpi: u32,
) {
    let col = if hover { pal.accent.mix(if pal.dark { Color::BLACK } else { Color::WHITE }, 0.1) } else { pal.accent };
    c.fill_round_rect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, dpf(4.0, dpi), col);
    text.draw(c, label, r, dp(14.0, dpi), NORMAL, pal.on_accent, Align::Center);
}

/// Standard (neutral) button.
pub fn standard_button(
    c: &mut Canvas,
    text: &mut TextRenderer,
    r: Rect,
    label: &str,
    pal: &Palette,
    hover: bool,
    dpi: u32,
) {
    let base = if pal.dark { Color::hex(0x373737) } else { Color::hex(0xFDFDFD) };
    let col = if hover { base.mix(if pal.dark { Color::WHITE } else { Color::BLACK }, 0.04) } else { base };
    let rad = dpf(4.0, dpi);
    c.fill_round_rect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, rad, col);
    c.stroke_round_rect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, rad, 1.0, pal.control_border);
    text.draw(c, label, r, dp(14.0, dpi), NORMAL, pal.text, Align::Center);
}

/// Windows 11 toggle switch (40×20 dp) at `(x, y)`.
pub fn toggle(c: &mut Canvas, x: i32, y: i32, on: bool, hover: bool, pal: &Palette, dpi: u32) -> Rect {
    let (w, h) = (dpf(40.0, dpi), dpf(20.0, dpi));
    let (fx, fy) = (x as f32, y as f32);
    let knob = (if hover { dpf(14.0, dpi) } else { dpf(12.0, dpi) }) / 2.0;
    if on {
        c.fill_round_rect(fx, fy, w, h, h / 2.0, pal.accent);
        c.fill_circle(fx + w - h / 2.0, fy + h / 2.0, knob, pal.on_accent);
    } else {
        if hover {
            c.fill_round_rect(fx, fy, w, h, h / 2.0, pal.hover);
        }
        c.stroke_round_rect(fx, fy, w, h, h / 2.0, 1.0, pal.text_secondary);
        c.fill_circle(fx + h / 2.0, fy + h / 2.0, knob, pal.text_secondary);
    }
    Rect::new(x, y, w.round() as i32, h.round() as i32)
}

/// Horizontal slider; `t` in 0..=1. Returns the track rectangle.
pub fn slider(c: &mut Canvas, r: Rect, t: f32, pal: &Palette, dpi: u32) {
    let cy = r.y as f32 + r.h as f32 / 2.0;
    let th = dpf(4.0, dpi);
    let thumb = dpf(10.0, dpi);
    let x0 = r.x as f32 + thumb;
    let x1 = (r.right() as f32 - thumb).max(x0);
    let xp = x0 + (x1 - x0) * t.clamp(0.0, 1.0);
    let rail = if pal.dark { Color::argb(0x8B, 0xFF, 0xFF, 0xFF) } else { Color::argb(0x72, 0x00, 0x00, 0x00) };
    c.fill_round_rect(x0, cy - th / 2.0, x1 - x0, th, th / 2.0, rail);
    c.fill_round_rect(x0, cy - th / 2.0, xp - x0, th, th / 2.0, pal.accent);
    let ring = if pal.dark { Color::hex(0x454545) } else { Color::WHITE };
    c.fill_circle(xp, cy, thumb, ring);
    c.stroke_circle(xp, cy, thumb, 1.0, pal.control_border);
    c.fill_circle(xp, cy, dpf(5.0, dpi), pal.accent);
}

/// Value (0..=1) for a pointer x position on a slider drawn by [`slider`].
pub fn slider_value(r: Rect, x: i32, dpi: u32) -> f32 {
    let thumb = dpf(10.0, dpi);
    let x0 = r.x as f32 + thumb;
    let x1 = (r.right() as f32 - thumb).max(x0 + 1.0);
    ((x as f32 - x0) / (x1 - x0)).clamp(0.0, 1.0)
}

/// Windows 11 radio button: a 20×20 dp circle with its top-left corner at `(x, y)`. Selected
/// buttons are filled with the accent colour around a dot that grows on hover. Returns the bounds.
pub fn radio(c: &mut Canvas, x: i32, y: i32, selected: bool, hover: bool, pal: &Palette, dpi: u32) -> Rect {
    let d = dpf(20.0, dpi);
    let r = d / 2.0;
    let (cx, cy) = (x as f32 + r, y as f32 + r);
    if selected {
        let col =
            if hover { pal.accent.mix(if pal.dark { Color::BLACK } else { Color::WHITE }, 0.1) } else { pal.accent };
        c.fill_circle(cx, cy, r, col);
        let dot = if hover { dpf(7.0, dpi) } else { dpf(6.0, dpi) };
        c.fill_circle(cx, cy, dot, pal.on_accent);
    } else {
        c.fill_circle(cx, cy, r, if hover { pal.hover } else { pal.control });
        c.stroke_circle(cx, cy, r, 1.0, pal.text_secondary);
    }
    let s = d.round() as i32;
    Rect::new(x, y, s, s)
}

/// Thin chevron of total width `w` centred at `(cx, cy)`, pointing up or down (expanders).
pub fn chevron(c: &mut Canvas, cx: f32, cy: f32, w: f32, up: bool, color: Color, dpi: u32) {
    let h = w / 4.0;
    let t = dpf(1.0, dpi).max(1.0);
    let (tip, ends) = if up { (cy - h, cy + h) } else { (cy + h, cy - h) };
    c.line(cx - w / 2.0, ends, cx, tip, t, color);
    c.line(cx, tip, cx + w / 2.0, ends, t, color);
}

/// Back arrow (←) `size` wide centred at `(cx, cy)`.
pub fn back_arrow(c: &mut Canvas, cx: f32, cy: f32, size: f32, color: Color, dpi: u32) {
    let t = dpf(1.0, dpi).max(1.0);
    let hs = size / 2.0;
    let head = size * 0.45;
    c.line(cx - hs, cy, cx + hs, cy, t, color);
    c.line(cx - hs, cy, cx - hs + head, cy - head, t, color);
    c.line(cx - hs, cy, cx - hs + head, cy + head, t, color);
}

/// Accent-coloured text link with its left edge at `x`, vertically centred in a box `h` tall at
/// `y`, underlined while hovered. Returns the bounds of the text (`h` tall).
pub fn hyperlink(
    c: &mut Canvas,
    text: &mut TextRenderer,
    (x, y, h): (i32, i32, i32),
    label: &str,
    size: i32,
    pal: &Palette,
    hover: bool,
) -> Rect {
    let (w, lh) = text.measure(label, size, NORMAL);
    let r = Rect::new(x, y, w + 1, h);
    let col = if hover { pal.accent.mix(pal.text, 0.2) } else { pal.accent };
    text.draw(c, label, r, size, NORMAL, col, Align::Left);
    if hover {
        // Segoe UI's baseline sits ~1.08 em below the top of the line box.
        let top = y + (h - lh) / 2;
        let uy = top + (size as f32 * 1.18).round() as i32;
        c.fill_rect(Rect::new(x, uy, w, 1), col);
    }
    r
}

/// Creates an `HICON` from an image (alpha preserved).
pub fn hicon_from_image(img: &Image) -> HICON {
    unsafe {
        let (w, h) = (img.width as i32, img.height as i32);
        let (bmp, bits) = create_dib(w, h);
        if bmp.is_null() || bits.is_null() {
            return null_mut();
        }
        std::ptr::copy_nonoverlapping(img.pixels.as_ptr(), bits, img.pixels.len());
        let stride = ((w + 15) / 16 * 2) as usize;
        let mask_bits = vec![0u8; stride * h as usize];
        let mask = CreateBitmap(w, h, 1, 1, mask_bits.as_ptr() as *const _);
        let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: bmp };
        let icon = CreateIconIndirect(&ii);
        DeleteObject(bmp);
        DeleteObject(mask);
        icon
    }
}

// --- Popups ----------------------------------------------------------------------------------

pub enum PopupAction {
    None,
    Redraw,
    Close,
}

/// Content of a flyout shown with [`run_popup`]. Coordinates are client pixels.
pub trait PopupContent: 'static {
    fn measure(&mut self, text: &mut TextRenderer, dpi: u32) -> (i32, i32);
    fn paint(&mut self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, dpi: u32);
    fn mouse_move(&mut self, _x: i32, _y: i32, _down: bool, _dpi: u32) -> PopupAction {
        PopupAction::None
    }
    fn mouse_down(&mut self, _x: i32, _y: i32, _dpi: u32) -> PopupAction {
        PopupAction::None
    }
    fn mouse_up(&mut self, _x: i32, _y: i32, _dpi: u32) -> PopupAction {
        PopupAction::None
    }
    fn mouse_leave(&mut self) -> PopupAction {
        PopupAction::None
    }
    fn key(&mut self, _vk: u32) -> PopupAction {
        PopupAction::None
    }
}

thread_local! {
    static LAST_POPUP_CLOSE: Cell<u32> = const { Cell::new(0) };
}

/// `true` right after a popup was dismissed (to avoid reopening it from the same click).
pub fn popup_recently_closed() -> bool {
    let t = LAST_POPUP_CLOSE.with(|c| c.get());
    t != 0 && unsafe { GetTickCount() }.wrapping_sub(t) < 250
}

struct PopupWin<C: PopupContent> {
    content: Rc<RefCell<Option<C>>>,
    done: Rc<Cell<bool>>,
    pal: Palette,
    dpi: u32,
    buf: BackBuffer,
    text: TextRenderer,
    tracking: bool,
    button_down: bool,
}

impl<C: PopupContent> PopupWin<C> {
    fn finish(&mut self, hwnd: HWND) {
        if !self.done.get() {
            self.done.set(true);
            LAST_POPUP_CLOSE.with(|c| c.set(unsafe { GetTickCount() }));
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
                PostMessageW(hwnd, WM_NULL, 0, 0);
            }
        }
    }

    fn act(&mut self, hwnd: HWND, a: PopupAction) {
        match a {
            PopupAction::None => {}
            PopupAction::Redraw => unsafe {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            },
            PopupAction::Close => self.finish(hwnd),
        }
    }
}

impl<C: PopupContent> WindowProc for PopupWin<C> {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => unsafe {
                let mut ps: PAINTSTRUCT = zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc: RECT = zeroed();
                windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
                let r = crate::win::rect_from_win(&rc);
                self.buf.ensure(r.w, r.h);
                {
                    let mut c = self.buf.canvas();
                    c.clear(self.pal.flyout);
                    if let Some(content) = self.content.borrow_mut().as_mut() {
                        content.paint(&mut c, &mut self.text, &self.pal, self.dpi);
                    }
                }
                self.buf.present(hdc, r);
                EndPaint(hwnd, &ps);
                Some(0)
            },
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
                let down = self.button_down;
                let a = self
                    .content
                    .borrow_mut()
                    .as_mut()
                    .map(|c| c.mouse_move(x_lparam(lp), y_lparam(lp), down, self.dpi))
                    .unwrap_or(PopupAction::None);
                self.act(hwnd, a);
                Some(0)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                let a = self.content.borrow_mut().as_mut().map(|c| c.mouse_leave()).unwrap_or(PopupAction::None);
                self.act(hwnd, a);
                Some(0)
            }
            WM_LBUTTONDOWN => {
                self.button_down = true;
                unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd) };
                let a = self
                    .content
                    .borrow_mut()
                    .as_mut()
                    .map(|c| c.mouse_down(x_lparam(lp), y_lparam(lp), self.dpi))
                    .unwrap_or(PopupAction::None);
                self.act(hwnd, a);
                Some(0)
            }
            WM_LBUTTONUP => {
                self.button_down = false;
                unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture() };
                let a = self
                    .content
                    .borrow_mut()
                    .as_mut()
                    .map(|c| c.mouse_up(x_lparam(lp), y_lparam(lp), self.dpi))
                    .unwrap_or(PopupAction::None);
                self.act(hwnd, a);
                Some(0)
            }
            WM_KEYDOWN => {
                if wp as u32 == VK_ESCAPE as u32 {
                    self.finish(hwnd);
                } else {
                    let a = self.content.borrow_mut().as_mut().map(|c| c.key(wp as u32)).unwrap_or(PopupAction::None);
                    self.act(hwnd, a);
                }
                Some(0)
            }
            WM_ACTIVATE => {
                if (wp & 0xFFFF) as u32 == WA_INACTIVE as u32 {
                    self.finish(hwnd);
                }
                None
            }
            _ => None,
        }
    }
}

/// Shows `content` in a flyout anchored below (or above) the screen rectangle `anchor` and
/// runs a modal loop until it closes. Returns the content so callers can read its result.
pub fn run_popup<C: PopupContent>(owner: HWND, anchor: Rect, content: C, pal: Palette, dpi: u32) -> C {
    run_popup_aligned(owner, anchor, content, pal, dpi, false)
}

/// [`run_popup`], with the flyout's right edge on the anchor's right edge when `right` is set
/// (for buttons at the right end of a toolbar).
pub fn run_popup_aligned<C: PopupContent>(
    owner: HWND,
    anchor: Rect,
    content: C,
    pal: Palette,
    dpi: u32,
    right: bool,
) -> C {
    let cell = Rc::new(RefCell::new(Some(content)));
    let done = Rc::new(Cell::new(false));
    let mut text = TextRenderer::new();
    let (w, h) = cell.borrow_mut().as_mut().map(|c| c.measure(&mut text, dpi)).unwrap_or((100, 100));
    let (work, _) = monitor_of_point(anchor.x + anchor.w / 2, anchor.y + anchor.h / 2);
    let gap = dp(4.0, dpi);
    let mut x = if right { anchor.right() - w } else { anchor.x };
    let mut y = anchor.bottom() + gap;
    if y + h > work.bottom() {
        y = anchor.y - gap - h;
    }
    x = x.clamp(work.x, (work.right() - w).max(work.x));
    y = y.clamp(work.y, (work.bottom() - h).max(work.y));
    let state = PopupWin {
        content: cell.clone(),
        done: done.clone(),
        pal,
        dpi,
        buf: BackBuffer::new(),
        text,
        tracking: false,
        button_down: false,
    };
    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.Popup",
            title: "",
            style: WS_POPUP,
            ex_style: WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            rect: Rect::new(x, y, w, h),
            parent: owner,
            cursor: IDC_ARROW,
            icon: null_mut(),
            class_style: CS_DROPSHADOW,
        },
        state,
    );
    if !hwnd.is_null() {
        set_corners(hwnd, DWMWCP_ROUND);
        set_dark_mode(hwnd, pal.dark);
        dwm_set(hwnd, DWMWA_BORDER_COLOR, pal.flyout_border.colorref());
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
            }
            if IsWindow(hwnd) != 0 {
                DestroyWindow(hwnd);
            }
        }
    }
    let out = cell.borrow_mut().take();
    match out {
        Some(c) => c,
        None => unreachable!("popup content is only taken once"),
    }
}

// --- Menu ------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub id: u32,
    pub text: String,
    pub icon: Option<Icon>,
    pub checked: bool,
    pub enabled: bool,
    pub shortcut: String,
    pub separator: bool,
    pub swatch: Option<Color>,
}

impl MenuItem {
    pub fn new(id: u32, text: &str) -> Self {
        MenuItem {
            id,
            text: text.to_string(),
            icon: None,
            checked: false,
            enabled: true,
            shortcut: String::new(),
            separator: false,
            swatch: None,
        }
    }

    pub fn separator() -> Self {
        let mut m = MenuItem::new(0, "");
        m.separator = true;
        m.enabled = false;
        m
    }

    pub fn icon(mut self, i: Icon) -> Self {
        self.icon = Some(i);
        self
    }

    pub fn checked(mut self, c: bool) -> Self {
        self.checked = c;
        self
    }

    pub fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }

    pub fn shortcut(mut self, s: &str) -> Self {
        self.shortcut = s.to_string();
        self
    }

    pub fn swatch(mut self, c: Color) -> Self {
        self.swatch = Some(c);
        self
    }
}

/// A vertical list of commands.
pub struct Menu {
    items: Vec<MenuItem>,
    rows: Vec<Rect>,
    hover: Option<usize>,
    pub chosen: Option<u32>,
}

impl Menu {
    pub fn new(items: Vec<MenuItem>) -> Self {
        Menu { items, rows: Vec::new(), hover: None, chosen: None }
    }

    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        self.rows.iter().position(|r| r.contains(x, y)).filter(|&i| self.items[i].enabled)
    }

    fn step(&mut self, dir: i32) {
        let n = self.items.len() as i32;
        if n == 0 {
            return;
        }
        let mut i = self.hover.map(|h| h as i32).unwrap_or(if dir > 0 { -1 } else { n });
        for _ in 0..n {
            i = (i + dir).rem_euclid(n);
            if self.items[i as usize].enabled {
                self.hover = Some(i as usize);
                return;
            }
        }
    }
}

impl PopupContent for Menu {
    fn measure(&mut self, text: &mut TextRenderer, dpi: u32) -> (i32, i32) {
        let has_lead = self.items.iter().any(|i| i.icon.is_some() || i.checked || i.swatch.is_some());
        let lead = if has_lead { dp(40.0, dpi) } else { dp(12.0, dpi) };
        let mut w = dp(160.0, dpi);
        let mut y = dp(4.0, dpi);
        self.rows.clear();
        let fs = dp(14.0, dpi);
        for it in &self.items {
            let h = if it.separator { dp(9.0, dpi) } else { dp(32.0, dpi) };
            if !it.separator {
                let (tw, _) = text.measure(&it.text, fs, NORMAL);
                let (sw, _) =
                    if it.shortcut.is_empty() { (0, 0) } else { text.measure(&it.shortcut, dp(12.0, dpi), NORMAL) };
                let extra = if sw > 0 { sw + dp(24.0, dpi) } else { 0 };
                w = w.max(lead + tw + extra + dp(20.0, dpi));
            }
            self.rows.push(Rect::new(0, y, 0, h));
            y += h;
        }
        let w = w + dp(8.0, dpi);
        for r in &mut self.rows {
            r.x = dp(4.0, dpi);
            r.w = w - dp(8.0, dpi);
        }
        (w, y + dp(4.0, dpi))
    }

    fn paint(&mut self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, dpi: u32) {
        let has_lead = self.items.iter().any(|i| i.icon.is_some() || i.checked || i.swatch.is_some());
        let fs = dp(14.0, dpi);
        for (i, it) in self.items.iter().enumerate() {
            let r = self.rows[i];
            if it.separator {
                let y = r.y + r.h / 2;
                c.fill_rect(Rect::new(r.x - dp(4.0, dpi), y, r.w + dp(8.0, dpi), 1), pal.divider);
                continue;
            }
            if self.hover == Some(i) {
                c.fill_round_rect(r.x as f32, r.y as f32 + 1.0, r.w as f32, r.h as f32 - 2.0, dpf(4.0, dpi), pal.hover);
            }
            let fg = if it.enabled { pal.text } else { pal.text_disabled };
            let mut tx = r.x + dp(12.0, dpi);
            if has_lead {
                let ir = Rect::new(r.x + dp(4.0, dpi), r.y, dp(32.0, dpi), r.h);
                if let Some(sw) = it.swatch {
                    let (cx, cy) = (ir.x as f32 + ir.w as f32 / 2.0, ir.y as f32 + ir.h as f32 / 2.0);
                    c.fill_circle(cx, cy, dpf(7.0, dpi), sw);
                    c.stroke_circle(cx, cy, dpf(7.0, dpi), 1.0, pal.control_border);
                } else if let Some(ic) = it.icon {
                    icons::draw_centered(c, ic, ir, dpf(16.0, dpi), fg);
                } else if it.checked {
                    icons::draw_centered(c, Icon::Check, ir, dpf(14.0, dpi), fg);
                }
                if it.checked && (it.icon.is_some() || it.swatch.is_some()) {
                    // Selection pill like Windows 11 list views.
                    let ph = dpf(16.0, dpi);
                    c.fill_round_rect(
                        r.x as f32,
                        r.y as f32 + (r.h as f32 - ph) / 2.0,
                        dpf(3.0, dpi),
                        ph,
                        dpf(1.5, dpi),
                        pal.accent,
                    );
                }
                tx = r.x + dp(40.0, dpi);
            }
            let tr = Rect::new(tx, r.y, r.right() - tx - dp(8.0, dpi), r.h);
            text.draw(c, &it.text, tr, fs, NORMAL, fg, Align::Left);
            if !it.shortcut.is_empty() {
                text.draw(c, &it.shortcut, tr, dp(12.0, dpi), NORMAL, pal.text_secondary, Align::Right);
            }
        }
    }

    fn mouse_move(&mut self, x: i32, y: i32, _down: bool, _dpi: u32) -> PopupAction {
        let h = self.hit(x, y);
        if h != self.hover {
            self.hover = h;
            PopupAction::Redraw
        } else {
            PopupAction::None
        }
    }

    fn mouse_leave(&mut self) -> PopupAction {
        if self.hover.is_some() {
            self.hover = None;
            PopupAction::Redraw
        } else {
            PopupAction::None
        }
    }

    fn mouse_up(&mut self, x: i32, y: i32, _dpi: u32) -> PopupAction {
        match self.hit(x, y) {
            Some(i) => {
                self.chosen = Some(self.items[i].id);
                PopupAction::Close
            }
            None => PopupAction::None,
        }
    }

    fn key(&mut self, vk: u32) -> PopupAction {
        if vk == VK_DOWN as u32 {
            self.step(1);
            PopupAction::Redraw
        } else if vk == VK_UP as u32 {
            self.step(-1);
            PopupAction::Redraw
        } else if vk == VK_RETURN as u32 || vk == VK_SPACE as u32 {
            match self.hover {
                Some(i) => {
                    self.chosen = Some(self.items[i].id);
                    PopupAction::Close
                }
                None => PopupAction::None,
            }
        } else {
            PopupAction::None
        }
    }
}

/// Shows a menu below `anchor` (screen coordinates) and returns the chosen item id.
pub fn show_menu(owner: HWND, anchor: Rect, items: Vec<MenuItem>, pal: Palette, dpi: u32) -> Option<u32> {
    run_popup(owner, anchor, Menu::new(items), pal, dpi).chosen
}

/// [`show_menu`] opening to the left: its right edge lines up with the anchor's.
pub fn show_menu_right(owner: HWND, anchor: Rect, items: Vec<MenuItem>, pal: Palette, dpi: u32) -> Option<u32> {
    run_popup_aligned(owner, anchor, Menu::new(items), pal, dpi, true).chosen
}
