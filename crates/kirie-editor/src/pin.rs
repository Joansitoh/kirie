//! Pinned snips: borderless, always-on-top windows that keep an image floating over every other
//! window (to copy values from it into another program, for instance).
//!
//! The image shows at 1:1 physical pixels. Drag to move it, the wheel zooms around the cursor
//! (the window follows), Ctrl+wheel changes the opacity, and a double click or Esc closes it.
//! The right button opens a menu with copy, save, edit and close commands. Any number of pins
//! can be open; they never keep the process alive (the tray host owns its lifetime).

use std::cell::RefCell;
use std::mem::zeroed;
use std::ptr::null_mut;

use kirie_core::i18n::{lang, t, Lang};
use kirie_core::icons::Icon;
use kirie_core::text::{Align, TextRenderer, SEMIBOLD};
use kirie_core::theme::{current_palette, Palette};
use kirie_core::ui::{show_menu, MenuItem};
use kirie_core::win::{
    create_window, defer, dp, dpf, dpi_of, dwm_set, handler, monitor_of_point, rect_from_win, set_corners,
    set_dark_mode, wheel_delta, x_lparam, y_lparam, BackBuffer, WindowProc, WindowSpec, DWMWA_BORDER_COLOR,
    DWMWCP_ROUNDSMALL,
};
use kirie_core::{clipboard, encode, paths, Color, Image, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GdiFlush, InvalidateRect, SetBrushOrgEx, SetStretchBltMode, StretchBlt, COLORONCOLOR,
    HALFTONE, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_ADD, VK_CONTROL, VK_ESCAPE, VK_OEM_MINUS, VK_OEM_PLUS, VK_SUBTRACT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowRect, IsWindow, KillTimer, PostMessageW,
    SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_DBLCLKS, CS_DROPSHADOW,
    GWL_EXSTYLE, IDC_SIZEALL, LWA_ALPHA, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_SHOW, WM_CAPTURECHANGED,
    WM_CLOSE, WM_CONTEXTMENU, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_TIMER, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::actions;

/// Zoom range of a pin (10 % – 400 %).
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 4.0;
/// Opacity range, in percent.
const MIN_OPACITY: u32 = 20;
const MAX_OPACITY: u32 = 100;
/// The window never gets smaller than this (physical pixels), whatever the zoom.
const MIN_SIDE: i32 = 24;
/// `MK_CONTROL` in the `WPARAM` of `WM_MOUSEWHEEL`.
const MK_CONTROL: usize = 0x0008;
/// Hides the zoom / opacity badge.
const TIMER_BADGE: usize = 1;

thread_local! {
    static PINS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
}

struct PinStrings {
    pin: &'static str,
    copy: &'static str,
    save_as: &'static str,
    open_in_editor: &'static str,
    reset_size: &'static str,
    close: &'static str,
    close_all: &'static str,
    opacity: &'static str,
}

static ES: PinStrings = PinStrings {
    pin: "Fijar en pantalla",
    copy: "Copiar",
    save_as: "Guardar como…",
    open_in_editor: "Abrir en el editor",
    reset_size: "Restablecer tamaño",
    close: "Cerrar",
    close_all: "Cerrar todas las fijadas",
    opacity: "Opacidad",
};

static EN: PinStrings = PinStrings {
    pin: "Pin to screen",
    copy: "Copy",
    save_as: "Save as…",
    open_in_editor: "Open in editor",
    reset_size: "Reset size",
    close: "Close",
    close_all: "Close all pinned",
    opacity: "Opacity",
};

fn strings() -> &'static PinStrings {
    match lang() {
        Lang::Es => &ES,
        Lang::En => &EN,
    }
}

/// "Pin to screen", for the menus that offer it.
pub fn label() -> &'static str {
    strings().pin
}

/// Next zoom after `notches` wheel steps (10 % each). Crossing 100 % stops there once, so the
/// 1:1 size is easy to get back to.
pub fn next_zoom(cur: f32, notches: f32) -> f32 {
    let z = cur * 1.1f32.powf(notches);
    let z = if (cur < 1.0 && z > 1.0) || (cur > 1.0 && z < 1.0) { 1.0 } else { z };
    z.clamp(MIN_ZOOM, MAX_ZOOM)
}

