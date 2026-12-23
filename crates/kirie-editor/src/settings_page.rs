//! The settings page shown inside the editor window, laid out like the Windows 11 Snipping Tool
//! settings: a back button and title, then sections of cards with toggles, expanders (folders,
//! outline colour and thickness, theme and language radio lists) and an "About" block with links.
//!
//! The page paints into a rectangle of the window's client area and keeps the layout of its last
//! paint for hit-testing. Every change goes through [`settings::update`], so the application's
//! change hook applies it (hotkeys, autostart, theme and language refresh).

use std::ptr::null;

use kirie_core::hotkey::{self as hk, Hotkey};
use kirie_core::i18n::{lang, t, Lang, LangSetting};
use kirie_core::settings::{self, GifQuality, NamePattern, Settings, ShotFormat, VideoCopy};
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::{current_palette, Palette, ThemeMode};
use kirie_core::ui::{
    back_arrow, button_bg, chevron, hyperlink, radio, show_menu, slider, slider_value, standard_button, toggle,
    MenuItem,
};
use kirie_core::update::{self, State as UpdateState};
use kirie_core::win::{defer, dp, dpf, wide};
use kirie_core::{paths, Canvas, Color, Rect, VERSION};

use crate::video;
use crate::{actions, strings};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, InvalidateRect};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_UP,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, SW_SHOWNORMAL};

const REPO_URL: &str = "https://github.com/Joansitoh/kirie";
const LICENSE_URL: &str = "https://github.com/Joansitoh/kirie/blob/main/LICENSE";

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

/// Outline thickness range offered by the slider (pixels).
const WIDTH_MIN: u32 = 1;
const WIDTH_MAX: u32 = 10;
const PX_LABELS: [&str; 10] = ["1 px", "2 px", "3 px", "4 px", "5 px", "6 px", "7 px", "8 px", "9 px", "10 px"];

const THEMES: [ThemeMode; 3] = [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System];
const LANGS: [LangSetting; 3] = [LangSetting::Es, LangSetting::En, LangSetting::System];

// Metrics in 96-dpi units, measured on the real settings page.
const MARGIN: f32 = 57.0;
const MAX_CONTENT_W: f32 = 1000.0;
const MIN_CONTENT_W: f32 = 320.0;
const TITLE_Y: f32 = 25.0;
const TITLE_H: f32 = 28.0;
const TITLE_SIZE: f32 = 20.0;
const BACK_W: f32 = 48.0;
/// Distance from the back button's left edge to the title.
const BACK_DX: f32 = 56.0;
const FIRST_SECTION_Y: f32 = 77.0;
const SECTION_H: f32 = 20.0;
const SECTION_TO_CARD: f32 = 29.0;
const SECTION_GAP: f32 = 25.0;
const CARD_H: f32 = 62.0;
const EXPANDER_H: f32 = 64.0;
const CARD_GAP: f32 = 6.0;
const CHILD_GAP: f32 = 1.0;
const CHILD_H: f32 = 64.0;
const RADIO_PAD: f32 = 12.0;
const RADIO_ROW: f32 = 32.0;
const TEXT_X: f32 = 17.0;
const CHILD_TEXT_X: f32 = 33.0;
/// Toggle switch left edge, from the card's right edge.
const TOGGLE_DX: f32 = 185.0;
const TOGGLE_HIT_W: f32 = 128.0;
const TOGGLE_HIT_H: f32 = 40.0;
const CHEVRON_DX: f32 = 25.0;
/// "Open folder" button left edge, from the card's right edge.
const BUTTON_DX: f32 = 178.0;
const BUTTON_W: f32 = 105.0;
const BUTTON_H: f32 = 32.0;
/// Space between the buttons of a folder row.
const BUTTON_GAP: f32 = 8.0;
/// Narrowest drop-down button.
const DROPDOWN_MIN_W: f32 = 120.0;
/// Right edge of child-row controls, from the card's right edge.
const CHILD_RIGHT: f32 = 73.0;
const SWATCH: f32 = 28.0;
const SWATCH_GAP: f32 = 8.0;
const SLIDER_W: f32 = 200.0;
const SLIDER_H: f32 = 24.0;
const SLIDER_LABEL_W: f32 = 48.0;
/// Row of links joined under the "About" card.
const ABOUT_ROW_H: f32 = 44.0;
const LINK_GAP: f32 = 24.0;
const BOTTOM_PAD: f32 = 32.0;
const WHEEL_STEP: f32 = 48.0;

/// What the window should do after an input event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageEvent {
    None,
    Redraw,
    /// Leave the settings page.
    Back,
}

/// A boolean setting shown as a toggle switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    AutoCopy,
    AutoSave,
    AskSave,
    Multi,
    Outline,
    Toast,
    RecAutoSave,
    HkWin,
    HkPrt,
    HkRec,
    HkText,
    HkRepeat,
    Magnifier,
    Startup,
    Monthly,
    SaveEdits,
    ShotPointer,
    RecordPointer,
    AutoUpdate,
}

impl Key {
    fn slot(self, s: &mut Settings) -> &mut bool {
        match self {
            Key::AutoCopy => &mut s.auto_copy,
            Key::AutoSave => &mut s.auto_save,
            Key::AskSave => &mut s.ask_save,
            Key::Multi => &mut s.multiple_windows,
            Key::Outline => &mut s.outline,
            Key::Toast => &mut s.show_toast,
            Key::RecAutoSave => &mut s.record_auto_save,
            Key::HkWin => &mut s.hotkey_win_shift_s,
            Key::HkPrt => &mut s.hotkey_print_screen,
            Key::HkRec => &mut s.hotkey_record,
            Key::HkText => &mut s.hotkey_text,
            Key::HkRepeat => &mut s.hotkey_repeat,
            Key::Magnifier => &mut s.magnifier,
            Key::Startup => &mut s.start_with_windows,
            Key::Monthly => &mut s.monthly_folders,
            Key::SaveEdits => &mut s.save_edits,
            Key::ShotPointer => &mut s.shot_pointer,
            Key::RecordPointer => &mut s.record_pointer,
            Key::AutoUpdate => &mut s.auto_update,
        }
    }

    fn get(self, s: &Settings) -> bool {
        let mut s = s.clone();
        *self.slot(&mut s)
    }
}

/// An action with a customizable shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Snip,
    Record,
    Text,
    Repeat,
}

impl Action {
    const ALL: [Action; 4] = [Action::Snip, Action::Record, Action::Text, Action::Repeat];

    fn keys(self, s: &Settings) -> Hotkey {
        match self {
            Action::Snip => s.snip_keys,
            Action::Record => s.record_keys,
            Action::Text => s.text_keys,
            Action::Repeat => s.repeat_keys,
        }
    }

    fn set_keys(self, s: &mut Settings, k: Hotkey) {
        match self {
            Action::Snip => s.snip_keys = k,
            Action::Record => s.record_keys = k,
            Action::Text => s.text_keys = k,
            Action::Repeat => s.repeat_keys = k,
        }
    }

    fn default_keys(self) -> Hotkey {
        match self {
            Action::Snip => settings::DEFAULT_SNIP_KEYS,
            Action::Record => settings::DEFAULT_RECORD_KEYS,
            Action::Text => settings::DEFAULT_TEXT_KEYS,
            Action::Repeat => settings::DEFAULT_REPEAT_KEYS,
        }
    }

    fn enabled(self, s: &Settings) -> bool {
        match self {
            Action::Snip => s.hotkey_win_shift_s,
            Action::Record => s.hotkey_record,
            Action::Text => s.hotkey_text,
            Action::Repeat => s.hotkey_repeat,
        }
    }

    fn label(self) -> &'static str {
        let es = strings::s();
        match self {
            Action::Snip => es.action_snip,
            Action::Record => es.action_record,
            Action::Text => es.action_text,
            Action::Repeat => t().action_repeat,
        }
    }
}

// Key caps of a shortcut (96-dpi units).
const CAP_H: f32 = 28.0;
const CAP_PAD: f32 = 8.0;
const CAP_GAP: f32 = 4.0;
const CAP_MIN_W: f32 = 28.0;
const CAP_TEXT: f32 = 12.0;
/// Space between the key caps and the toggle switch.
const KEYS_TO_TOGGLE: f32 = 24.0;

/// Widths of the caps of `k` (one per key).
fn cap_widths(k: Hotkey, dpi: u32, measure: &mut dyn FnMut(&str, i32, i32) -> i32) -> Vec<(String, i32)> {
    k.caps()
        .into_iter()
        .map(|c| {
            let w = (measure(&c, dp(CAP_TEXT, dpi), SEMIBOLD) + 2 * dp(CAP_PAD, dpi)).max(dp(CAP_MIN_W, dpi));
            (c, w)
        })
        .collect()
}

/// Where the shortcut keys of a card sit: right-aligned before its toggle.
fn keys_rect(card: Rect, width: i32, dpi: u32) -> Rect {
    let h = dp(CAP_H + 4.0, dpi);
    let right = toggle_rect(card, dpi).x - dp(KEYS_TO_TOGGLE, dpi);
    Rect::new(right - width, card.y + (card.h - h) / 2, width, h)
}

/// Expandable cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Exp {
    Shots,
    Outline,
    Recs,
    Theme,
    Lang,
    /// What "Copy" puts on the clipboard for recordings.
    VideoCopy,
    GifQuality,
}

