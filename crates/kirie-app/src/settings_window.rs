//! Settings page: Windows 11-style cards with toggles, choices and the snip outline.

use std::cell::Cell;
use std::mem::zeroed;
use std::ptr::{null, null_mut};

use kirie_core::i18n::{t, LangSetting};
use kirie_core::icons;
use kirie_core::settings::{self, Settings};
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::{current_palette, Palette, ThemeMode};
use kirie_core::ui::{popup_recently_closed, show_menu, slider, slider_value, standard_button, toggle, MenuItem};
use kirie_core::win::{
    create_window, defer, dp, dpf, dpi_of, force_foreground, handler, monitor_of_point, monitor_of_window,
    rect_from_win, set_backdrop, set_dark_mode, wheel_delta, wide, x_lparam, y_lparam, BackBuffer, WindowProc,
    WindowSpec, DWMSBT_MAINWINDOW, WM_MOUSELEAVE,
};
use kirie_core::{Canvas, Color, Rect, VERSION};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, ClientToScreen, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, IsIconic, IsWindow, LoadCursorW, PostMessageW, SetCursor, SetWindowPos,
    SetWindowTextW, ShowWindow, IDC_ARROW, IDC_HAND, MINMAXINFO, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE, SW_SHOW,
    SW_SHOWNORMAL, WM_APP, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_SETCURSOR, WM_SIZE, WS_OVERLAPPEDWINDOW,
};

const WM_APP_REFRESH: u32 = WM_APP + 30;
const REPO_URL: &str = "https://github.com/Joansitoh/kirie";

const OUTLINE_COLORS: [Color; 8] = [
    Color::hex(0xE81123),
    Color::hex(0xFF8C00),
    Color::hex(0xFFB900),
    Color::hex(0x107C10),
    Color::hex(0x0078D4),
    Color::hex(0x8764B8),
    Color::hex(0x7A7574),
    Color::hex(0x000000),
];

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(null_mut()) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    HkWin,
    HkPrt,
    HkRec,
    AutoCopy,
    AutoSave,
    AskSave,
    Multi,
    Toast,
    Outline,
    Startup,
    RecAutoSave,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ctl {
    Toggle(Key),
    Theme,
    Lang,
    Swatch(usize),
    Width,
    Link,
    OpenFolder,
}

enum Kind {
    Title(&'static str),
    Section(&'static str),
    Card {
        title: &'static str,
        desc: &'static str,
        ctl: Ctl,
        ctl_rect: Rect,
        top: bool,
        bottom: bool,
    },
    Swatches {
        label: &'static str,
        rects: Vec<Rect>,
        bottom: bool,
    },
    Width {
        label: &'static str,
        track: Rect,
    },
    /// Where recordings are saved, with an "Open folder" button.
    Folder {
        label: &'static str,
        path: String,
        button: Rect,
    },
    About {
        link: Rect,
    },
}

struct Elem {
    rect: Rect,
    kind: Kind,
}

struct SettingsWindow {
    dpi: u32,
    pal: Palette,
    mica: bool,
    size: (i32, i32),
    scroll: i32,
    content_h: i32,
    elems: Vec<Elem>,
    hits: Vec<(Rect, Ctl)>,
    hover: Option<Ctl>,
    dragging_width: bool,
    tracking: bool,
    text: TextRenderer,
    buf: Option<BackBuffer>,
}

fn key_value(s: &Settings, k: Key) -> bool {
    match k {
        Key::HkWin => s.hotkey_win_shift_s,
        Key::HkPrt => s.hotkey_print_screen,
        Key::HkRec => s.hotkey_record,
        Key::AutoCopy => s.auto_copy,
        Key::AutoSave => s.auto_save,
        Key::AskSave => s.ask_save,
        Key::Multi => s.multiple_windows,
        Key::Toast => s.show_toast,
        Key::Outline => s.outline,
        Key::Startup => s.start_with_windows,
        Key::RecAutoSave => s.record_auto_save,
    }
}

fn flip(k: Key) {
    settings::update(|s| {
        let v = match k {
            Key::HkWin => &mut s.hotkey_win_shift_s,
            Key::HkPrt => &mut s.hotkey_print_screen,
            Key::HkRec => &mut s.hotkey_record,
            Key::AutoCopy => &mut s.auto_copy,
            Key::AutoSave => &mut s.auto_save,
            Key::AskSave => &mut s.ask_save,
            Key::Multi => &mut s.multiple_windows,
            Key::Toast => &mut s.show_toast,
            Key::Outline => &mut s.outline,
            Key::Startup => &mut s.start_with_windows,
            Key::RecAutoSave => &mut s.record_auto_save,
        };
        *v = !*v;
    });
}

fn theme_label(m: ThemeMode) -> &'static str {
    let s = t();
    match m {
        ThemeMode::System => s.theme_system,
        ThemeMode::Light => s.theme_light,
        ThemeMode::Dark => s.theme_dark,
    }
}

fn lang_label(l: LangSetting) -> &'static str {
    match l {
        LangSetting::System => t().lang_system,
        LangSetting::Es => "Español",
        LangSetting::En => "English",
    }
}