/// Next opacity (percent) after `notches` wheel steps of 10 points.
pub fn next_opacity(cur: u32, notches: i32) -> u32 {
    (cur as i32 + notches * 10).clamp(MIN_OPACITY as i32, MAX_OPACITY as i32) as u32
}

/// Window size of an `iw`×`ih` image shown at `zoom`.
fn scaled_size(iw: u32, ih: u32, zoom: f32) -> (i32, i32) {
    (
        ((iw as f32 * zoom).round() as i32).max(MIN_SIDE),
        ((ih as f32 * zoom).round() as i32).max(MIN_SIDE),
    )
}

struct Pin {
    /// The pinned image as given (copy, save and the editor use it).
    image: Image,
    /// The image, made opaque, in a memory DC: the source of every `StretchBlt`.
    src: BackBuffer,
    buf: BackBuffer,
    text: TextRenderer,
    pal: Palette,
    zoom: f32,
    /// Percent.
    opacity: u32,
    /// Cursor and window position (screen) when a drag started.
    drag: Option<(POINT, POINT)>,
    /// Transient "150 %" / "Opacity 60 %" label.
    badge: Option<String>,
}

/// Pins `image` on screen with its top-left corner at `origin` (screen pixels), or centred on
/// the cursor. Returns the new window (null on failure).
pub fn show(image: Image, origin: Option<(i32, i32)>) -> HWND {
    if image.is_empty() {
        return null_mut();
    }
    let (iw, ih) = (image.width, image.height);
    let mut cur = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut cur) };
    let (ax, ay) = origin.unwrap_or((cur.x, cur.y));
    let (work, _) = monitor_of_point(ax, ay);
    // A snip larger than the work area starts scaled down to fit in it.
    let fit = (work.w as f32 * 0.9 / iw as f32).min(work.h as f32 * 0.9 / ih as f32);
    let zoom = fit.clamp(MIN_ZOOM, 1.0);
    let (w, h) = scaled_size(iw, ih, zoom);
    let (x, y) = match origin {
        Some(o) if zoom >= 1.0 => o,
        _ => (cur.x - w / 2, cur.y - h / 2),
    };
    let x = x.clamp(work.x, (work.right() - w).max(work.x));
    let y = y.clamp(work.y, (work.bottom() - h).max(work.y));

    let pal = current_palette();
    let mut src = BackBuffer::new();
    src.ensure(iw as i32, ih as i32);
    let opaque = if image.has_transparency() { image.flatten(pal.window) } else { image.clone() };
    {
        let px = src.pixels();
        if px.len() == opaque.pixels.len() {
            px.copy_from_slice(&opaque.pixels);
        }
    }
    let state = Pin {
        image,
        src,
        buf: BackBuffer::new(),
        text: TextRenderer::new(),
        pal,
        zoom,
        opacity: MAX_OPACITY,
        drag: None,
        badge: None,
    };
    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.Pin",
            title: "Kirie",
            style: WS_POPUP,
            ex_style: WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            rect: Rect::new(x, y, w, h),
            parent: null_mut(),
            cursor: IDC_SIZEALL,
            icon: null_mut(),
            class_style: CS_DROPSHADOW | CS_DBLCLKS,
        },
        state,
    );
    if hwnd.is_null() {
        return hwnd;
    }
    set_corners(hwnd, DWMWCP_ROUNDSMALL);
    set_dark_mode(hwnd, pal.dark);
    dwm_set(hwnd, DWMWA_BORDER_COLOR, pal.flyout_border.colorref());
    PINS.with(|p| p.borrow_mut().push(hwnd));
    unsafe { ShowWindow(hwnd, SW_SHOW) };
    kirie_core::win::force_foreground(hwnd);
    hwnd
}

/// Closes every pinned image.
pub fn close_all() {
    for h in PINS.with(|p| p.borrow().clone()) {
        unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
    }
}