const EXP_COUNT: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Folder {
    Shots,
    Recs,
}

impl Folder {
    /// The custom folder setting is in use.
    fn is_custom(self, s: &Settings) -> bool {
        match self {
            Folder::Shots => !s.shots_dir.trim().is_empty(),
            Folder::Recs => !s.recs_dir.trim().is_empty(),
        }
    }

    /// Stores a custom folder; an empty value goes back to the default one.
    fn set(self, s: &mut Settings, value: String) {
        match self {
            Folder::Shots => s.shots_dir = value,
            Folder::Recs => s.recs_dir = value,
        }
    }
}

/// A setting picked from a short list with a drop-down button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    NamePattern,
    ShotFormat,
}

impl Choice {
    fn count(self) -> usize {
        match self {
            Choice::NamePattern => NamePattern::ALL.len(),
            Choice::ShotFormat => ShotFormat::ALL.len(),
        }
    }

    fn label(self, i: usize) -> &'static str {
        let es = strings::s();
        match self {
            Choice::NamePattern => match NamePattern::ALL[i] {
                NamePattern::Classic => es.pattern_classic,
                NamePattern::Compact => es.pattern_compact,
                NamePattern::WithApp => es.pattern_app,
            },
            Choice::ShotFormat => match ShotFormat::ALL[i] {
                ShotFormat::Png => "PNG",
                ShotFormat::Jpg => "JPG",
            },
        }
    }

    /// Index of the current value.
    fn current(self, s: &Settings) -> usize {
        match self {
            Choice::NamePattern => NamePattern::ALL.iter().position(|p| *p == s.name_pattern),
            Choice::ShotFormat => ShotFormat::ALL.iter().position(|f| *f == s.shot_format),
        }
        .unwrap_or(0)
    }

    fn set(self, s: &mut Settings, i: usize) {
        match self {
            Choice::NamePattern => s.name_pattern = NamePattern::ALL[i.min(NamePattern::ALL.len() - 1)],
            Choice::ShotFormat => s.shot_format = ShotFormat::ALL[i.min(ShotFormat::ALL.len() - 1)],
        }
    }

    fn title(self) -> &'static str {
        match self {
            Choice::NamePattern => strings::s().name_pattern,
            Choice::ShotFormat => strings::s().shot_format,
        }
    }

    /// Sample file name of option `i` (empty when the option needs none).
    fn sample(self, i: usize, s: &Settings) -> String {
        match self {
            Choice::NamePattern => sample_name(NamePattern::ALL[i], s.shot_format),
            Choice::ShotFormat => String::new(),
        }
    }
}

/// What an automatically saved screenshot would be called now with `pattern`.
fn sample_name(pattern: NamePattern, format: ShotFormat) -> String {
    let stem = paths::format_name(pattern, t().file_prefix, Some(strings::s().sample_app), &paths::local_time());
    format!("{stem}.{}", format.extension())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    Repo,
    License,
}

impl Link {
    fn url(self) -> &'static str {
        match self {
            Link::Repo => REPO_URL,
            Link::License => LICENSE_URL,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Link::Repo => t().about_repo,
            Link::License => t().about_license,
        }
    }
}

/// What the "About" card says about updates (empty before the first check) and the label of its
/// button, when there is something to click.
fn update_status() -> (String, Option<&'static str>) {
    let es = strings::s();
    match update::state() {
        UpdateState::Idle => (String::new(), Some(es.upd_check)),
        UpdateState::Checking => (es.upd_checking.to_string(), None),
        UpdateState::UpToDate => (es.upd_uptodate.to_string(), Some(es.upd_check)),
        UpdateState::Downloading(v) => (es.upd_downloading.replace("{0}", &v), None),
        UpdateState::Ready(v) => (es.upd_ready.replace("{0}", &v), Some(es.upd_restart)),
        UpdateState::Failed => (es.upd_failed.to_string(), Some(es.upd_retry)),
    }
}

/// Interactive targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Back,
    Toggle(Key),
    Expander(Exp),
    OpenFolder(Folder),
    Swatch(usize),
    Width,
    Theme(ThemeMode),
    Lang(LangSetting),
    Link(Link),
    /// "Check for updates" / "Restart to update", depending on [`update::state`].
    Update,
    /// The key caps of a shortcut: click to record a new one.
    Keys(Action),
    VideoCopy(VideoCopy),
    Gif(GifQuality),
    /// Picks another folder.
    ChangeFolder(Folder),
    /// Goes back to the default folder.
    ResetFolder(Folder),
    /// Drop-down button.
    Choice(Choice),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// Back button and page title (the rectangle is the title's).
    Header,
    Section(&'static str),
    Card {
        title: &'static str,
        desc: &'static str,
        key: Option<Key>,
        exp: Option<Exp>,
        /// Customizable shortcut shown as key caps before the toggle.
        keys: Option<Action>,
    },
    /// Expander child: where files are saved, with an "Open folder" button.
    Folder(Folder),
    /// Expander child: outline colours.
    Swatches,
    /// Expander child: outline thickness slider.
    Width,
    /// Expander child: theme or language choices.
    Radios(Exp),
    /// Version, update status and update button.
    About,
    /// Background of the links under the "About" card, with the copyright at its right end.
    AboutRow,
    Link(Link),
    /// Expander child: a list setting with a drop-down button.
    Choice(Choice),
    /// Expander child: a toggle setting.
    ChildToggle {
        title: &'static str,
        desc: &'static str,
        key: Key,
    },
}

/// Rows that sit inside an expander, under its header.
fn is_child(k: &Kind) -> bool {
    matches!(
        k,
        Kind::Folder(_) | Kind::Swatches | Kind::Width | Kind::Radios(_) | Kind::Choice(_) | Kind::ChildToggle { .. }
    )
}

#[derive(Clone, Copy, Debug)]
struct Item {
    /// Page coordinates: relative to the page's top-left corner, before scrolling.
    rect: Rect,
    kind: Kind,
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

fn radio_labels(e: Exp) -> Vec<&'static str> {
    match e {
        Exp::Lang => LANGS.map(lang_label).to_vec(),
        Exp::VideoCopy => VideoCopy::ALL.map(video::copy_label).to_vec(),
        Exp::GifQuality => GifQuality::ALL.map(video::quality_label).to_vec(),
        _ => THEMES.map(theme_label).to_vec(),
    }
}

fn radio_hits(e: Exp) -> Vec<Hit> {
    match e {
        Exp::Lang => LANGS.map(Hit::Lang).to_vec(),
        Exp::VideoCopy => VideoCopy::ALL.map(Hit::VideoCopy).to_vec(),
        Exp::GifQuality => GifQuality::ALL.map(Hit::Gif).to_vec(),
        _ => THEMES.map(Hit::Theme).to_vec(),
    }
}

// --- Geometry shared by layout, painting and hit-testing ------------------------------------

fn back_rect(title: Rect, dpi: u32) -> Rect {
    Rect::new((title.x - dp(BACK_DX, dpi)).max(0), title.y, dp(BACK_W, dpi), title.h)
}

/// The toggle switch of a card.
fn toggle_rect(card: Rect, dpi: u32) -> Rect {
    let h = dp(20.0, dpi);
    Rect::new(card.right() - dp(TOGGLE_DX, dpi), card.y + (card.h - h) / 2, dp(40.0, dpi), h)
}

/// Clickable area of a toggle: the switch and its On/Off label.
fn toggle_hit(card: Rect, dpi: u32) -> Rect {
    let h = dp(TOGGLE_HIT_H, dpi);
    Rect::new(card.right() - dp(TOGGLE_DX, dpi), card.y + (card.h - h) / 2, dp(TOGGLE_HIT_W, dpi), h)
}

fn folder_button(row: Rect, dpi: u32) -> Rect {
    let h = dp(BUTTON_H, dpi);
    Rect::new(row.right() - dp(BUTTON_DX, dpi), row.y + (row.h - h) / 2, dp(BUTTON_W, dpi), h)
}

/// "Change…" button, left of "Open folder".
fn change_button(row: Rect, dpi: u32) -> Rect {
    let b = folder_button(row, dpi);
    Rect::new(b.x - dp(BUTTON_GAP, dpi) - b.w, b.y, b.w, b.h)
}

/// "Reset" button, left of "Change…".
fn reset_button(row: Rect, dpi: u32) -> Rect {
    let b = change_button(row, dpi);
    Rect::new(b.x - dp(BUTTON_GAP, dpi) - b.w, b.y, b.w, b.h)
}

/// Drop-down button `w` pixels wide, right-aligned with the folder buttons.
fn dropdown_rect(row: Rect, w: i32, dpi: u32) -> Rect {
    let h = dp(BUTTON_H, dpi);
    let right = row.right() - dp(CHILD_RIGHT, dpi);
    Rect::new(right - w, row.y + (row.h - h) / 2, w, h)
}

fn swatch_rect(row: Rect, i: usize, dpi: u32) -> Rect {
    let (sz, gap) = (dp(SWATCH, dpi), dp(SWATCH_GAP, dpi));
    let n = OUTLINE_COLORS.len() as i32;
    let x0 = row.right() - dp(CHILD_RIGHT, dpi) - n * sz - (n - 1) * gap;
    Rect::new(x0 + i as i32 * (sz + gap), row.y + (row.h - sz) / 2, sz, sz)
}