fn title_text() -> String {
    format!("{} - Kirie", t().settings)
}

/// Opens the settings window (or brings the open one to the front).
pub fn open(owner: HWND) {
    let existing = WINDOW.with(|w| w.get());
    if !existing.is_null() && unsafe { IsWindow(existing) } != 0 {
        unsafe {
            if IsIconic(existing) != 0 {
                ShowWindow(existing, SW_RESTORE);
            }
        }
        force_foreground(existing);
        return;
    }
    let work = if !owner.is_null() && unsafe { IsWindow(owner) } != 0 {
        monitor_of_window(owner).0
    } else {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut pt) };
        monitor_of_point(pt.x, pt.y).0
    };
    let state = SettingsWindow {
        dpi: 96,
        pal: current_palette(),
        mica: false,
        size: (0, 0),
        scroll: 0,
        content_h: 0,
        elems: Vec::new(),
        hits: Vec::new(),
        hover: None,
        dragging_width: false,
        tracking: false,
        text: TextRenderer::new(),
        buf: None,
    };
    let title = title_text();
    let hwnd = create_window(
        &WindowSpec {
            class: "Kirie.Settings",
            title: &title,
            style: WS_OVERLAPPEDWINDOW,
            ex_style: 0,
            rect: Rect::new(work.x + work.w / 4, work.y + work.h / 8, work.w / 2, work.h * 3 / 4),
            parent: null_mut(),
            cursor: IDC_ARROW,
            icon: kirie_core::ui::hicon_from_image(&icons::app_logo(32)),
            class_style: 0,
        },
        state,
    );
    if hwnd.is_null() {
        return;
    }
    WINDOW.with(|w| w.set(hwnd));
    let dpi = dpi_of(hwnd);
    if let Some(s) = unsafe { handler::<SettingsWindow>(hwnd) } {
        s.dpi = dpi;
        s.mica = set_backdrop(hwnd, DWMSBT_MAINWINDOW);
        set_dark_mode(hwnd, s.pal.dark);
    }
    let w = dp(720.0, dpi).min(work.w);
    let h = dp(780.0, dpi).min(work.h);
    unsafe {
        SetWindowPos(
            hwnd,
            null_mut(),
            work.x + (work.w - w) / 2,
            work.y + (work.h - h) / 2,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        ShowWindow(hwnd, SW_SHOW);
    }
    force_foreground(hwnd);
}

/// Re-applies theme and language to the settings window, if open.
pub fn refresh() {
    let h = WINDOW.with(|w| w.get());
    if !h.is_null() {
        unsafe {
            PostMessageW(h, WM_APP_REFRESH, 0, 0);
        }
    }
}