fn with_pin<R>(hwnd: HWND, f: impl FnOnce(&mut Pin) -> R) -> Option<R> {
    unsafe {
        if IsWindow(hwnd) == 0 {
            return None;
        }
        handler::<Pin>(hwnd).map(f)
    }
}

fn ctrl() -> bool {
    unsafe { GetKeyState(VK_CONTROL as i32) < 0 }
}

fn window_rect(hwnd: HWND) -> Rect {
    let mut r: RECT = unsafe { zeroed() };
    unsafe { GetWindowRect(hwnd, &mut r) };
    rect_from_win(&r)
}

fn invalidate(hwnd: HWND) {
    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
}

impl Pin {
    fn paint(&mut self, hwnd: HWND) {
        unsafe {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let r = rect_from_win(&rc);
            self.buf.ensure(r.w, r.h);
            let (iw, ih) = self.src.size();
            let dc = self.buf.dc();
            // Nearest neighbour keeps pixels crisp when enlarging; halftone filters reductions.
            if self.zoom >= 1.0 {
                SetStretchBltMode(dc, COLORONCOLOR);
            } else {
                SetStretchBltMode(dc, HALFTONE);
                SetBrushOrgEx(dc, 0, 0, null_mut());
            }
            StretchBlt(dc, 0, 0, r.w, r.h, self.src.dc(), 0, 0, iw, ih, SRCCOPY);
            GdiFlush();
            let d = dpi_of(hwnd);
            let pal = self.pal;
            {
                let mut c = self.buf.canvas();
                // Thin frame so the pin stands out from what it covers (DWM adds one on Windows 11).
                let t = dp(1.0, d).max(1);
                let edge = pal.flyout_border;
                c.fill_rect(Rect::new(0, 0, r.w, t), edge);
                c.fill_rect(Rect::new(0, r.h - t, r.w, t), edge);
                c.fill_rect(Rect::new(0, t, t, r.h - 2 * t), edge);
                c.fill_rect(Rect::new(r.w - t, t, t, r.h - 2 * t), edge);
                if let Some(label) = &self.badge {
                    let size = dp(12.0, d);
                    let (tw, _) = self.text.measure(label, size, SEMIBOLD);
                    let (bw, bh) = (tw + dp(16.0, d), dp(24.0, d));
                    let m = dp(6.0, d);
                    if bw + 2 * m <= r.w && bh + 2 * m <= r.h {
                        let b = Rect::new(r.w - bw - m, r.h - bh - m, bw, bh);
                        let bg = Color::argb(0xC8, 0x20, 0x20, 0x20);
                        c.fill_round_rect(b.x as f32, b.y as f32, b.w as f32, b.h as f32, dpf(4.0, d), bg);
                        self.text.draw(&mut c, label, b, size, SEMIBOLD, Color::WHITE, Align::Center);
                    }
                }
            }
            self.buf.present(hdc, r);
            EndPaint(hwnd, &ps);
        }
    }

    fn flash(&mut self, hwnd: HWND, label: String) {
        self.badge = Some(label);
        unsafe { SetTimer(hwnd, TIMER_BADGE, 1200, None) };
        invalidate(hwnd);
    }

