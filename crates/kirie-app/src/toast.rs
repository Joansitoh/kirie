//! Kirie's own notification card (bottom-right corner) with a preview of the snip. Selecting it
//! opens the editor, like the system toast of the Windows snipping experience. Text captures get
//! the same card with the copied text. (Recordings open straight in the editor's player.) The
//! first start also shows a welcome card that offers to make Kirie the snipping tool, and missing
//! a snip over an administrator's window, one that offers to run as administrator.

use std::cell::Cell;
use std::mem::zeroed;
use std::path::PathBuf;
use std::ptr::null_mut;

use kirie_core::i18n::{lang, t, Lang};
use kirie_core::icons::{self, Icon};
use kirie_core::settings;
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::{current_palette, Palette};
use kirie_core::ui::{accent_button, button_bg, show_menu_right, standard_button, MenuItem};
use kirie_core::win::{
    create_window, defer, dp, dpf, dwm_set, rect_from_win, set_corners, set_dark_mode, x_lparam, y_lparam, BackBuffer,
    WindowProc, WindowSpec, DWMWA_BORDER_COLOR, DWMWCP_ROUND, WM_MOUSELEAVE,
};
use kirie_core::{Canvas, Color, Image, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, ClientToScreen, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, IsWindow, KillTimer, PostMessageW, SetTimer, ShowWindow, CS_DROPSHADOW, IDC_HAND, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_CLOSE, WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT,
    WM_TIMER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const TIMER_HIDE: usize = 1;
const MA_NOACTIVATE: isize = 3;

thread_local! {
    static TOAST: Cell<HWND> = const { Cell::new(null_mut()) };
}

pub type OnOpen = fn(Image, Option<PathBuf>);
pub type OnOpenText = fn(Image);
/// A question was answered; closing the card counts as no.
pub type OnAnswer = fn(bool);

enum Kind {
    Snip {
        image: Option<Image>,
        path: Option<PathBuf>,
        copied: bool,
        on_open: OnOpen,
    },
    /// Text capture: the recognized text (`None` when nothing was found) and its snip.
    Text {
        text: Option<String>,
        image: Option<Image>,
        on_open: OnOpenText,
    },
    /// Text capture that found QR codes: their copied content, and the address the action
    /// button opens when the content is a single web link.
    Qr {
        content: String,
        url: Option<String>,
        image: Option<Image>,
        on_open: OnOpenText,
    },
    /// First start: make Kirie the snipping tool? Two buttons, no preview, stays until answered.
    Welcome {
        on_answer: OnAnswer,
    },
    /// Run as administrator? Two buttons as well, but it goes away on its own.
    Admin {
        on_answer: OnAnswer,
    },
}

struct Toast {
    kind: Kind,
    thumb: Image,
    dpi: u32,
    pal: Palette,
    buf: BackBuffer,
    text: TextRenderer,
    l: Layout,
    hover: Hit,
    tracking: bool,
    /// The "..." menu is open: keep the card up.
    menu_open: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    None,
    More,
    Close,
    Action,
    /// The second button of a question ("Not now").
    Second,
    Body,
}

/// Card geometry, laid out like a Windows notification: header (logo, name, "...", close),
/// title, wrapped body, a large preview and a full-width button. Without a preview
/// (`preview_h == 0`) the button row is split in two.
#[derive(Clone, Copy)]
struct Layout {
    w: i32,
    h: i32,
    more: Rect,
    close: Rect,
    title: Rect,
    body: Rect,
    preview: Rect,
    action: Rect,
    second: Rect,
}

const CARD_W: f32 = 364.0;
const PAD: f32 = 13.0;
const PREVIEW_H: f32 = 200.0;

fn layout(dpi: u32, text: &mut TextRenderer, body: &str, preview_h: f32) -> Layout {
    let w = dp(CARD_W, dpi);
    let pad = dp(PAD, dpi);
    let bs = dp(32.0, dpi);
    let close = Rect::new(w - dp(6.0, dpi) - bs, dp(6.0, dpi), bs, bs);
    let more = Rect::new(close.x - bs, close.y, bs, bs);
    let inner = w - 2 * pad;
    let title = Rect::new(pad, dp(46.0, dpi), inner, dp(22.0, dpi));
    let (_, bh) = text.measure_wrapped(body, dp(14.0, dpi), NORMAL, inner);
    let body = Rect::new(pad, title.bottom(), inner, bh.max(dp(20.0, dpi)));
    let preview = Rect::new(pad, body.bottom() + dp(8.0, dpi), inner, dp(preview_h, dpi));
    let (action, second) = if preview_h > 0.0 {
        (Rect::new(pad, preview.bottom() + dp(10.0, dpi), inner, bs), Rect::default())
    } else {
        let gap = dp(8.0, dpi);
        let half = (inner - gap) / 2;
        let y = body.bottom() + dp(16.0, dpi);
        (Rect::new(pad, y, half, bs), Rect::new(pad + half + gap, y, inner - half - gap, bs))
    };
    Layout { w, h: action.bottom() + pad, more, close, title, body, preview, action, second }
}

fn strings() -> (&'static str, &'static str, &'static str) {
    match lang() {
        Lang::Es => ("Marcar y compartir", "Desactivar notificaciones de Kirie", "Configuración"),
        Lang::En => ("Markup and share", "Turn off Kirie notifications", "Settings"),
    }
}

fn texts(kind: &Kind) -> (&'static str, &'static str, &'static str) {
    match kind {
        Kind::Snip { copied, .. } => {
            (if *copied { t().toast_copied } else { t().toast_saved }, t().toast_body, strings().0)
        }
        Kind::Text { text, .. } => {
            let st = crate::strings::s();
            match text {
                Some(_) => (st.text_copied, st.text_copied_body, st.open_in_editor),
                None => (st.text_none, st.text_none_body, st.open_in_editor),
            }
        }
        Kind::Qr { url, .. } => {
            let st = crate::strings::s();
            (st.qr_copied, st.qr_copied_body, if url.is_some() { st.open_link } else { st.open_in_editor })
        }
        Kind::Welcome { .. } => {
            let st = crate::strings::s();
            (st.welcome_title, st.welcome_body, st.welcome_yes)
        }
        Kind::Admin { .. } => {
            let st = crate::strings::s();
            (st.admin_title, st.admin_body, st.admin_yes)
        }
    }
}

/// The well shows the copied text instead of the image.
const TEXT_PREVIEW_H: f32 = 112.0;
/// Characters of the copied text shown in the card.
const TEXT_PREVIEW_CHARS: usize = 400;

/// Shows (or replaces) the notification for a text capture.
pub fn show_text(image: Image, text: Option<String>, on_open: OnOpenText) {
    open(Kind::Text { text, image: Some(image.clone()), on_open }, Some(image));
}

/// Shows (or replaces) the notification for a text capture that decoded QR codes.
pub fn show_qr(image: Image, content: String, on_open: OnOpenText) {
    let url = Some(content.trim().to_string()).filter(|c| kirie_editor::is_web_url(c));
    open(Kind::Qr { content, url, image: Some(image.clone()), on_open }, Some(image));
}

/// Shows the first-start card that offers to make Kirie the snipping tool. It stays until one
/// of its buttons or the close button is pressed (closing counts as "not now").
pub fn show_welcome(on_answer: OnAnswer) {
    open(Kind::Welcome { on_answer }, None);
}

/// Explains why Windows answered the shortcut and offers to run as administrator.
pub fn show_admin(on_answer: OnAnswer) {
    open(Kind::Admin { on_answer }, None);
}

/// Shows (or replaces) the notification for a snip.
pub fn show(image: Image, path: Option<PathBuf>, copied: bool, on_open: OnOpen) {
    open(Kind::Snip { image: Some(image), path, copied, on_open }, None);
}

fn open(kind: Kind, frame: Option<Image>) {
    hide();
    let mons = kirie_capture::monitors();
    let Some(mon) = mons.first().copied() else { return };
    let dpi = mon.dpi;
    let mut text = TextRenderer::new();
    let preview_h = match &kind {
        Kind::Text { text: Some(_), .. } | Kind::Qr { .. } => TEXT_PREVIEW_H,
        Kind::Welcome { .. } | Kind::Admin { .. } => 0.0,
        _ => PREVIEW_H,
    };
    let l = layout(dpi, &mut text, texts(&kind).1, preview_h);
    let (tw, th) = (l.preview.w as u32, l.preview.h as u32);
    let thumb = match (&kind, &frame) {
        (Kind::Snip { image: Some(img), .. }, _) => img.thumbnail(tw, th),
        (_, Some(f)) => f.thumbnail(tw, th),
        _ => Image::default(),
    };
    let margin = dp(12.0, dpi);
    let rect = Rect::new(mon.work.right() - l.w - margin, mon.work.bottom() - l.h - margin, l.w, l.h);
    let pal = current_palette();
    let sticky = matches!(kind, Kind::Welcome { .. });
    // More to read and to decide than on the other cards.
    let show_ms = if matches!(kind, Kind::Admin { .. }) { 15_000 } else { 7_000 };
    let state = Toast {
        kind,
        thumb,
        dpi,
        pal,
        buf: BackBuffer::new(),
        text,
        l,
        hover: Hit::None,
        tracking: false,
        menu_open: false,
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
        if !sticky {
            SetTimer(hwnd, TIMER_HIDE, show_ms, None);
        }
    }
    TOAST.with(|t| t.set(hwnd));
}

/// A card is on screen.
pub fn is_showing() -> bool {
    let h = TOAST.with(|t| t.get());
    !h.is_null() && unsafe { IsWindow(h) } != 0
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

/// Closes a question and reports the answer outside the window procedure (it changes
/// settings, which re-applies the shortcuts and the start-up entry).
fn answer(on_answer: OnAnswer, yes: bool) {
    hide();
    defer(move || on_answer(yes));
}

/// The card's "..." menu: pin the snip, turn the notifications off, or open the settings.
fn more_menu(hwnd: HWND, anchor: Rect, pal: Palette, dpi: u32) {
    let (_, off, settings_label) = strings();
    // Snips can also be pinned on screen.
    let snip = if unsafe { IsWindow(hwnd) } != 0 {
        unsafe { kirie_core::win::handler::<Toast>(hwnd) }.and_then(|toast| match &toast.kind {
            Kind::Snip { image: Some(img), .. } => Some(img.clone()),
            _ => None,
        })
    } else {
        None
    };
    let mut items = Vec::new();
    if snip.is_some() {
        items.push(MenuItem::new(3, kirie_editor::pin_label()).icon(Icon::Pin));
        items.push(MenuItem::separator());
    }
    items.extend([
        MenuItem::new(1, off).icon(Icon::Close),
        MenuItem::separator(),
        MenuItem::new(2, settings_label).icon(Icon::Settings),
    ]);
    let chosen = show_menu_right(hwnd, anchor, items, pal, dpi);
    match chosen {
        Some(3) => {
            hide();
            if let Some(img) = snip {
                crate::host::pin_snip(img);
            }
        }
        Some(1) => {
            settings::update(|s| s.show_toast = false);
            hide();
        }
        Some(2) => {
            hide();
            crate::host::execute(crate::host::Command::Settings);
        }
        _ => {
            if unsafe { IsWindow(hwnd) } != 0 {
                if let Some(toast) = unsafe { kirie_core::win::handler::<Toast>(hwnd) } {
                    toast.menu_open = false;
                }
                unsafe { SetTimer(hwnd, TIMER_HIDE, 4000, None) };
            }
        }
    }
}

impl Toast {
    /// The welcome card waits for an answer: no hiding on its own.
    fn is_welcome(&self) -> bool {
        matches!(self.kind, Kind::Welcome { .. })
    }

    /// Two buttons, no preview and no "..." menu.
    fn is_question(&self) -> bool {
        matches!(self.kind, Kind::Welcome { .. } | Kind::Admin { .. })
    }

    fn hit(&self, x: i32, y: i32) -> Hit {
        let l = &self.l;
        if l.close.contains(x, y) {
            Hit::Close
        } else if l.more.contains(x, y) && !self.is_question() {
            Hit::More
        } else if l.action.contains(x, y) {
            Hit::Action
        } else if l.second.contains(x, y) {
            Hit::Second
        } else if x >= 0 && y >= 0 && x < l.w && y < l.h {
            Hit::Body
        } else {
            Hit::None
        }
    }

    fn screen_rect(&self, hwnd: HWND, r: Rect) -> Rect {
        let mut p = POINT { x: r.x, y: r.y };
        unsafe { ClientToScreen(hwnd, &mut p) };
        Rect::new(p.x, p.y, r.w, r.h)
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
            let question = self.is_question();
            {
                let mut c: Canvas = self.buf.canvas();
                c.clear(pal.flyout);
                let l = self.l;
                let rad = dpf(4.0, d);
                // Header: logo + app name, then "..." and close.
                let logo = icons::app_logo(dp(16.0, d) as u32);
                c.blit(&logo.pixels, logo.width as i32, logo.height as i32, dp(PAD, d), dp(14.0, d));
                let hr = Rect::new(dp(PAD, d) + dp(28.0, d), dp(10.0, d), dp(200.0, d), dp(24.0, d));
                self.text.draw(&mut c, "Kirie", hr, dp(12.0, d), NORMAL, pal.text, Align::Left);
                if !question {
                    button_bg(&mut c, l.more, &pal, self.hover == Hit::More, false, false, rad);
                    icons::draw_centered(&mut c, Icon::More, l.more, dpf(14.0, d), pal.text);
                }
                button_bg(&mut c, l.close, &pal, self.hover == Hit::Close, false, false, rad);
                icons::draw_centered(&mut c, Icon::Close, l.close, dpf(12.0, d), pal.text);
                let (title, body, action) = texts(&self.kind);
                self.text.draw(&mut c, title, l.title, dp(14.0, d), SEMIBOLD, pal.text, Align::Left);
                self.text.draw_wrapped(&mut c, body, l.body, dp(14.0, d), NORMAL, pal.text_secondary);
                if question {
                    accent_button(&mut c, &mut self.text, l.action, action, &pal, self.hover == Hit::Action, d);
                    let no = crate::strings::s().welcome_no;
                    standard_button(&mut c, &mut self.text, l.second, no, &pal, self.hover == Hit::Second, d);
                } else {
                    // Preview: the image letterboxed on a dark well.
                    let p = l.preview;
                    let well = if pal.dark { Color::hex(0x0A0A0A) } else { Color::hex(0xE5E5E5) };
                    c.fill_round_rect(p.x as f32, p.y as f32, p.w as f32, p.h as f32, rad, well);
                    let th = Rect::new(
                        p.x + (p.w - self.thumb.width as i32) / 2,
                        p.y + (p.h - self.thumb.height as i32) / 2,
                        self.thumb.width as i32,
                        self.thumb.height as i32,
                    );
                    let copied = match &self.kind {
                        Kind::Text { text: Some(txt), .. } => Some(txt.as_str()),
                        Kind::Qr { content, .. } => Some(content.as_str()),
                        _ => None,
                    };
                    if let Some(copied) = copied {
                        let excerpt: String = copied.chars().take(TEXT_PREVIEW_CHARS).collect();
                        let inner =
                            Rect::new(p.x + dp(12.0, d), p.y + dp(10.0, d), p.w - dp(24.0, d), p.h - dp(20.0, d));
                        c.set_clip(inner);
                        self.text.draw_wrapped(&mut c, excerpt.trim(), inner, dp(13.0, d), NORMAL, pal.text);
                        c.reset_clip();
                    } else {
                        c.blit(&self.thumb.pixels, th.w, th.h, th.x, th.y);
                    }
                    standard_button(&mut c, &mut self.text, l.action, action, &pal, self.hover == Hit::Action, d);
                }
            }
            self.buf.present(hdc, r);
            EndPaint(hwnd, &ps);
        }
    }

    /// The card was clicked outside the close button.
    fn activate(&mut self, x: i32, y: i32) {
        match &mut self.kind {
            Kind::Snip { image, path, on_open, .. } => {
                if let Some(img) = image.take() {
                    let path = path.take();
                    let cb = *on_open;
                    hide();
                    cb(img, path);
                    return;
                }
            }
            Kind::Text { image, on_open, .. } => {
                if let Some(img) = image.take() {
                    let cb = *on_open;
                    hide();
                    // The editor may pump messages while it opens.
                    defer(move || cb(img));
                    return;
                }
            }
            Kind::Qr { url, image, on_open, .. } => {
                if let Some(url) = url.clone().filter(|_| self.l.action.contains(x, y)) {
                    hide();
                    // The shell can pump messages: run it outside this window procedure.
                    defer(move || {
                        kirie_editor::open_url(&url);
                    });
                    return;
                }
                if let Some(img) = image.take() {
                    let cb = *on_open;
                    hide();
                    defer(move || cb(img));
                    return;
                }
            }
            Kind::Welcome { on_answer } | Kind::Admin { on_answer } => {
                let yes = self.l.action.contains(x, y);
                if !yes && !self.l.second.contains(x, y) {
                    // A click on the text is not an answer.
                    return;
                }
                answer(*on_answer, yes);
                return;
            }
        }
        hide();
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
                let h = self.hit(x_lparam(lp), y_lparam(lp));
                if h != self.hover {
                    self.hover = h;
                    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                }
                Some(0)
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.hover = Hit::None;
                unsafe {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    if !self.menu_open && !self.is_welcome() {
                        SetTimer(hwnd, TIMER_HIDE, 4000, None);
                    }
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = (x_lparam(lp), y_lparam(lp));
                match self.hit(x, y) {
                    Hit::Close => match self.kind {
                        Kind::Welcome { on_answer } | Kind::Admin { on_answer } => answer(on_answer, false),
                        _ => hide(),
                    },
                    Hit::More => {
                        self.menu_open = true;
                        unsafe { KillTimer(hwnd, TIMER_HIDE) };
                        let anchor = self.screen_rect(hwnd, self.l.more);
                        let (pal, dpi) = (self.pal, self.dpi);
                        defer(move || more_menu(hwnd, anchor, pal, dpi));
                    }
                    _ => self.activate(x, y),
                }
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