fn invalidate(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}

impl SettingsWindow {
    fn card_fill(&self) -> Color {
        if self.pal.dark {
            Color::argb(0x0D, 0xFF, 0xFF, 0xFF)
        } else {
            Color::argb(0xB3, 0xFF, 0xFF, 0xFF)
        }
    }

    fn card_border(&self) -> Color {
        if self.pal.dark {
            Color::argb(0x30, 0x00, 0x00, 0x00)
        } else {
            Color::argb(0x10, 0x00, 0x00, 0x00)
        }
    }

    fn push_section(&mut self, x: i32, y: &mut i32, w: i32, label: &'static str) {
        let d = self.dpi;
        *y += dp(16.0, d);
        self.elems.push(Elem { rect: Rect::new(x, *y, w, dp(24.0, d)), kind: Kind::Section(label) });
        *y += dp(30.0, d);
    }

    /// A card row. `top`/`bottom` say whether its corners are rounded (grouped rows share edges).
    fn push_card(
        &mut self,
        x: i32,
        y: &mut i32,
        w: i32,
        (title, desc): (&'static str, &'static str),
        ctl: Ctl,
        (top, bottom): (bool, bool),
    ) {
        let d = self.dpi;
        let h = if desc.is_empty() { dp(52.0, d) } else { dp(66.0, d) };
        let card = Rect::new(x, *y, w, h);
        let ctl_rect = match ctl {
            Ctl::Toggle(_) => {
                let (tw, th) = (dp(40.0, d), dp(20.0, d));
                Rect::new(card.right() - dp(18.0, d) - tw, card.y + (h - th) / 2, tw, th)
            }
            _ => {
                let (cw, ch) = (dp(200.0, d).min(w / 2), dp(32.0, d));
                Rect::new(card.right() - dp(16.0, d) - cw, card.y + (h - ch) / 2, cw, ch)
            }
        };
        self.hits.push((card, ctl));
        self.elems.push(Elem { rect: card, kind: Kind::Card { title, desc, ctl, ctl_rect, top, bottom } });
        *y += h + if bottom { dp(4.0, d) } else { 1 };
    }