    /// Zooms to `z`, keeping the screen point `anchor` over the same image pixel.
    fn set_zoom(&mut self, hwnd: HWND, z: f32, anchor: (i32, i32)) {
        let z = z.clamp(MIN_ZOOM, MAX_ZOOM);
        let wr = window_rect(hwnd);
        let (w, h) = scaled_size(self.image.width, self.image.height, z);
        let fx = (anchor.0 - wr.x) as f32 / wr.w.max(1) as f32;
        let fy = (anchor.1 - wr.y) as f32 / wr.h.max(1) as f32;
        let x = anchor.0 - (fx * w as f32).round() as i32;
        let y = anchor.1 - (fy * h as f32).round() as i32;
        self.zoom = z;
        unsafe { SetWindowPos(hwnd, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
        self.flash(hwnd, format!("{:.0} %", z * 100.0));
    }

    fn zoom_by(&mut self, hwnd: HWND, notches: f32, anchor: Option<(i32, i32)>) {
        let anchor = anchor.unwrap_or_else(|| window_rect(hwnd).center());
        let z = next_zoom(self.zoom, notches);
        self.set_zoom(hwnd, z, anchor);
    }

    fn set_opacity(&mut self, hwnd: HWND, opacity: u32) {
        self.opacity = opacity.clamp(MIN_OPACITY, MAX_OPACITY);
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let layered = WS_EX_LAYERED as isize;
            if self.opacity < MAX_OPACITY {
                if ex & layered == 0 {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | layered);
                }
                let alpha = (self.opacity * 255 / 100) as u8;
                SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
            } else if ex & layered != 0 {
                // Fully opaque again: a normal window keeps the rounded corners.
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !layered);
            }
        }
        self.flash(hwnd, format!("{} {} %", strings().opacity, self.opacity));
    }

    fn key(&mut self, hwnd: HWND, vk: u32) -> bool {
        if vk == VK_ESCAPE as u32 {
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
            return true;
        }
        if !ctrl() {
            return false;
        }
        match vk {
            0x43 => {
                clipboard::copy_image(hwnd, &self.image);
            }
            0x53 => defer(move || save_as(hwnd)),
            0x30 | 0x60 => {
                let c = window_rect(hwnd).center();
                self.set_zoom(hwnd, 1.0, c);
            }
            v if v == VK_OEM_PLUS as u32 || v == VK_ADD as u32 => self.zoom_by(hwnd, 1.0, None),
            v if v == VK_OEM_MINUS as u32 || v == VK_SUBTRACT as u32 => self.zoom_by(hwnd, -1.0, None),
            _ => return false,
        }
        true
    }
}

impl WindowProc for Pin {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                self.paint(hwnd);
                Some(0)
            }
            WM_LBUTTONDOWN => {
                let mut cur = POINT { x: 0, y: 0 };
                unsafe { GetCursorPos(&mut cur) };
                let wr = window_rect(hwnd);
                self.drag = Some((cur, POINT { x: wr.x, y: wr.y }));
                unsafe { SetCapture(hwnd) };
                Some(0)
            }
            WM_MOUSEMOVE => {
                if let Some((start, origin)) = self.drag {
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut cur);
                        SetWindowPos(
                            hwnd,
                            null_mut(),
                            origin.x + cur.x - start.x,
                            origin.y + cur.y - start.y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                if self.drag.take().is_some() {
                    unsafe { ReleaseCapture() };
                }
                Some(0)
            }
            WM_CAPTURECHANGED => {
                self.drag = None;
                Some(0)
            }
            WM_LBUTTONDBLCLK => {
                unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
                Some(0)
            }
            WM_CONTEXTMENU => {
                // From the keyboard (Shift+F10, menu key) the position is -1, -1.
                let (x, y) = if lp == -1 {
                    let r = window_rect(hwnd);
                    (r.x + dp(8.0, dpi_of(hwnd)), r.y + dp(8.0, dpi_of(hwnd)))
                } else {
                    (x_lparam(lp), y_lparam(lp))
                };
                defer(move || context_menu(hwnd, x, y));
                Some(0)
            }
            WM_MOUSEWHEEL => {
                let notches = wheel_delta(wp) as f32 / 120.0;
                if wp & MK_CONTROL != 0 {
                    let steps = (if notches > 0.0 { notches.ceil() } else { notches.floor() }) as i32;
                    let o = next_opacity(self.opacity, steps);
                    self.set_opacity(hwnd, o);
                } else {
                    self.zoom_by(hwnd, notches, Some((x_lparam(lp), y_lparam(lp))));
                }
                Some(0)
            }
            WM_KEYDOWN => {
                if self.key(hwnd, wp as u32) {
                    Some(0)
                } else {
                    None
                }
            }
            WM_TIMER if wp == TIMER_BADGE => {
                unsafe { KillTimer(hwnd, TIMER_BADGE) };
                self.badge = None;
                invalidate(hwnd);
                Some(0)
            }
            // The image keeps its physical size on monitors with another scale.
            WM_DPICHANGED => Some(0),
            WM_NCDESTROY => {
                PINS.with(|p| p.borrow_mut().retain(|h| *h != hwnd));
                None
            }
            _ => None,
        }
    }
}

