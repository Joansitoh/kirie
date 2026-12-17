//! Kirie's own notification card (bottom-right corner) with a preview of the snip. Selecting it
//! opens the editor, like the system toast of the Windows snipping experience.

use std::cell::Cell;
use std::mem::zeroed;
use std::path::PathBuf;
use std::ptr::null_mut;

use kirie_core::i18n::t;
use kirie_core::icons::{self, Icon};
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::{current_palette, Palette};
use kirie_core::ui::button_bg;
use kirie_core::win::{
    create_window, dp, dpf, dwm_set, rect_from_win, set_corners, set_dark_mode, x_lparam,
    y_lparam, BackBuffer, WindowProc, WindowSpec, DWMWA_BORDER_COLOR, DWMWCP_ROUND,
};
use kirie_core::{Canvas, Color, Image, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, IsWindow, KillTimer, PostMessageW, SetTimer, ShowWindow, CS_DROPSHADOW,
    IDC_HAND, SW_HIDE, SW_SHOWNOACTIVATE, WM_CLOSE, WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSELEAVE, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_TIMER, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const TIMER_HIDE: usize = 1;
const MA_NOACTIVATE: isize = 3;

thread_local! {
    static TOAST: Cell<HWND> = const { Cell::new(null_mut()) };
}

pub type OnOpen = fn(Image, Option<PathBuf>);

struct Toast {
    image: Option<Image>,
    thumb: Image,
    path: Option<PathBuf>,
    copied: bool,
    on_open: OnOpen,
    dpi: u32,
    pal: Palette,
    buf: BackBuffer,
    text: TextRenderer,
    close_rect: Rect,
    thumb_rect: Rect,
    hover_close: bool,
    tracking: bool,
}

fn layout(dpi: u32, thumb: &Image) -> (i32, i32, Rect, Rect) {
    let w = dp(364.0, dpi);
    let pad = dp(16.0, dpi);
    let close = Rect::new(w - dp(40.0, dpi), dp(8.0, dpi), dp(32.0, dpi), dp(32.0, dpi));
    let top = dp(96.0, dpi);
    let tr = Rect::new((w - thumb.width as i32) / 2, top, thumb.width as i32, thumb.height as i32);
    (w, top + thumb.height as i32 + pad, close, tr)
}

/// Shows (or replaces) the notification.
pub fn show(image: Image, path: Option<PathBuf>, copied: bool, on_open: OnOpen) {
    hide();
    let mons = kirie_capture::monitors();
    let Some(mon) = mons.first().copied() else { return };
    let dpi = mon.dpi;
    let thumb = image.thumbnail(dp(332.0, dpi) as u32, dp(180.0, dpi) as u32);
    let (w, h, close_rect, thumb_rect) = layout(dpi, &thumb);
    let margin = dp(12.0, dpi);
    let rect = Rect::new(mon.work.right() - w - margin, mon.work.bottom() - h - margin, w, h);
    let pal = current_palette();
    let state = Toast {
        image: Some(image),
        thumb,
        path,
        copied,
        on_open,
        dpi,
        pal,
        buf: BackBuffer::new(),
        text: TextRenderer::new(),
        close_rect,
        thumb_rect,
        hover_close: false,
        tracking: false,
    };
    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.Toast",
            title: "Kirie",
            style: WS_POPUP,
            ex_style: WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            rect,
            parent: null_mut(),
            cursor: IDC_HAND,
            icon: null_mut(),
            class_style: CS_DROPSHADOW,
        },
        state,
    );
    if hwnd.is_null() {
        return;
    }
    set_corners(hwnd, DWMWCP_ROUND);
    set_dark_mode(hwnd, pal.dark);
    dwm_set(hwnd, DWMWA_BORDER_COLOR, pal.flyout_border.colorref());
    unsafe {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(hwnd, TIMER_HIDE, 7000, None);
    }
    TOAST.with(|t| t.set(hwnd));
}

/// Closes the notification if it is showing.
pub fn hide() {
    let h = TOAST.with(|t| t.replace(null_mut()));
    if !h.is_null() && unsafe { IsWindow(h) } != 0 {
        unsafe {
            ShowWindow(h, SW_HIDE);
            PostMessageW(h, WM_CLOSE, 0, 0);
        }
    }
}

impl Toast {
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
                let pad = dp(16.0, d);
                // Header: logo + app name.
                let logo = icons::app_logo(dp(16.0, d) as u32);
                c.blit(&logo.pixels, logo.width as i32, logo.height as i32, pad, dp(16.0, d));
                let hr = Rect::new(pad + dp(24.0, d), dp(12.0, d), dp(200.0, d), dp(24.0, d));
                self.text.draw(&mut c, "Kirie", hr, dp(12.0, d), NORMAL, pal.text_secondary, Align::Left);
                button_bg(&mut c, self.close_rect, &pal, self.hover_close, false, false, dpf(4.0, d));
                icons::draw_centered(&mut c, Icon::Close, self.close_rect, dpf(12.0, d), pal.text_secondary);
                let title = if self.copied { t().toast_copied } else { t().toast_saved };
                let tr = Rect::new(pad, dp(44.0, d), r.w - 2 * pad, dp(22.0, d));
                self.text.draw(&mut c, title, tr, dp(14.0, d), SEMIBOLD, pal.text, Align::Left);
                let br = Rect::new(pad, dp(66.0, d), r.w - 2 * pad, dp(20.0, d));
                self.text.draw(&mut c, t().toast_body, br, dp(13.0, d), NORMAL, pal.text_secondary, Align::Left);
                let th = self.thumb_rect;
                c.blit(&self.thumb.pixels, th.w, th.h, th.x, th.y);
                c.stroke_round_rect(
                    th.x as f32 - 1.0,
                    th.y as f32 - 1.0,
                    th.w as f32 + 2.0,
                    th.h as f32 + 2.0,
                    0.0,
                    1.0,
                    pal.divider.mix(Color::BLACK, 0.2),
                );
            }
            self.buf.present(hdc, r);
            EndPaint(hwnd, &ps);
        }
    }
}

impl WindowProc for Toast {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_ERASEBKGND => Some(1),
            WM_PAINT => {
                self.paint(hwnd);
                Some(0)
            }
            WM_MOUSEACTIVATE => Some(MA_NOACTIVATE),
            WM_MOUSEMOVE => {
                if !self.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        TrackMouseEvent(&mut tme);
                        KillTimer(hwnd, TIMER_HIDE);
                    }
                    self.tracking = true;
                }
                let hc = self.close_rect.contains(x_lparam(lp), y_lparam(lp));
                if hc != self.hover_close {
                    self.hover_close = hc;
                    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                }
                Some(0)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.hover_close = false;
                unsafe {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    SetTimer(hwnd, TIMER_HIDE, 4000, None);
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = (x_lparam(lp), y_lparam(lp));
                if !self.close_rect.contains(x, y) {
                    if let Some(img) = self.image.take() {
                        let path = self.path.take();
                        let cb = self.on_open;
                        hide();
                        cb(img, path);
                        return Some(0);
                    }
                }
                hide();
                Some(0)
            }
            WM_TIMER if wp == TIMER_HIDE => {
                hide();
                Some(0)
            }
            WM_NCDESTROY => {
                TOAST.with(|t| {
                    if t.get() == hwnd {
                        t.set(null_mut());
                    }
                });
                None
            }
            _ => None,
        }
    }
}