    fn layout(&mut self) {
        let d = self.dpi;
        let s = t();
        let st = settings::current();
        self.elems.clear();
        self.hits.clear();
        let margin = dp(28.0, d);
        let w = (self.size.0 - 2 * margin).clamp(dp(240.0, d).min(self.size.0.max(1)), dp(1000.0, d));
        let x = ((self.size.0 - w) / 2).max(0);
        let mut y = dp(16.0, d);
        self.elems.push(Elem { rect: Rect::new(x, y, w, dp(40.0, d)), kind: Kind::Title(s.settings) });
        y += dp(44.0, d);
        let single = (true, true);

        self.push_section(x, &mut y, w, s.sec_shortcuts);
        self.push_card(x, &mut y, w, (s.hk_win, s.hk_win_desc), Ctl::Toggle(Key::HkWin), single);
        self.push_card(x, &mut y, w, (s.hk_prt, s.hk_prt_desc), Ctl::Toggle(Key::HkPrt), single);
        let rs = kirie_record::strings::s();
        self.push_card(x, &mut y, w, (rs.hk_record, rs.hk_record_desc), Ctl::Toggle(Key::HkRec), single);

        self.push_section(x, &mut y, w, s.sec_snipping);
        self.push_card(x, &mut y, w, (s.auto_copy, s.auto_copy_desc), Ctl::Toggle(Key::AutoCopy), single);
        self.push_card(x, &mut y, w, (s.auto_save, s.auto_save_desc), Ctl::Toggle(Key::AutoSave), single);
        self.push_card(x, &mut y, w, (s.ask_save, s.ask_save_desc), Ctl::Toggle(Key::AskSave), single);
        self.push_card(x, &mut y, w, (s.multi_windows, s.multi_windows_desc), Ctl::Toggle(Key::Multi), single);
        self.push_card(x, &mut y, w, (s.show_toast, s.show_toast_desc), Ctl::Toggle(Key::Toast), single);
        self.push_card(x, &mut y, w, (s.outline, s.outline_desc), Ctl::Toggle(Key::Outline), (true, !st.outline));
        if st.outline {
            // Colour swatches.
            let h = dp(56.0, d);
            let r = Rect::new(x, y, w, h);
            let sz = dp(28.0, d);
            let gap = dp(8.0, d);
            let n = OUTLINE_COLORS.len() as i32;
            let mut sx = r.right() - dp(16.0, d) - n * sz - (n - 1) * gap;
            let mut rects = Vec::new();
            for i in 0..OUTLINE_COLORS.len() {
                let sr = Rect::new(sx, r.y + (h - sz) / 2, sz, sz);
                self.hits.push((sr, Ctl::Swatch(i)));
                rects.push(sr);
                sx += sz + gap;
            }
            self.elems.push(Elem { rect: r, kind: Kind::Swatches { label: s.outline_color, rects, bottom: false } });
            y += h + 1;
            // Thickness slider.
            let r = Rect::new(x, y, w, h);
            let tw = dp(200.0, d).min(w / 2);
            let track = Rect::new(r.right() - dp(64.0, d) - tw, r.y + (h - dp(24.0, d)) / 2, tw, dp(24.0, d));
            self.hits.push((track.inflate(dp(4.0, d)), Ctl::Width));
            self.elems.push(Elem { rect: r, kind: Kind::Width { label: s.outline_width, track } });
            y += h + dp(4.0, d);
        }

        self.push_section(x, &mut y, w, rs.sec_record);
        let auto = st.record_auto_save;
        self.push_card(x, &mut y, w, (rs.auto_save, ""), Ctl::Toggle(Key::RecAutoSave), (true, !auto));
        if auto {
            let h = dp(64.0, d);
            let r = Rect::new(x, y, w, h);
            let (bw, _) = self.text.measure(rs.open_folder, dp(14.0, d), NORMAL);
            let bw = bw + dp(24.0, d);
            let button = Rect::new(r.right() - dp(16.0, d) - bw, r.y + (h - dp(32.0, d)) / 2, bw, dp(32.0, d));
            self.hits.push((button, Ctl::OpenFolder));
            let path = kirie_record::recordings_path().display().to_string();
            self.elems.push(Elem { rect: r, kind: Kind::Folder { label: rs.saved_in, path, button } });
            y += h + dp(4.0, d);
        }

        self.push_section(x, &mut y, w, s.sec_app);
        self.push_card(x, &mut y, w, (s.theme, ""), Ctl::Theme, single);
        self.push_card(x, &mut y, w, (s.language, ""), Ctl::Lang, single);
        self.push_card(x, &mut y, w, (s.startup, s.startup_desc), Ctl::Toggle(Key::Startup), single);

        self.push_section(x, &mut y, w, s.sec_about);
        let h = dp(96.0, d);
        let r = Rect::new(x, y, w, h);
        let (lw, _) = self.text.measure(REPO_URL, dp(13.0, d), NORMAL);
        let link = Rect::new(x + dp(72.0, d), y + dp(64.0, d), lw, dp(20.0, d));
        self.hits.push((link, Ctl::Link));
        self.elems.push(Elem { rect: r, kind: Kind::About { link } });
        y += h + dp(28.0, d);

        self.content_h = y;
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_h - self.size.1).max(0);
        self.scroll = self.scroll.clamp(0, max);
    }

    fn hit(&self, x: i32, y: i32) -> Option<Ctl> {
        let y = y + self.scroll;
        // Later entries (swatches, slider) sit on top of earlier ones.
        self.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, c)| *c)
    }

    fn anchor(&self, hwnd: HWND, ctl: Ctl) -> Rect {
        let r = self
            .elems
            .iter()
            .find_map(|e| match e.kind {
                Kind::Card { ctl: c, ctl_rect, .. } if c == ctl => Some(ctl_rect),
                _ => None,
            })
            .unwrap_or_default()
            .offset(0, -self.scroll);
        let mut p = POINT { x: r.x, y: r.y };
        unsafe { ClientToScreen(hwnd, &mut p) };
        Rect::new(p.x, p.y, r.w, r.h)
    }

    fn set_width_from(&mut self, x: i32) {
        let Some(track) = self.elems.iter().find_map(|e| match e.kind {
            Kind::Width { track, .. } => Some(track),
            _ => None,
        }) else {
            return;
        };
        let v = 1 + (slider_value(track, x, self.dpi) * 9.0).round() as u32;
        if v != settings::current().outline_width {
            settings::update(|s| s.outline_width = v);
        }
    }

    fn click(&mut self, hwnd: HWND, ctl: Ctl) {
        match ctl {
            Ctl::Toggle(k) => {
                flip(k);
                self.layout();
            }
            Ctl::Swatch(i) => {
                let c = OUTLINE_COLORS[i];
                settings::update(|s| s.outline_color = c);
            }
            Ctl::Theme | Ctl::Lang => {
                if !popup_recently_closed() {
                    let anchor = self.anchor(hwnd, ctl);
                    defer(move || choose(hwnd, ctl, anchor));
                }
            }
            Ctl::Link => {
                let op = wide("open");
                let url = wide(REPO_URL);
                unsafe {
                    ShellExecuteW(hwnd, op.as_ptr(), url.as_ptr(), null(), null(), SW_SHOWNORMAL);
                }
            }
            Ctl::OpenFolder => defer(|| kirie_record::open_folder(&kirie_record::recordings_dir())),
            Ctl::Width => {}
        }
        invalidate(hwnd);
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
                {
                    let mut c = buf.canvas();
                    let bg = if self.mica { 0 } else { self.pal.window.premul() };
                    c.set_rect(Rect::new(0, 0, w, h), bg);
                    self.draw(&mut c);
                }
                buf.present(hdc, Rect::new(0, 0, w, h));
                self.buf = Some(buf);
            }
            EndPaint(hwnd, &ps);
        }
    }

    fn draw_card_bg(&self, c: &mut Canvas, r: Rect, top: bool, bottom: bool, hover: bool) {
        let rad = dpf(4.0, self.dpi);
        let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
        // Square off the shared edge of grouped rows by extending the shape past it under a clip.
        let (ey, eh) = match (top, bottom) {
            (true, true) => (y, h),
            (true, false) => (y, h + rad),
            (false, true) => (y - rad, h + rad),
            (false, false) => (y - rad, h + 2.0 * rad),
        };
        let old = c.clip();
        c.set_clip(r.intersect(&old));
        let fill = if hover { self.card_fill().mix(self.pal.hover, 0.5) } else { self.card_fill() };
        c.fill_round_rect(x, ey, w, eh, rad, fill);
        c.stroke_round_rect(x, ey, w, eh, rad, 1.0, self.card_border());
        c.set_clip(old);
        if !bottom {
            c.fill_rect(Rect::new(r.x + 1, r.bottom() - 1, r.w - 2, 1), self.card_border());
        }
    }

    fn draw(&mut self, c: &mut Canvas) {
        let d = self.dpi;
        let pal = self.pal;
        let st = settings::current();
        let view_h = self.size.1;
        let pad = dp(16.0, d);
        let elems = std::mem::take(&mut self.elems);
        for e in &elems {
            let r = e.rect.offset(0, -self.scroll);
            if r.bottom() < 0 || r.y > view_h {
                continue;
            }
            match &e.kind {
                Kind::Title(s) => {
                    self.text.draw(c, s, r, dp(28.0, d), SEMIBOLD, pal.text, Align::Left);
                }
                Kind::Section(s) => {
                    self.text.draw(c, s, r, dp(14.0, d), SEMIBOLD, pal.text, Align::Left);
                }
                Kind::Card { title, desc, ctl, ctl_rect, top, bottom } => {
                    let hover = self.hover == Some(*ctl);
                    self.draw_card_bg(c, r, *top, *bottom, hover);
                    let cr = ctl_rect.offset(0, -self.scroll);
                    let tx = r.x + pad;
                    let tw = (cr.x - tx - pad).max(0);
                    if desc.is_empty() {
                        self.text.draw(
                            c,
                            title,
                            Rect::new(tx, r.y, tw, r.h),
                            dp(14.0, d),
                            NORMAL,
                            pal.text,
                            Align::Left,
                        );
                    } else {
                        let lh = dp(20.0, d);
                        let ty = r.y + (r.h - 2 * lh) / 2;
                        self.text.draw(c, title, Rect::new(tx, ty, tw, lh), dp(14.0, d), NORMAL, pal.text, Align::Left);
                        self.text.draw(
                            c,
                            desc,
                            Rect::new(tx, ty + lh, tw, lh),
                            dp(12.0, d),
                            NORMAL,
                            pal.text_secondary,
                            Align::Left,
                        );
                    }
                    match ctl {
                        Ctl::Toggle(k) => {
                            toggle(c, cr.x, cr.y, key_value(&st, *k), hover, &pal, d);
                        }
                        _ => {
                            let label =
                                if *ctl == Ctl::Theme { theme_label(st.theme) } else { lang_label(st.language) };
                            let rad = dpf(4.0, d);
                            let fill = if pal.dark {
                                Color::argb(0x0F, 0xFF, 0xFF, 0xFF)
                            } else {
                                Color::argb(0xB3, 0xFF, 0xFF, 0xFF)
                            };
                            let (fx, fy, fw, fh) = (cr.x as f32, cr.y as f32, cr.w as f32, cr.h as f32);
                            c.fill_round_rect(fx, fy, fw, fh, rad, if hover { fill.mix(pal.hover, 0.5) } else { fill });
                            c.stroke_round_rect(fx, fy, fw, fh, rad, 1.0, pal.control_border);
                            let lr = Rect::new(cr.x + dp(11.0, d), cr.y, cr.w - dp(40.0, d), cr.h);
                            self.text.draw(c, label, lr, dp(14.0, d), NORMAL, pal.text, Align::Left);
                            let ar = Rect::new(cr.right() - dp(30.0, d), cr.y, dp(20.0, d), cr.h);
                            icons::draw_centered(c, icons::Icon::ChevronDown, ar, dpf(10.0, d), pal.text_secondary);
                        }
                    }
                }
                Kind::Swatches { label, rects, bottom } => {
                    self.draw_card_bg(c, r, false, *bottom, false);
                    let lr = Rect::new(r.x + pad + dp(40.0, d), r.y, dp(160.0, d), r.h);
                    self.text.draw(c, label, lr, dp(14.0, d), NORMAL, pal.text, Align::Left);
                    for (i, sr) in rects.iter().enumerate() {
                        let sr = sr.offset(0, -self.scroll);
                        let col = OUTLINE_COLORS[i];
                        let (cx, cy) = (sr.x as f32 + sr.w as f32 / 2.0, sr.y as f32 + sr.h as f32 / 2.0);
                        let rad = sr.w as f32 / 2.0;
                        if st.outline_color == col {
                            c.stroke_circle(cx, cy, rad, dpf(2.0, d), pal.accent);
                        } else if self.hover == Some(Ctl::Swatch(i)) {
                            c.stroke_circle(cx, cy, rad, 1.0, pal.text_secondary);
                        }
                        c.fill_circle(cx, cy, rad - dpf(4.0, d), col);
                        c.stroke_circle(cx, cy, rad - dpf(4.0, d), 1.0, pal.control_border);
                    }
                }
                Kind::Width { label, track } => {
                    self.draw_card_bg(c, r, false, true, false);
                    let lr = Rect::new(r.x + pad + dp(40.0, d), r.y, dp(160.0, d), r.h);
                    self.text.draw(c, label, lr, dp(14.0, d), NORMAL, pal.text, Align::Left);
                    let tr = track.offset(0, -self.scroll);
                    let v = st.outline_width.clamp(1, 10);
                    slider(c, tr, (v - 1) as f32 / 9.0, &pal, d);
                    let vr = Rect::new(tr.right() + dp(8.0, d), r.y, dp(40.0, d), r.h);
                    self.text.draw(c, &format!("{v} px"), vr, dp(14.0, d), NORMAL, pal.text_secondary, Align::Left);
                }
                Kind::Folder { label, path, button } => {
                    self.draw_card_bg(c, r, false, true, false);
                    let br = button.offset(0, -self.scroll);
                    let tx = r.x + pad + dp(16.0, d);
                    let tw = (br.x - tx - pad).max(0);
                    let lh = dp(20.0, d);
                    let ty = r.y + (r.h - 2 * lh) / 2;
                    self.text.draw(c, label, Rect::new(tx, ty, tw, lh), dp(14.0, d), NORMAL, pal.text, Align::Left);
                    let pr = Rect::new(tx, ty + lh, tw, lh);
                    self.text.draw(c, path, pr, dp(12.0, d), NORMAL, pal.text_secondary, Align::Left);
                    let hover = self.hover == Some(Ctl::OpenFolder);
                    standard_button(c, &mut self.text, br, kirie_record::strings::s().open_folder, &pal, hover, d);
                }
                Kind::About { link } => {
                    self.draw_card_bg(c, r, true, true, false);
                    let ls = dp(40.0, d);
                    let logo = icons::app_logo(ls as u32);
                    c.blit(&logo.pixels, logo.width as i32, logo.height as i32, r.x + pad, r.y + pad);
                    let tx = r.x + dp(72.0, d);
                    let tw = (r.right() - tx - pad).max(0);
                    let name = format!("Kirie {VERSION}");
                    let nr = Rect::new(tx, r.y + dp(14.0, d), tw, dp(22.0, d));
                    self.text.draw(c, &name, nr, dp(14.0, d), SEMIBOLD, pal.text, Align::Left);
                    let ar = Rect::new(tx, r.y + dp(38.0, d), tw, dp(20.0, d));
                    self.text.draw(c, t().about_text, ar, dp(12.0, d), NORMAL, pal.text_secondary, Align::Left);
                    let lr = link.offset(0, -self.scroll);
                    let col = if self.hover == Some(Ctl::Link) { pal.accent.mix(pal.text, 0.25) } else { pal.accent };
                    self.text.draw(c, REPO_URL, lr, dp(13.0, d), NORMAL, col, Align::Left);
                }
            }
        }
        self.elems = elems;
        // Overlay scrollbar.
        if self.content_h > view_h && view_h > 0 {
            let track_h = view_h - dp(8.0, d);
            let thumb_h = (track_h as f32 * view_h as f32 / self.content_h as f32).max(dpf(32.0, d));
            let max_scroll = (self.content_h - view_h) as f32;
            let ty = dpf(4.0, d) + (track_h as f32 - thumb_h) * (self.scroll as f32 / max_scroll);
            let tx = (self.size.0 - dp(7.0, d)) as f32;
            c.fill_round_rect(tx, ty, dpf(3.0, d), thumb_h, dpf(1.5, d), pal.text_secondary.with_alpha(0x90));
        }
    }
}