const MENU_COPY: u32 = 1;
const MENU_SAVE: u32 = 2;
const MENU_EDIT: u32 = 3;
const MENU_RESET: u32 = 4;
const MENU_CLOSE: u32 = 5;
const MENU_CLOSE_ALL: u32 = 6;

fn context_menu(hwnd: HWND, x: i32, y: i32) {
    let Some(pal) = with_pin(hwnd, |p| p.pal) else { return };
    let s = strings();
    let several = PINS.with(|p| p.borrow().len()) > 1;
    let items = vec![
        MenuItem::new(MENU_COPY, s.copy).icon(Icon::Copy).shortcut("Ctrl+C"),
        MenuItem::new(MENU_SAVE, s.save_as).icon(Icon::Save).shortcut("Ctrl+S"),
        MenuItem::new(MENU_EDIT, s.open_in_editor).icon(Icon::Pen),
        MenuItem::separator(),
        MenuItem::new(MENU_RESET, s.reset_size).shortcut("Ctrl+0"),
        MenuItem::separator(),
        MenuItem::new(MENU_CLOSE, s.close).icon(Icon::Close).shortcut("Esc"),
        MenuItem::new(MENU_CLOSE_ALL, s.close_all).enabled(several),
    ];
    let chosen = show_menu(hwnd, Rect::new(x, y, 1, 1), items, pal, dpi_of(hwnd));
    match chosen {
        Some(MENU_COPY) => {
            with_pin(hwnd, |p| clipboard::copy_image(hwnd, &p.image));
        }
        Some(MENU_SAVE) => save_as(hwnd),
        Some(MENU_EDIT) => {
            if let Some(img) = with_pin(hwnd, |p| p.image.clone()) {
                crate::open(Some(img), None);
            }
        }
        Some(MENU_RESET) => {
            with_pin(hwnd, |p| {
                let c = window_rect(hwnd).center();
                p.set_zoom(hwnd, 1.0, c);
                if p.opacity != MAX_OPACITY {
                    p.set_opacity(hwnd, MAX_OPACITY);
                }
            });
        }
        Some(MENU_CLOSE) => unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        },
        Some(MENU_CLOSE_ALL) => close_all(),
        _ => {}
    }
}

fn save_as(hwnd: HWND) {
    let Some(img) = with_pin(hwnd, |p| p.image.clone()) else { return };
    let Some(path) = actions::save_dialog(hwnd, &paths::timestamp_name(t().file_prefix)) else { return };
    if encode::save(&img, &path).is_err() {
        kirie_core::win::error_box(hwnd, "Kirie", t().save_failed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_stops_at_one_and_clamps() {
        assert!((next_zoom(1.0, 1.0) - 1.1).abs() < 1e-4);
        assert_eq!(next_zoom(0.95, 1.0), 1.0);
        assert_eq!(next_zoom(1.05, -1.0), 1.0);
        assert_eq!(next_zoom(3.9, 5.0), MAX_ZOOM);
        assert_eq!(next_zoom(0.11, -5.0), MIN_ZOOM);
    }

    #[test]
    fn opacity_steps_and_clamps() {
        assert_eq!(next_opacity(100, -1), 90);
        assert_eq!(next_opacity(100, 1), 100);
        assert_eq!(next_opacity(30, -3), MIN_OPACITY);
        assert_eq!(next_opacity(50, 2), 70);
    }

    #[test]
    fn size_has_a_minimum() {
        assert_eq!(scaled_size(200, 100, 1.0), (200, 100));
        assert_eq!(scaled_size(200, 100, 2.0), (400, 200));
        assert_eq!(scaled_size(100, 50, 0.1), (MIN_SIDE, MIN_SIDE));
    }
}