fn width_track(row: Rect, dpi: u32) -> Rect {
    let (w, h) = (dp(SLIDER_W, dpi), dp(SLIDER_H, dpi));
    let right = row.right() - dp(CHILD_RIGHT, dpi) - dp(SLIDER_LABEL_W, dpi);
    Rect::new(right - w, row.y + (row.h - h) / 2, w, h)
}

/// Row `i` of a radio list (radio circle at its left edge, label after it).
fn radio_row(child: Rect, i: usize, dpi: u32) -> Rect {
    let row = dp(RADIO_ROW, dpi);
    let x = child.x + dp(CHILD_TEXT_X, dpi);
    Rect::new(x, child.y + dp(RADIO_PAD, dpi) + i as i32 * row, child.right() - x, row)
}

fn clamp_scroll(scroll: i32, content_h: i32, view_h: i32) -> i32 {
    scroll.clamp(0, (content_h - view_h).max(0))
}

fn card_fill(pal: &Palette, hover: bool) -> Color {
    let base = if pal.dark { Color::hex(0x2B2B2B) } else { Color::hex(0xFBFBFB) };
    if hover {
        base.mix(if pal.dark { Color::WHITE } else { Color::BLACK }, 0.03)
    } else {
        base
    }
}

fn card_border(pal: &Palette) -> Color {
    if pal.dark {
        Color::hex(0x1D1D1D)
    } else {
        Color::hex(0xE5E5E5)
    }
}

/// Card background. `top`/`bottom` say whether those corners are rounded (an open expander and
/// its children share square edges).
fn draw_card(c: &mut Canvas, r: Rect, (top, bottom): (bool, bool), fill: Color, border: Color, dpi: u32) {
    let rad = dpf(4.0, dpi);
    let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
    // Square off an edge by extending the shape past it under a clip.
    let (ey, eh) = match (top, bottom) {
        (true, true) => (y, h),
        (true, false) => (y, h + rad),
        (false, true) => (y - rad, h + rad),
        (false, false) => (y - rad, h + 2.0 * rad),
    };
    let old = c.clip();
    c.set_clip(r.intersect(&old));
    c.fill_round_rect(x, ey, w, eh, rad, fill);
    c.stroke_round_rect(x, ey, w, eh, rad, 1.0, border);
    c.set_clip(old);
    if !top {
        c.fill_rect(Rect::new(r.x, r.y, r.w, 1).intersect(&old), border);
    }
    if !bottom {
        c.fill_rect(Rect::new(r.x, r.bottom() - 1, r.w, 1).intersect(&old), border);
    }
}

/// Repaints a window after a deferred change (menus and dialogs run outside the page).
fn repaint(owner: HWND) {
    unsafe {
        if IsWindow(owner) != 0 {
            InvalidateRect(owner, null(), 0);
        }
    }
}

/// Shows the options of a drop-down below its button (`anchor`, screen coordinates).
fn choice_menu(owner: HWND, choice: Choice, anchor: Rect, dpi: u32) {
    if unsafe { IsWindow(owner) } == 0 {
        return;
    }
    let st = settings::current();
    let cur = choice.current(&st);
    let items = (0..choice.count())
        .map(|i| MenuItem::new(i as u32 + 1, choice.label(i)).checked(i == cur).shortcut(&choice.sample(i, &st)))
        .collect();
    if let Some(id) = show_menu(owner, anchor, items, current_palette(), dpi) {
        settings::update(|s| choice.set(s, (id as usize).saturating_sub(1)));
    }
    repaint(owner);
}

/// Asks for a new folder and stores it. Choosing the default folder clears the setting.
fn change_folder(owner: HWND, f: Folder) {
    let (current, default) = match f {
        Folder::Shots => (paths::screenshots_dir(), paths::default_screenshots_dir()),
        Folder::Recs => (paths::recordings_dir(), paths::default_dir(paths::Media::Recording)),
    };
    let Some(dir) = actions::pick_folder(owner, &current) else { return };
    let value = if dir == default { String::new() } else { dir.display().to_string() };
    settings::update(|s| f.set(s, value));
    repaint(owner);
}