impl WindowProc for SettingsWindow {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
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
                invalidate(hwnd);
                Some(0)
            }
            WM_GETMINMAXINFO => {
                let mmi = lp as *mut MINMAXINFO;
                if !mmi.is_null() {
                    let dpi = dpi_of(hwnd);
                    unsafe { (*mmi).ptMinTrackSize = POINT { x: dp(480.0, dpi), y: dp(400.0, dpi) } };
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
            WM_MOUSEMOVE => {
                let (x, y) = (x_lparam(lp), y_lparam(lp));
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
                if self.dragging_width {
                    self.set_width_from(x);
                    invalidate(hwnd);
                    return Some(0);
                }
                let h = self.hit(x, y);
                if h != self.hover {
                    self.hover = h;
                    invalidate(hwnd);
                }
                Some(0)
            }
            WM_SETCURSOR => {
                if (lp & 0xFFFF) as u32 == windows_sys::Win32::UI::WindowsAndMessaging::HTCLIENT
                    && self.hover == Some(Ctl::Link)
                {
                    unsafe { SetCursor(LoadCursorW(null_mut(), IDC_HAND)) };
                    return Some(1);
                }
                None
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if self.hover.is_some() {
                    self.hover = None;
                    invalidate(hwnd);
                }
                Some(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = (x_lparam(lp), y_lparam(lp));
                if self.hit(x, y) == Some(Ctl::Width) {
                    unsafe { SetCapture(hwnd) };
                    self.dragging_width = true;
                    self.set_width_from(x);
                    invalidate(hwnd);
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = (x_lparam(lp), y_lparam(lp));
                if self.dragging_width {
                    self.dragging_width = false;
                    unsafe { ReleaseCapture() };
                } else if let Some(ctl) = self.hit(x, y) {
                    self.click(hwnd, ctl);
                }
                Some(0)
            }
            WM_MOUSEWHEEL => {
                let step = (wheel_delta(wp) as f32 / 120.0 * dpf(64.0, self.dpi)) as i32;
                self.scroll -= step;
                self.clamp_scroll();
                invalidate(hwnd);
                Some(0)
            }
            WM_KEYDOWN if wp as u32 == VK_ESCAPE as u32 => {
                unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
                Some(0)
            }
            WM_APP_REFRESH => {
                self.pal = current_palette();
                set_dark_mode(hwnd, self.pal.dark);
                let title = wide(&title_text());
                unsafe { SetWindowTextW(hwnd, title.as_ptr()) };
                self.layout();
                invalidate(hwnd);
                Some(0)
            }
            WM_NCDESTROY => {
                WINDOW.with(|w| {
                    if w.get() == hwnd {
                        w.set(null_mut());
                    }
                });
                None
            }
            _ => None,
        }
    }
}

/// Theme / language drop-down (runs outside the window procedure).
fn choose(hwnd: HWND, ctl: Ctl, anchor: Rect) {
    let Some((pal, dpi)) = (unsafe { handler::<SettingsWindow>(hwnd) }).map(|s| (s.pal, s.dpi)) else { return };
    let st = settings::current();
    let items: Vec<MenuItem> = if ctl == Ctl::Theme {
        [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System]
            .iter()
            .enumerate()
            .map(|(i, m)| MenuItem::new(i as u32 + 1, theme_label(*m)).checked(*m == st.theme))
            .collect()
    } else {
        [LangSetting::Es, LangSetting::En, LangSetting::System]
            .iter()
            .enumerate()
            .map(|(i, l)| MenuItem::new(i as u32 + 1, lang_label(*l)).checked(*l == st.language))
            .collect()
    };
    let Some(id) = show_menu(hwnd, anchor, items, pal, dpi) else { return };
    if ctl == Ctl::Theme {
        let m = [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System][(id as usize - 1).min(2)];
        settings::update(|s| s.theme = m);
    } else {
        let l = [LangSetting::Es, LangSetting::En, LangSetting::System][(id as usize - 1).min(2)];
        settings::update(|s| s.language = l);
    }
    if unsafe { IsWindow(hwnd) } != 0 {
        invalidate(hwnd);
    }
}