fn shell_open(owner: HWND, target: &str) {
    let op = wide("open");
    let file = wide(target);
    unsafe {
        ShellExecuteW(owner, op.as_ptr(), file.as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

// --- Layout ----------------------------------------------------------------------------------

struct Builder<'a> {
    items: &'a mut Vec<Item>,
    hits: &'a mut Vec<(Rect, Hit)>,
    dpi: u32,
    x: i32,
    w: i32,
    y: i32,
}

impl Builder<'_> {
    fn d(&self, v: f32) -> i32 {
        dp(v, self.dpi)
    }

    fn gap(&mut self, v: f32) {
        self.y += self.d(v);
    }

    fn push(&mut self, rect: Rect, kind: Kind) {
        self.items.push(Item { rect, kind });
    }

    fn section(&mut self, label: &'static str) {
        let r = Rect::new(self.x, self.y, self.w, self.d(SECTION_H));
        self.push(r, Kind::Section(label));
        self.gap(SECTION_TO_CARD);
    }

    /// A card (an expander header when `exp` is set). Does not add the gap after it.
    fn card(&mut self, title: &'static str, desc: &'static str, key: Option<Key>, exp: Option<Exp>) {
        let h = self.d(if exp.is_some() { EXPANDER_H } else { CARD_H });
        let r = Rect::new(self.x, self.y, self.w, h);
        self.push(r, Kind::Card { title, desc, key, exp, keys: None });
        if let Some(e) = exp {
            self.hits.push((r, Hit::Expander(e)));
        }
        if let Some(k) = key {
            let hit = toggle_hit(r, self.dpi);
            self.hits.push((hit, Hit::Toggle(k)));
        }
        self.y += h;
    }

    /// A toggle card followed by the usual gap.
    fn toggle_card(&mut self, title: &'static str, desc: &'static str, key: Key) {
        self.card(title, desc, Some(key), None);
        self.gap(CARD_GAP);
    }

    /// A shortcut card: toggle plus clickable key caps `keys_w` pixels wide.
    fn keys_card(&mut self, title: &'static str, desc: &'static str, key: Key, action: Action, keys_w: i32) {
        let r = Rect::new(self.x, self.y, self.w, self.d(CARD_H));
        self.push(r, Kind::Card { title, desc, key: Some(key), exp: None, keys: Some(action) });
        self.hits.push((toggle_hit(r, self.dpi), Hit::Toggle(key)));
        self.hits.push((keys_rect(r, keys_w, self.dpi), Hit::Keys(action)));
        self.y += r.h;
        self.gap(CARD_GAP);
    }

    /// A row joined under the card above it.
    fn child(&mut self, kind: Kind, h: f32) -> Rect {
        self.gap(CHILD_GAP);
        let r = Rect::new(self.x, self.y, self.w, self.d(h));
        self.push(r, kind);
        self.y += r.h;
        r
    }

    /// Folder row: "Open folder", "Change…" and, for a custom folder, "Reset".
    fn folder(&mut self, f: Folder, custom: bool) {
        let r = self.child(Kind::Folder(f), CHILD_H);
        let b = folder_button(r, self.dpi);
        self.hits.push((b, Hit::OpenFolder(f)));
        self.hits.push((change_button(r, self.dpi), Hit::ChangeFolder(f)));
        if custom {
            self.hits.push((reset_button(r, self.dpi), Hit::ResetFolder(f)));
        }
    }

    /// A list setting with a drop-down button `w` pixels wide.
    fn choice(&mut self, c: Choice, w: i32) {
        let r = self.child(Kind::Choice(c), CHILD_H);
        self.hits.push((dropdown_rect(r, w, self.dpi), Hit::Choice(c)));
    }

    /// A toggle setting inside an expander.
    fn child_toggle(&mut self, title: &'static str, desc: &'static str, key: Key) {
        let r = self.child(Kind::ChildToggle { title, desc, key }, CHILD_H);
        self.hits.push((toggle_hit(r, self.dpi), Hit::Toggle(key)));
    }

    fn outline(&mut self) {
        let r = self.child(Kind::Swatches, CHILD_H);
        for i in 0..OUTLINE_COLORS.len() {
            let s = swatch_rect(r, i, self.dpi);
            self.hits.push((s, Hit::Swatch(i)));
        }
        let r = self.child(Kind::Width, CHILD_H);
        let track = width_track(r, self.dpi).inflate(self.d(4.0));
        self.hits.push((track, Hit::Width));
    }

    fn radios(&mut self, e: Exp, measure: &mut dyn FnMut(&str, i32, i32) -> i32) {
        let labels = radio_labels(e);
        let hits = radio_hits(e);
        let r = self.child(Kind::Radios(e), 2.0 * RADIO_PAD + labels.len() as f32 * RADIO_ROW);
        for i in 0..labels.len() {
            let row = radio_row(r, i, self.dpi);
            let lw = measure(labels[i], self.d(14.0), NORMAL);
            let hit = Rect::new(row.x - self.d(4.0), row.y, self.d(28.0) + lw + self.d(12.0), row.h);
            self.hits.push((hit, hits[i]));
        }
    }
}

// --- Page ------------------------------------------------------------------------------------

pub struct SettingsPage {
    expanded: [bool; EXP_COUNT],
    scroll: i32,
    content_h: i32,
    /// Client rectangle of the last paint.
    area: Rect,
    dpi: u32,
    items: Vec<Item>,
    hits: Vec<(Rect, Hit)>,
    hover: Option<Hit>,
    /// Index into `items` of the hovered card.
    hover_card: Option<usize>,
    pressed: Option<Hit>,
    dragging: bool,
    last_pos: Option<(i32, i32)>,
    version: String,
    /// Displayed folders, refreshed when the language (which names the default recordings
    /// folder) or the custom folders change.
    paths_key: Option<(Lang, String, String)>,
    shots_path: String,
    recs_path: String,
    /// Shortcut being recorded (keys arrive through [`SettingsPage::key_captured`]).
    capturing: Option<Action>,
    /// Why the last combination pressed while recording was refused.
    capture_error: Option<String>,
}

impl Drop for SettingsPage {
    fn drop(&mut self) {
        if self.capturing.is_some() {
            hk::end_capture();
        }
    }
}

impl SettingsPage {
    pub fn new() -> Self {
        let mut expanded = [false; EXP_COUNT];
        expanded[Exp::Shots as usize] = true;
        expanded[Exp::Recs as usize] = true;
        SettingsPage {
            expanded,
            scroll: 0,
            content_h: 0,
            area: Rect::default(),
            dpi: 96,
            items: Vec::new(),
            hits: Vec::new(),
            hover: None,
            hover_card: None,
            pressed: None,
            dragging: false,
            last_pos: None,
            version: format!("Kirie {VERSION}"),
            paths_key: None,
            shots_path: String::new(),
            recs_path: String::new(),
            capturing: None,
            capture_error: None,
        }
    }

    /// Width of the key caps (or of the recording prompt) of an action's card.
    fn keys_width(&self, a: Action, st: &Settings, dpi: u32, measure: &mut dyn FnMut(&str, i32, i32) -> i32) -> i32 {
        if self.capturing == Some(a) {
            return measure(strings::s().keys_prompt, dp(14.0, dpi), NORMAL) + 2 * dp(12.0, dpi);
        }
        let caps = cap_widths(a.keys(st), dpi, measure);
        let n = caps.len() as i32;
        caps.iter().map(|(_, w)| w).sum::<i32>() + (n - 1).max(0) * dp(CAP_GAP, dpi)
    }

    fn stop_capture(&mut self) {
        if self.capturing.take().is_some() {
            hk::end_capture();
        }
        self.capture_error = None;
    }

    /// A key chord arrived while recording a shortcut (`mods` are `kirie_core::hotkey` bits).
    pub fn key_captured(&mut self, vk: u32, mods: u8) -> PageEvent {
        const VK_ESC: u32 = 0x1B;
        const VK_BACKSPACE: u32 = 0x08;
        const VK_DEL: u32 = 0x2E;
        let Some(a) = self.capturing else { return PageEvent::None };
        let mods = mods & (hk::WIN | hk::CTRL | hk::ALT | hk::SHIFT);
        if mods == 0 && vk == VK_ESC {
            self.stop_capture();
            return PageEvent::Redraw;
        }
        let k = if mods == 0 && (vk == VK_BACKSPACE || vk == VK_DEL) {
            a.default_keys()
        } else {
            Hotkey::new(mods, vk as u16)
        };
        if !k.is_valid() {
            self.capture_error = Some(strings::s().keys_invalid.to_string());
            return PageEvent::Redraw;
        }
        let cur = settings::current();
        if let Some(other) = Action::ALL.into_iter().find(|o| *o != a && o.keys(&cur) == k) {
            self.capture_error = Some(strings::s().keys_taken.replace("{0}", other.label()));
            return PageEvent::Redraw;
        }
        settings::update(|s| a.set_keys(s, k));
        self.stop_capture();
        PageEvent::Redraw
    }

    fn is_expanded(&self, e: Exp) -> bool {
        self.expanded[e as usize]
    }

    /// Rebuilds `items` and `hits` for a page `width` pixels wide and updates `content_h`.
    /// `measure(text, size, weight)` returns the width of a single line of text.
    fn layout(&mut self, width: i32, dpi: u32, measure: &mut dyn FnMut(&str, i32, i32) -> i32) {
        let s = t();
        let d = |v: f32| dp(v, dpi);
        let open = self.expanded;
        let is_open = |e: Exp| open[e as usize];
        self.items.clear();
        self.hits.clear();

        let margin = d(MARGIN);
        let avail = width - 2 * margin;
        let cw = avail.clamp(d(MIN_CONTENT_W), d(MAX_CONTENT_W));
        let cx = if avail > cw { (width - cw) / 2 } else { margin };
        let st = settings::current();
        let keys_w = Action::ALL.map(|a| self.keys_width(a, &st, dpi, measure));
        let choice_w = [Choice::NamePattern, Choice::ShotFormat].map(|c| {
            let widest = (0..c.count()).map(|i| measure(c.label(i), d(14.0), NORMAL)).max().unwrap_or(0);
            (widest + d(12.0) + d(36.0)).max(d(DROPDOWN_MIN_W))
        });
        let es = strings::s();
        let mut b = Builder { items: &mut self.items, hits: &mut self.hits, dpi, x: cx, w: cw, y: 0 };

        let title = Rect::new(cx, d(TITLE_Y), cw, d(TITLE_H));
        b.push(title, Kind::Header);
        b.hits.push((back_rect(title, dpi), Hit::Back));
        b.y = d(FIRST_SECTION_Y);

        b.section(s.sec_snipping);
        b.toggle_card(s.auto_copy, s.auto_copy_desc, Key::AutoCopy);
        b.card(s.auto_save, "", Some(Key::AutoSave), Some(Exp::Shots));
        if is_open(Exp::Shots) {
            b.folder(Folder::Shots, Folder::Shots.is_custom(&st));
            b.choice(Choice::NamePattern, choice_w[0]);
            b.choice(Choice::ShotFormat, choice_w[1]);
            b.child_toggle(es.monthly_folders, es.monthly_folders_desc, Key::Monthly);
            b.child_toggle(es.save_edits, es.save_edits_desc, Key::SaveEdits);
        }
        b.gap(CARD_GAP);
        b.toggle_card(s.ask_save, "", Key::AskSave);
        b.toggle_card(s.multi_windows, s.multi_windows_desc, Key::Multi);
        b.toggle_card(es.shot_pointer, es.shot_pointer_desc, Key::ShotPointer);
        b.toggle_card(s.magnifier, s.magnifier_desc, Key::Magnifier);
        b.card(s.outline, "", Some(Key::Outline), Some(Exp::Outline));
        if is_open(Exp::Outline) {
            b.outline();
        }
        b.gap(CARD_GAP);
        b.toggle_card(s.show_toast, s.show_toast_desc, Key::Toast);
        b.gap(SECTION_GAP - CARD_GAP);

        b.section(s.sec_record);
        b.card(s.rec_auto_save, "", Some(Key::RecAutoSave), Some(Exp::Recs));
        if is_open(Exp::Recs) {
            b.folder(Folder::Recs, Folder::Recs.is_custom(&st));
        }
        b.gap(CARD_GAP);
        b.toggle_card(es.record_pointer, es.record_pointer_desc, Key::RecordPointer);
        let vs = video::vs();
        b.card(vs.copy_setting, vs.copy_setting_desc, None, Some(Exp::VideoCopy));
        if is_open(Exp::VideoCopy) {
            b.radios(Exp::VideoCopy, measure);
        }
        b.gap(CARD_GAP);
        b.card(vs.quality_setting, vs.quality_setting_desc, None, Some(Exp::GifQuality));
        if is_open(Exp::GifQuality) {
            b.radios(Exp::GifQuality, measure);
        }
        b.gap(CARD_GAP);
        b.gap(SECTION_GAP - CARD_GAP);

        b.section(s.sec_shortcuts);
        b.keys_card(es.keys_snip, es.keys_snip_desc, Key::HkWin, Action::Snip, keys_w[0]);
        b.keys_card(es.keys_record, es.keys_record_desc, Key::HkRec, Action::Record, keys_w[1]);
        b.keys_card(es.keys_text, es.keys_text_desc, Key::HkText, Action::Text, keys_w[2]);
        b.keys_card(s.hk_repeat, s.hk_repeat_desc, Key::HkRepeat, Action::Repeat, keys_w[3]);
        b.toggle_card(s.hk_prt, s.hk_prt_desc, Key::HkPrt);
        b.toggle_card(s.startup, s.startup_desc, Key::Startup);
        b.toggle_card(es.auto_update, es.auto_update_desc, Key::AutoUpdate);
        b.gap(SECTION_GAP - CARD_GAP);

        b.section(s.sec_appearance);
        b.card(s.theme, "", None, Some(Exp::Theme));
        if is_open(Exp::Theme) {
            b.radios(Exp::Theme, measure);
        }
        b.gap(CARD_GAP);
        b.card(s.language, "", None, Some(Exp::Lang));
        if is_open(Exp::Lang) {
            b.radios(Exp::Lang, measure);
        }
        b.gap(CARD_GAP);
        b.gap(SECTION_GAP - CARD_GAP);

        b.section(s.about_title);
        let r = Rect::new(cx, b.y, cw, d(CARD_H));
        b.push(r, Kind::About);
        if let (_, Some(label)) = update_status() {
            let (bw, bh) = (measure(label, d(14.0), NORMAL) + 2 * d(12.0), d(BUTTON_H));
            let button = Rect::new(r.right() - d(TEXT_X) - bw, r.y + (r.h - bh) / 2, bw, bh);
            b.hits.push((button, Hit::Update));
        }
        b.y += r.h;
        let row = b.child(Kind::AboutRow, ABOUT_ROW_H);
        let line = d(20.0);
        let mut x = cx + d(TEXT_X);
        for link in [Link::Repo, Link::License] {
            let lw = measure(link.label(), d(14.0), NORMAL);
            let r = Rect::new(x, row.y + (row.h - line) / 2, lw + 1, line);
            b.push(r, Kind::Link(link));
            b.hits.push((r.inflate(d(2.0)), Hit::Link(link)));
            x = r.right() + d(LINK_GAP);
        }
        b.gap(BOTTOM_PAD);
        self.content_h = b.y;
    }

    fn refresh_paths(&mut self) {
        let st = settings::current();
        let key = (lang(), st.shots_dir, st.recs_dir);
        if self.paths_key.as_ref() != Some(&key) {
            self.paths_key = Some(key);
            self.shots_path = paths::screenshots_path().display().to_string();
            self.recs_path = paths::recordings_path().display().to_string();
        }
    }

    /// Screen rectangle of a control, for anchoring its menu.
    fn screen_rect(&self, owner: HWND, h: Hit) -> Rect {
        let r = self.hits.iter().find(|(_, x)| *x == h).map(|(r, _)| *r).unwrap_or_default();
        let r = r.offset(self.area.x, self.area.y - self.scroll);
        let mut pt = POINT { x: r.x, y: r.y };
        unsafe { ClientToScreen(owner, &mut pt) };
        Rect::new(pt.x, pt.y, r.w, r.h)
    }

    fn set_scroll(&mut self, v: i32) -> bool {
        let v = clamp_scroll(v, self.content_h, self.area.h);
        if v == self.scroll {
            return false;
        }
        self.scroll = v;
        // What lies under the pointer moved.
        if let Some((x, y)) = self.last_pos {
            self.hover = self.hit(x, y);
            self.hover_card = self.card_at(x, y);
        }
        true
    }

    /// Converts client coordinates to page coordinates (inside the page only).
    fn to_page(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        self.area.contains(x, y).then_some((x - self.area.x, y - self.area.y + self.scroll))
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let (px, py) = self.to_page(x, y)?;
        // Controls are pushed after the card they sit on.
        self.hits.iter().rev().find(|(r, _)| r.contains(px, py)).map(|(_, h)| *h)
    }

    fn card_at(&self, x: i32, y: i32) -> Option<usize> {
        let (px, py) = self.to_page(x, y)?;
        self.items.iter().position(|it| matches!(it.kind, Kind::Card { .. }) && it.rect.contains(px, py))
    }

    /// Sets the outline thickness from a pointer x position (client coordinates).
    fn set_width_from(&mut self, x: i32) -> bool {
        let Some(row) = self.items.iter().find(|it| it.kind == Kind::Width).map(|it| it.rect) else {
            return false;
        };
        let track = width_track(row, self.dpi);
        let t = slider_value(track, x - self.area.x, self.dpi);
        let v = WIDTH_MIN + (t * (WIDTH_MAX - WIDTH_MIN) as f32).round() as u32;
        if v == settings::current().outline_width {
            return false;
        }
        settings::update(|s| s.outline_width = v);
        true
    }

    fn click(&mut self, owner: HWND, h: Hit) -> PageEvent {
        // Clicking anything while recording a shortcut cancels it.
        let was = self.capturing;
        self.stop_capture();
        match h {
            Hit::Keys(a) => {
                if was != Some(a) && hk::begin_capture(owner) {
                    self.capturing = Some(a);
                }
            }
            Hit::Back => return PageEvent::Back,
            Hit::Toggle(k) => settings::update(|s| {
                let v = k.slot(s);
                *v = !*v;
            }),
            Hit::Expander(e) => self.expanded[e as usize] = !self.expanded[e as usize],
            Hit::OpenFolder(f) => {
                let dir = match f {
                    Folder::Shots => paths::screenshots_dir(),
                    Folder::Recs => paths::recordings_dir(),
                };
                kirie_core::win::open_folder(owner, &dir);
            }
            Hit::Swatch(i) => {
                let c = OUTLINE_COLORS[i];
                settings::update(|s| s.outline_color = c);
            }
            Hit::Width => {}
            Hit::Theme(m) => settings::update(|s| s.theme = m),
            Hit::Lang(l) => settings::update(|s| s.language = l),
            Hit::VideoCopy(v) => settings::update(|s| s.video_copy = v),
            Hit::Gif(q) => settings::update(|s| s.gif_quality = q),
            Hit::Link(l) => shell_open(owner, l.url()),
            Hit::Update => update::activate(),
            Hit::ChangeFolder(f) => defer(move || change_folder(owner, f)),
            Hit::ResetFolder(f) => settings::update(|s| f.set(s, String::new())),
            Hit::Choice(c) => {
                let (anchor, dpi) = (self.screen_rect(owner, h), self.dpi);
                defer(move || choice_menu(owner, c, anchor, dpi));
            }
        }
        PageEvent::Redraw
    }

    /// Key caps of a shortcut, or the recording prompt.
    #[allow(clippy::too_many_arguments)]
    fn paint_keys(
        &self,
        c: &mut Canvas,
        text: &mut TextRenderer,
        r: Rect,
        a: Action,
        st: &Settings,
        pal: &Palette,
        dpi: u32,
    ) {
        let d = |v: f32| dp(v, dpi);
        let rad = dpf(4.0, dpi);
        let hover = self.hover == Some(Hit::Keys(a));
        if self.capturing == Some(a) {
            let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
            c.fill_round_rect(x, y, w, h, rad, pal.control);
            c.stroke_round_rect(x, y, w, h, rad, dpf(1.5, dpi), pal.accent);
            text.draw(c, strings::s().keys_prompt, r, d(14.0), NORMAL, pal.text, Align::Center);
            return;
        }
        let on = a.enabled(st);
        let fg = if on { pal.text } else { pal.text_secondary };
        let caps = cap_widths(a.keys(st), dpi, &mut |s: &str, size: i32, weight: i32| text.measure(s, size, weight).0);
        let ch = d(CAP_H);
        let cy = r.y + (r.h - ch) / 2;
        let mut x = r.x;
        for (label, w) in caps {
            let cr = Rect::new(x, cy, w, ch);
            let (fx, fy, fw, fh) = (cr.x as f32, cr.y as f32, cr.w as f32, cr.h as f32);
            let fill = if hover { pal.control.mix(pal.hover, 0.5) } else { pal.control };
            c.fill_round_rect(fx, fy, fw, fh, rad, fill);
            c.stroke_round_rect(fx, fy, fw, fh, rad, 1.0, pal.control_border);
            // Key caps sit on a darker bottom edge, like a keyboard key.
            c.fill_rect(Rect::new(cr.x + d(2.0), cr.bottom() - 1, cr.w - d(4.0), 1), pal.control_border);
            text.draw(c, &label, cr, d(CAP_TEXT), SEMIBOLD, fg, Align::Center);
            x += w + d(CAP_GAP);
        }
    }

    // --- Public interface ------------------------------------------------------------------

    /// Paints the whole page into `area` (client coordinates; the area below the standard
    /// caption bar). Also (re)computes the layout used by hit-testing. The background is not
    /// painted: the window paints Mica or its colour first.
    pub fn paint(&mut self, c: &mut Canvas, text: &mut TextRenderer, area: Rect, pal: &Palette, dpi: u32) {
        self.area = area;
        self.dpi = dpi;
        self.refresh_paths();
        let st = settings::current();
        self.layout(area.w, dpi, &mut |s: &str, size: i32, weight: i32| -> i32 { text.measure(s, size, weight).0 });
        self.scroll = clamp_scroll(self.scroll, self.content_h, area.h);

        let d = |v: f32| dp(v, dpi);
        let s = t();
        let old_clip = c.clip();
        c.set_clip(area.intersect(&old_clip));
        let (ox, oy) = (area.x, area.y - self.scroll);
        let border = card_border(pal);
        let fs = d(14.0);

        for i in 0..self.items.len() {
            let it = self.items[i];
            let r = it.rect.offset(ox, oy);
            if r.bottom() < area.y || r.y > area.bottom() {
                continue;
            }
            match it.kind {
                Kind::Header => {
                    let br = back_rect(r, dpi);
                    let hover = self.hover == Some(Hit::Back);
                    let pressed = hover && self.pressed == Some(Hit::Back);
                    button_bg(c, br, pal, hover, pressed, false, dpf(4.0, dpi));
                    let (bx, by) = (br.x as f32 + br.w as f32 / 2.0, br.y as f32 + br.h as f32 / 2.0);
                    back_arrow(c, bx, by, dpf(15.0, dpi), pal.text, dpi);
                    text.draw(c, s.settings, r, d(TITLE_SIZE), SEMIBOLD, pal.text, Align::Left);
                }
                Kind::Section(label) => {
                    text.draw(c, label, r, fs, SEMIBOLD, pal.text, Align::Left);
                }
                Kind::Card { title, desc, key, exp, keys } => {
                    let open = exp.is_some_and(|e| self.is_expanded(e));
                    let hover = self.hover_card == Some(i);
                    draw_card(c, r, (true, !open), card_fill(pal, hover), border, dpi);
                    let tx = r.x + d(TEXT_X);
                    let mut right = r.right() - d(TEXT_X);
                    let mut desc_text = desc;
                    let mut desc_color = pal.text_secondary;
                    if let Some(a) = keys {
                        let kr = self.hits.iter().find(|(_, h)| *h == Hit::Keys(a)).map(|(rr, _)| rr.offset(ox, oy));
                        if let Some(kr) = kr {
                            self.paint_keys(c, text, kr, a, &st, pal, dpi);
                            right = kr.x - d(16.0);
                        }
                        if self.capturing == Some(a) {
                            match &self.capture_error {
                                Some(_) => desc_color = pal.danger,
                                None => desc_text = strings::s().keys_hint,
                            }
                        }
                    }
                    let err = if keys.is_some() && keys == self.capturing { self.capture_error.clone() } else { None };
                    if let Some(k) = key {
                        let tr = toggle_rect(r, dpi);
                        let on = k.get(&st);
                        toggle(c, tr.x, tr.y, on, self.hover == Some(Hit::Toggle(k)), pal, dpi);
                        let lr = Rect::new(tr.right() + d(12.0), r.y, d(100.0), r.h);
                        text.draw(c, if on { s.on } else { s.off }, lr, fs, NORMAL, pal.text, Align::Left);
                        right = tr.x - d(16.0);
                    }
                    if let Some(e) = exp {
                        let cy = r.y as f32 + r.h as f32 / 2.0;
                        chevron(c, (r.right() - d(CHEVRON_DX)) as f32, cy, dpf(10.0, dpi), open, pal.text, dpi);
                        right = right.min(r.right() - d(48.0));
                        if key.is_none() && !open {
                            // Current choice, like Windows 11 settings expanders.
                            let value = match e {
                                Exp::Theme => theme_label(st.theme),
                                Exp::Lang => lang_label(st.language),
                                Exp::VideoCopy => video::copy_label(st.video_copy),
                                Exp::GifQuality => video::quality_label(st.gif_quality),
                                _ => "",
                            };
                            let vr = Rect::new(r.x, r.y, r.w - d(56.0), r.h);
                            text.draw(c, value, vr, fs, NORMAL, pal.text_secondary, Align::Right);
                            let (vw, _) = text.measure(value, fs, NORMAL);
                            right = right.min(vr.right() - vw - d(16.0));
                        }
                    }
                    let tw = (right - tx).max(0);
                    if desc.is_empty() {
                        text.draw(c, title, Rect::new(tx, r.y, tw, r.h), fs, NORMAL, pal.text, Align::Left);
                    } else {
                        let tr = Rect::new(tx, r.y + d(12.0), tw, d(20.0));
                        text.draw(c, title, tr, fs, NORMAL, pal.text, Align::Left);
                        let dr = Rect::new(tx, r.y + d(32.0), tw, d(16.0));
                        let shown = err.as_deref().unwrap_or(desc_text);
                        text.draw(c, shown, dr, d(12.0), NORMAL, desc_color, Align::Left);
                    }
                }
                Kind::Folder(f) => {
                    let last = !self.items.get(i + 1).is_some_and(|n| is_child(&n.kind));
                    draw_card(c, r, (false, last), card_fill(pal, false), border, dpi);
                    let br = folder_button(r, dpi);
                    let cr = change_button(r, dpi);
                    let rr = reset_button(r, dpi);
                    let custom = f.is_custom(&st);
                    let tx = r.x + d(CHILD_TEXT_X);
                    let tw = ((if custom { rr.x } else { cr.x }) - d(16.0) - tx).max(0);
                    let (label, path) = match f {
                        Folder::Shots => (s.shots_saved_in, self.shots_path.as_str()),
                        Folder::Recs => (s.recs_saved_in, self.recs_path.as_str()),
                    };
                    text.draw(c, label, Rect::new(tx, r.y + d(12.0), tw, d(20.0)), fs, NORMAL, pal.text, Align::Left);
                    let pr = Rect::new(tx, r.y + d(32.0), tw, d(16.0));
                    text.draw(c, path, pr, d(12.0), NORMAL, pal.text_secondary, Align::Left);
                    let hover = self.hover == Some(Hit::OpenFolder(f));
                    standard_button(c, text, br, s.open_folder, pal, hover, dpi);
                    let es = strings::s();
                    let hover = self.hover == Some(Hit::ChangeFolder(f));
                    standard_button(c, text, cr, es.change_folder, pal, hover, dpi);
                    if custom {
                        let hover = self.hover == Some(Hit::ResetFolder(f));
                        standard_button(c, text, rr, es.reset_folder, pal, hover, dpi);
                    }
                }
                Kind::Choice(ch) => {
                    let last = !self.items.get(i + 1).is_some_and(|n| is_child(&n.kind));
                    draw_card(c, r, (false, last), card_fill(pal, false), border, dpi);
                    let br = self
                        .hits
                        .iter()
                        .find(|(_, h)| *h == Hit::Choice(ch))
                        .map(|(rr, _)| rr.offset(ox, oy))
                        .unwrap_or_default();
                    let cur = ch.current(&st);
                    let desc = match ch {
                        Choice::NamePattern => strings::s().name_example.replace("{0}", &ch.sample(cur, &st)),
                        Choice::ShotFormat => strings::s().shot_format_desc.to_string(),
                    };
                    let tx = r.x + d(CHILD_TEXT_X);
                    let tw = (br.x - d(16.0) - tx).max(0);
                    let tr = Rect::new(tx, r.y + d(12.0), tw, d(20.0));
                    text.draw(c, ch.title(), tr, fs, NORMAL, pal.text, Align::Left);
                    let dr = Rect::new(tx, r.y + d(32.0), tw, d(16.0));
                    text.draw(c, &desc, dr, d(12.0), NORMAL, pal.text_secondary, Align::Left);
                    // Drop-down button: current value and a downward chevron.
                    let hover = self.hover == Some(Hit::Choice(ch));
                    standard_button(c, text, br, "", pal, hover, dpi);
                    let vr = Rect::new(br.x + d(12.0), br.y, (br.w - d(40.0)).max(0), br.h);
                    text.draw(c, ch.label(cur), vr, fs, NORMAL, pal.text, Align::Left);
                    let cy = br.y as f32 + br.h as f32 / 2.0;
                    chevron(c, (br.right() - d(18.0)) as f32, cy, dpf(8.0, dpi), false, pal.text, dpi);
                }
                Kind::ChildToggle { title, desc, key } => {
                    let last = !self.items.get(i + 1).is_some_and(|n| is_child(&n.kind));
                    draw_card(c, r, (false, last), card_fill(pal, false), border, dpi);
                    let tr = toggle_rect(r, dpi);
                    let on = key.get(&st);
                    toggle(c, tr.x, tr.y, on, self.hover == Some(Hit::Toggle(key)), pal, dpi);
                    let lr = Rect::new(tr.right() + d(12.0), r.y, d(100.0), r.h);
                    text.draw(c, if on { s.on } else { s.off }, lr, fs, NORMAL, pal.text, Align::Left);
                    let tx = r.x + d(CHILD_TEXT_X);
                    let tw = (tr.x - d(16.0) - tx).max(0);
                    text.draw(c, title, Rect::new(tx, r.y + d(12.0), tw, d(20.0)), fs, NORMAL, pal.text, Align::Left);
                    let dr = Rect::new(tx, r.y + d(32.0), tw, d(16.0));
                    text.draw(c, desc, dr, d(12.0), NORMAL, pal.text_secondary, Align::Left);
                }
                Kind::Swatches => {
                    draw_card(c, r, (false, false), card_fill(pal, false), border, dpi);
                    let lr = Rect::new(r.x + d(CHILD_TEXT_X), r.y, d(200.0), r.h);
                    text.draw(c, s.outline_color, lr, fs, NORMAL, pal.text, Align::Left);
                    for (j, col) in OUTLINE_COLORS.iter().enumerate() {
                        let sr = swatch_rect(r, j, dpi);
                        let (cx, cy) = (sr.x as f32 + sr.w as f32 / 2.0, sr.y as f32 + sr.h as f32 / 2.0);
                        let rad = sr.w as f32 / 2.0;
                        if st.outline_color == *col {
                            c.stroke_circle(cx, cy, rad, dpf(2.0, dpi), pal.accent);
                        } else if self.hover == Some(Hit::Swatch(j)) {
                            c.stroke_circle(cx, cy, rad, 1.0, pal.text_secondary);
                        }
                        c.fill_circle(cx, cy, rad - dpf(4.0, dpi), *col);
                        c.stroke_circle(cx, cy, rad - dpf(4.0, dpi), 1.0, pal.control_border);
                    }
                }
                Kind::Width => {
                    draw_card(c, r, (false, true), card_fill(pal, false), border, dpi);
                    let lr = Rect::new(r.x + d(CHILD_TEXT_X), r.y, d(200.0), r.h);
                    text.draw(c, s.outline_width, lr, fs, NORMAL, pal.text, Align::Left);
                    let tr = width_track(r, dpi);
                    let v = st.outline_width.clamp(WIDTH_MIN, WIDTH_MAX);
                    slider(c, tr, (v - WIDTH_MIN) as f32 / (WIDTH_MAX - WIDTH_MIN) as f32, pal, dpi);
                    let vr = Rect::new(tr.right() + d(8.0), r.y, d(SLIDER_LABEL_W - 8.0), r.h);
                    let label = PX_LABELS[(v - 1) as usize];
                    text.draw(c, label, vr, fs, NORMAL, pal.text, Align::Left);
                }
                Kind::Radios(e) => {
                    draw_card(c, r, (false, true), card_fill(pal, false), border, dpi);
                    let labels = radio_labels(e);
                    let hits = radio_hits(e);
                    for j in 0..hits.len() {
                        let row = radio_row(r, j, dpi);
                        let selected = match hits[j] {
                            Hit::Theme(m) => st.theme == m,
                            Hit::Lang(l) => st.language == l,
                            Hit::VideoCopy(v) => st.video_copy == v,
                            Hit::Gif(q) => st.gif_quality == q,
                            _ => false,
                        };
                        let rs = d(20.0);
                        let hover = self.hover == Some(hits[j]);
                        radio(c, row.x, row.y + (row.h - rs) / 2, selected, hover, pal, dpi);
                        let lr = Rect::new(row.x + d(28.0), row.y, (row.w - d(28.0)).max(0), row.h);
                        text.draw(c, labels[j], lr, fs, NORMAL, pal.text, Align::Left);
                    }
                }
                Kind::About => {
                    draw_card(c, r, (true, false), card_fill(pal, false), border, dpi);
                    let (status, action) = update_status();
                    let tx = r.x + d(TEXT_X);
                    let mut right = r.right() - d(TEXT_X);
                    let button = self.hits.iter().find(|(_, h)| *h == Hit::Update).map(|(rr, _)| rr.offset(ox, oy));
                    if let (Some(br), Some(label)) = (button, action) {
                        standard_button(c, text, br, label, pal, self.hover == Some(Hit::Update), dpi);
                        right = br.x - d(16.0);
                    }
                    let tw = (right - tx).max(0);
                    if status.is_empty() {
                        text.draw(c, &self.version, Rect::new(tx, r.y, tw, r.h), fs, NORMAL, pal.text, Align::Left);
                    } else {
                        let tr = Rect::new(tx, r.y + d(12.0), tw, d(20.0));
                        text.draw(c, &self.version, tr, fs, NORMAL, pal.text, Align::Left);
                        let dr = Rect::new(tx, r.y + d(32.0), tw, d(16.0));
                        text.draw(c, &status, dr, d(12.0), NORMAL, pal.text_secondary, Align::Left);
                    }
                }
                Kind::AboutRow => {
                    draw_card(c, r, (false, true), card_fill(pal, false), border, dpi);
                    // The copyright gives way to the links in a narrow window.
                    let links =
                        [Link::Repo, Link::License].map(|l| text.measure(l.label(), fs, NORMAL).0 + d(LINK_GAP));
                    let left = r.x + d(TEXT_X) + links.iter().sum::<i32>();
                    let room = r.right() - d(TEXT_X) - left;
                    if text.measure(s.about_copyright, d(12.0), NORMAL).0 <= room {
                        let cr = Rect::new(left, r.y, room, r.h);
                        text.draw(c, s.about_copyright, cr, d(12.0), NORMAL, pal.text_secondary, Align::Right);
                    }
                }
                Kind::Link(l) => {
                    let hover = self.hover == Some(Hit::Link(l));
                    hyperlink(c, text, (r.x, r.y, r.h), l.label(), fs, pal, hover);
                }
            }
        }

        // Thin overlay scrollbar.
        if self.content_h > area.h && area.h > d(16.0) {
            let track_h = (area.h - d(8.0)) as f32;
            let thumb_h = (track_h * area.h as f32 / self.content_h as f32).max(dpf(32.0, dpi));
            let thumb_h = thumb_h.min(track_h);
            let max_scroll = (self.content_h - area.h) as f32;
            let ty = area.y as f32 + dpf(4.0, dpi) + (track_h - thumb_h) * (self.scroll as f32 / max_scroll);
            let tx = (area.right() - d(7.0)) as f32;
            c.fill_round_rect(tx, ty, dpf(3.0, dpi), thumb_h, dpf(1.5, dpi), pal.text_secondary.with_alpha(0x90));
        }
        c.set_clip(old_clip);
    }

    pub fn mouse_move(&mut self, x: i32, y: i32) -> PageEvent {
        self.last_pos = Some((x, y));
        if self.dragging {
            return if self.set_width_from(x) { PageEvent::Redraw } else { PageEvent::None };
        }
        let (h, card) = (self.hit(x, y), self.card_at(x, y));
        if h != self.hover || card != self.hover_card {
            self.hover = h;
            self.hover_card = card;
            PageEvent::Redraw
        } else {
            PageEvent::None
        }
    }

    /// Button press: starts dragging the thickness slider, or arms a click.
    pub fn mouse_down(&mut self, x: i32, y: i32) -> PageEvent {
        self.last_pos = Some((x, y));
        let h = self.hit(x, y);
        self.pressed = h;
        if h == Some(Hit::Width) {
            self.dragging = true;
            self.set_width_from(x);
            return PageEvent::Redraw;
        }
        if h.is_some() {
            PageEvent::Redraw
        } else {
            PageEvent::None
        }
    }

    /// Button release: clicks the control that was pressed if the pointer is still on it.
    pub fn mouse_up(&mut self, owner: HWND, x: i32, y: i32) -> PageEvent {
        self.last_pos = Some((x, y));
        let pressed = self.pressed.take();
        if self.dragging {
            self.dragging = false;
            self.hover = self.hit(x, y);
            return PageEvent::Redraw;
        }
        match pressed {
            Some(p) if self.hit(x, y) == Some(p) => self.click(owner, p),
            Some(_) => PageEvent::Redraw,
            None => PageEvent::None,
        }
    }

    pub fn mouse_leave(&mut self) -> PageEvent {
        self.last_pos = None;
        if self.dragging {
            return PageEvent::None;
        }
        if self.hover.is_some() || self.hover_card.is_some() {
            self.hover = None;
            self.hover_card = None;
            PageEvent::Redraw
        } else {
            PageEvent::None
        }
    }

    /// Mouse wheel, in raw `WHEEL_DELTA` units (positive = away from the user = scroll up).
    pub fn wheel(&mut self, delta: i32) -> PageEvent {
        let step = (delta as f32 / 120.0 * dpf(WHEEL_STEP, self.dpi)).round() as i32;
        if self.set_scroll(self.scroll - step) {
            PageEvent::Redraw
        } else {
            PageEvent::None
        }
    }

    /// Key press: Esc, Backspace and Alt+Left go back; arrows, Page Up/Down, Home and End scroll.
    pub fn key(&mut self, vk: u32) -> PageEvent {
        const ESC: u32 = VK_ESCAPE as u32;
        const BACK: u32 = VK_BACK as u32;
        const LEFT: u32 = VK_LEFT as u32;
        const UP: u32 = VK_UP as u32;
        const DOWN: u32 = VK_DOWN as u32;
        const PRIOR: u32 = VK_PRIOR as u32;
        const NEXT: u32 = VK_NEXT as u32;
        const HOME: u32 = VK_HOME as u32;
        const END: u32 = VK_END as u32;
        let line = dp(WHEEL_STEP, self.dpi);
        let page = (self.area.h - line).max(line);
        let target = match vk {
            ESC | BACK => return PageEvent::Back,
            LEFT if unsafe { GetKeyState(VK_MENU as i32) } < 0 => return PageEvent::Back,
            UP => self.scroll - line,
            DOWN => self.scroll + line,
            PRIOR => self.scroll - page,
            NEXT => self.scroll + page,
            HOME => 0,
            END => self.content_h,
            _ => return PageEvent::None,
        };
        if self.set_scroll(target) {
            PageEvent::Redraw
        } else {
            PageEvent::None
        }
    }

    /// `true` over links.
    pub fn wants_hand_cursor(&self, x: i32, y: i32) -> bool {
        matches!(self.hit(x, y), Some(Hit::Link(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure(s: &str, size: i32, _weight: i32) -> i32 {
        s.chars().count() as i32 * size / 2
    }

    /// A page laid out at 96 dpi in a 1084×800 area starting 31 px below the window top.
    fn page(expanded: [bool; EXP_COUNT]) -> SettingsPage {
        let mut p = SettingsPage::new();
        p.expanded = expanded;
        p.area = Rect::new(0, 31, 1084, 800);
        p.layout(p.area.w, 96, &mut measure);
        p
    }

    fn open(list: &[Exp]) -> [bool; EXP_COUNT] {
        let mut e = [false; EXP_COUNT];
        for x in list {
            e[*x as usize] = true;
        }
        e
    }

    fn card(p: &SettingsPage, pred: impl Fn(&Kind) -> bool) -> Rect {
        p.items.iter().find(|it| pred(&it.kind)).map(|it| it.rect).expect("item")
    }

    #[test]
    fn expanding_adds_child_rows() {
        let closed = page(open(&[])).content_h;
        let one = dp(CHILD_GAP, 96) + dp(CHILD_H, 96);
        // Folder, file name, image format, monthly folders and saving edits.
        assert_eq!(page(open(&[Exp::Shots])).content_h, closed + 5 * one);
        assert_eq!(page(open(&[Exp::Recs])).content_h, closed + one);
        assert_eq!(page(open(&[Exp::Outline])).content_h, closed + 2 * one);
        let radios = dp(CHILD_GAP, 96) + dp(2.0 * RADIO_PAD + 3.0 * RADIO_ROW, 96);
        assert_eq!(page(open(&[Exp::Theme, Exp::Lang])).content_h, closed + 2 * radios);
        assert_eq!(page(open(&[Exp::Shots, Exp::Outline])).content_h, closed + 7 * one);
        let two = dp(CHILD_GAP, 96) + dp(2.0 * RADIO_PAD + 2.0 * RADIO_ROW, 96);
        assert_eq!(page(open(&[Exp::VideoCopy, Exp::GifQuality])).content_h, closed + two + radios);
    }

    #[test]
    fn layout_matches_reference_metrics() {
        let p = page(open(&[Exp::Shots]));
        // 1084 px wide: 57 px margins on both sides.
        let first = card(&p, |k| matches!(k, Kind::Card { key: Some(Key::AutoCopy), .. }));
        assert_eq!(first, Rect::new(57, 77 + 29, 1084 - 114, 62));
        let save = card(&p, |k| matches!(k, Kind::Card { key: Some(Key::AutoSave), .. }));
        assert_eq!(save.y, first.bottom() + 6);
        assert_eq!(save.h, 64);
        let folder = card(&p, |k| *k == Kind::Folder(Folder::Shots));
        assert_eq!(folder.y, save.bottom() + 1);
        // Content never grows past 1000 px and is centred beyond that.
        let mut wide = SettingsPage::new();
        wide.layout(2000, 96, &mut measure);
        let first = card(&wide, |k| matches!(k, Kind::Card { key: Some(Key::AutoCopy), .. }));
        assert_eq!((first.x, first.w), (500, 1000));
    }

    #[test]
    fn scroll_is_clamped() {
        assert_eq!(clamp_scroll(-5, 1000, 400), 0);
        assert_eq!(clamp_scroll(700, 1000, 400), 600);
        assert_eq!(clamp_scroll(50, 300, 400), 0);

        let mut p = page(open(&[]));
        p.area.h = 400;
        let max = p.content_h - 400;
        assert!(max > 0);
        assert_eq!(p.wheel(-120), PageEvent::Redraw);
        assert_eq!(p.scroll, 48);
        p.wheel(-120 * 1000);
        assert_eq!(p.scroll, max);
        assert_eq!(p.wheel(-120), PageEvent::None);
        p.wheel(120 * 1000);
        assert_eq!(p.scroll, 0);
        assert_eq!(p.wheel(120), PageEvent::None);
        assert_eq!(p.key(VK_END as u32), PageEvent::Redraw);
        assert_eq!(p.scroll, max);
        p.key(VK_HOME as u32);
        assert_eq!(p.scroll, 0);
    }

    #[test]
    fn hit_testing() {
        let mut p = page(open(&[Exp::Shots]));
        let first = card(&p, |k| matches!(k, Kind::Card { key: Some(Key::AutoCopy), .. }));
        let tr = toggle_rect(first, 96);
        // Page coordinates -> client coordinates (area starts at y = 31).
        let (x, y) = (tr.x + 10, tr.y + 10 + 31);
        assert_eq!(p.hit(x, y), Some(Hit::Toggle(Key::AutoCopy)));
        // The On/Off label is part of the toggle.
        assert_eq!(p.hit(tr.right() + 30, y), Some(Hit::Toggle(Key::AutoCopy)));
        // The body of a plain card does nothing; the body of an expander toggles it.
        assert_eq!(p.hit(first.x + 20, y), None);
        let save = card(&p, |k| matches!(k, Kind::Card { key: Some(Key::AutoSave), .. }));
        assert_eq!(p.hit(save.x + 20, save.y + 31 + 10), Some(Hit::Expander(Exp::Shots)));
        let st = toggle_rect(save, 96);
        assert_eq!(p.hit(st.x + 5, st.y + 31 + 5), Some(Hit::Toggle(Key::AutoSave)));
        let folder = card(&p, |k| *k == Kind::Folder(Folder::Shots));
        let b = folder_button(folder, 96);
        assert_eq!(p.hit(b.x + 5, b.y + 31 + 5), Some(Hit::OpenFolder(Folder::Shots)));
        // Back button, left of the title.
        assert_eq!(p.hit(20, 31 + 30), Some(Hit::Back));
        // Outside the page area.
        assert_eq!(p.hit(x, 10), None);
        // Scrolling moves the targets.
        p.scroll = 50;
        assert_eq!(p.hit(x, y - 50), Some(Hit::Toggle(Key::AutoCopy)));
        assert_ne!(p.hit(x, y), Some(Hit::Toggle(Key::AutoCopy)));
    }

    #[test]
    fn auto_save_rows() {
        let at = |p: &SettingsPage, r: Rect| p.hit(r.x + 5, r.y + 31 + 5);
        let mut p = page(open(&[Exp::Shots, Exp::Recs]));
        // Tall enough for the recordings row to be on screen.
        p.area.h = 4000;
        let folder = card(&p, |k| *k == Kind::Folder(Folder::Shots));
        assert_eq!(at(&p, change_button(folder, 96)), Some(Hit::ChangeFolder(Folder::Shots)));
        // No custom folder: nothing to reset.
        assert_eq!(at(&p, reset_button(folder, 96)), None);
        let recs = card(&p, |k| *k == Kind::Folder(Folder::Recs));
        assert_eq!(at(&p, change_button(recs, 96)), Some(Hit::ChangeFolder(Folder::Recs)));
        let pattern = card(&p, |k| *k == Kind::Choice(Choice::NamePattern));
        assert_eq!(pattern.y, folder.bottom() + 1);
        let (dd, _) = *p.hits.iter().find(|(_, h)| *h == Hit::Choice(Choice::NamePattern)).expect("drop-down");
        assert_eq!(dd.right(), pattern.right() - dp(CHILD_RIGHT, 96));
        assert_eq!(at(&p, dd), Some(Hit::Choice(Choice::NamePattern)));
        let monthly = card(&p, |k| matches!(k, Kind::ChildToggle { key: Key::Monthly, .. }));
        assert_eq!(at(&p, toggle_rect(monthly, 96)), Some(Hit::Toggle(Key::Monthly)));
        let edits = card(&p, |k| matches!(k, Kind::ChildToggle { key: Key::SaveEdits, .. }));
        assert_eq!(edits.y, monthly.bottom() + 1);
        assert_eq!(at(&p, toggle_rect(edits, 96)), Some(Hit::Toggle(Key::SaveEdits)));

        // A custom folder can be reset.
        let mut s = Settings::default();
        s.shots_dir = r"D:\Capturas".to_string();
        settings::init(s);
        let p = page(open(&[Exp::Shots]));
        let folder = card(&p, |k| *k == Kind::Folder(Folder::Shots));
        assert_eq!(at(&p, reset_button(folder, 96)), Some(Hit::ResetFolder(Folder::Shots)));
        settings::init(Settings::default());
    }

    #[test]
    fn choices_cover_every_option() {
        let mut s = Settings::default();
        for c in [Choice::NamePattern, Choice::ShotFormat] {
            for i in 0..c.count() {
                c.set(&mut s, i);
                assert_eq!(c.current(&s), i);
                assert!(!c.label(i).is_empty());
            }
        }
        assert_eq!(s.name_pattern, NamePattern::WithApp);
        assert_eq!(s.shot_format, ShotFormat::Jpg);
        assert!(sample_name(NamePattern::Compact, ShotFormat::Jpg).ends_with(".jpg"));
    }

    #[test]
    fn about_lines_up_with_the_cards() {
        let mut p = page(open(&[]));
        p.area.h = 4000;
        let lang = card(&p, |k| matches!(k, Kind::Card { exp: Some(Exp::Lang), .. }));
        let about = card(&p, |k| *k == Kind::About);
        assert_eq!((about.x, about.w), (lang.x, lang.w));
        // The button keeps the card's inner margin.
        let (button, _) = *p.hits.iter().find(|(_, h)| *h == Hit::Update).expect("update button");
        assert_eq!(about.right() - button.right(), dp(TEXT_X, 96));
        assert_eq!(p.hit(button.x + 5, button.y + 31 + 5), Some(Hit::Update));
        // The links share one row under the card.
        let row = card(&p, |k| *k == Kind::AboutRow);
        assert_eq!(row.y, about.bottom() + 1);
        let repo = card(&p, |k| *k == Kind::Link(Link::Repo));
        let license = card(&p, |k| *k == Kind::Link(Link::License));
        assert_eq!((repo.x, repo.y), (about.x + dp(TEXT_X, 96), license.y));
        assert!(license.x > repo.right() && license.right() < row.right());
        assert_eq!(p.hit(license.x + 5, license.y + 31 + 5), Some(Hit::Link(Link::License)));
    }

    #[test]
    fn back_keys() {
        let mut p = page(open(&[]));
        assert_eq!(p.key(VK_ESCAPE as u32), PageEvent::Back);
        assert_eq!(p.key(VK_BACK as u32), PageEvent::Back);
    }
}
