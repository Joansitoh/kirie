//! Persistent settings stored as a small INI-like file in `%APPDATA%\Kirie\settings.ini`.

use std::path::PathBuf;

use crate::aspect::Aspect;
use crate::hotkey::{Hotkey, SHIFT, WIN};
use crate::i18n::LangSetting;
use crate::raster::{Color, Rect};
use crate::theme::ThemeMode;

/// How a snip is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnipMode {
    Rect,
    Window,
    /// A part of a window: a panel, a field, a button…
    Element,
    Full,
    Freeform,
}

impl SnipMode {
    pub const ALL: [SnipMode; 5] =
        [SnipMode::Rect, SnipMode::Window, SnipMode::Element, SnipMode::Full, SnipMode::Freeform];

    fn key(self) -> &'static str {
        match self {
            SnipMode::Rect => "rect",
            SnipMode::Window => "window",
            SnipMode::Element => "element",
            SnipMode::Full => "full",
            SnipMode::Freeform => "freeform",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        SnipMode::ALL.into_iter().find(|m| m.key() == s)
    }
}

/// How automatically saved screenshots and recordings are named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamePattern {
    /// `"<prefix> 2026-12-18 103512"`.
    Classic,
    /// `"2026-12-18_10-35-12"`.
    Compact,
    /// `"<prefix> - <App> - 2026-12-18 103512"`, with the application the capture was taken from.
    WithApp,
}

impl NamePattern {
    pub const ALL: [NamePattern; 3] = [NamePattern::Classic, NamePattern::Compact, NamePattern::WithApp];

    fn key(self) -> &'static str {
        match self {
            NamePattern::Classic => "default",
            NamePattern::Compact => "compact",
            NamePattern::WithApp => "app",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        NamePattern::ALL.into_iter().find(|p| p.key() == s)
    }
}

/// File format of automatically saved screenshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotFormat {
    Png,
    Jpg,
}

impl ShotFormat {
    pub const ALL: [ShotFormat; 2] = [ShotFormat::Png, ShotFormat::Jpg];

    /// File extension, which also selects the encoder ([`crate::encode::save`]).
    pub fn extension(self) -> &'static str {
        match self {
            ShotFormat::Png => "png",
            ShotFormat::Jpg => "jpg",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "png" => Some(ShotFormat::Png),
            "jpg" | "jpeg" => Some(ShotFormat::Jpg),
            _ => None,
        }
    }
}

/// What "Copy" puts on the clipboard for a screen recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCopy {
    /// An animated GIF made from the video (pastes as an animation almost everywhere).
    Gif,
    /// The MP4 file itself.
    Mp4,
}

impl VideoCopy {
    pub const ALL: [VideoCopy; 2] = [VideoCopy::Gif, VideoCopy::Mp4];

    fn key(self) -> &'static str {
        match self {
            VideoCopy::Gif => "gif",
            VideoCopy::Mp4 => "mp4",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        VideoCopy::ALL.into_iter().find(|m| m.key() == s)
    }
}

/// Size / smoothness trade-off of the GIFs made from recordings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GifQuality {
    /// 10 fps, at most 480 px wide: small files for chats.
    Small,
    /// 15 fps, at most 800 px wide.
    Balanced,
    /// 24 fps, at most 1280 px wide.
    High,
}

impl GifQuality {
    pub const ALL: [GifQuality; 3] = [GifQuality::Small, GifQuality::Balanced, GifQuality::High];

    fn key(self) -> &'static str {
        match self {
            GifQuality::Small => "small",
            GifQuality::Balanced => "balanced",
            GifQuality::High => "high",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        GifQuality::ALL.into_iter().find(|m| m.key() == s)
    }

    /// `(frames per second, largest width, largest height)`.
    pub fn params(self) -> (u32, u32, u32) {
        match self {
            GifQuality::Small => (10, 480, 480),
            GifQuality::Balanced => (15, 800, 800),
            GifQuality::High => (24, 1280, 1280),
        }
    }
}

pub const DEFAULT_SNIP_KEYS: Hotkey = Hotkey::new(WIN | SHIFT, b'S' as u16);
pub const DEFAULT_RECORD_KEYS: Hotkey = Hotkey::new(WIN | SHIFT, b'R' as u16);
pub const DEFAULT_TEXT_KEYS: Hotkey = Hotkey::new(WIN | SHIFT, b'T' as u16);
/// "A" for area and again; Windows gives the combination no use. Off until the user turns it on.
pub const DEFAULT_REPEAT_KEYS: Hotkey = Hotkey::new(WIN | SHIFT, b'A' as u16);

/// Valid delays (seconds), in the order shown in menus.
pub const DELAYS: [u32; 4] = [0, 3, 5, 10];

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// The snip shortcut ([`Settings::snip_keys`]) is on.
    pub hotkey_win_shift_s: bool,
    pub hotkey_print_screen: bool,
    /// The recording shortcut ([`Settings::record_keys`]) is on.
    pub hotkey_record: bool,
    /// The text capture shortcut ([`Settings::text_keys`]) is on.
    pub hotkey_text: bool,
    /// The "repeat last area" shortcut ([`Settings::repeat_keys`]) is on.
    pub hotkey_repeat: bool,
    /// Starts a snip (default `Win+Shift+S`).
    pub snip_keys: Hotkey,
    /// Starts a screen recording (default `Win+Shift+R`).
    pub record_keys: Hotkey,
    /// Snips an area and copies its text instead of the image (default `Win+Shift+T`).
    pub text_keys: Hotkey,
    /// Captures [`Settings::last_area`] again without the overlay (default `Win+Shift+A`).
    pub repeat_keys: Hotkey,
    /// Screen rectangle of the last area or window snip.
    pub last_area: Option<Rect>,
    /// The overlay shows the magnifier next to the mouse pointer too, not only for the keyboard.
    pub magnifier: bool,
    /// Recordings go straight to `Videos\Screen Recordings`; otherwise Kirie asks where.
    pub record_auto_save: bool,
    /// Format "Copy" uses for recordings.
    pub video_copy: VideoCopy,
    pub gif_quality: GifQuality,
    pub auto_copy: bool,
    pub auto_save: bool,
    pub ask_save: bool,
    pub multiple_windows: bool,
    pub outline: bool,
    pub outline_color: Color,
    pub outline_width: u32,
    pub show_toast: bool,
    pub theme: ThemeMode,
    pub language: LangSetting,
    pub start_with_windows: bool,
    /// Kirie runs as administrator, so its shortcuts also work over windows that do.
    pub run_as_admin: bool,
    pub mode: SnipMode,
    /// Proportion the selection rectangle of a snip is locked to.
    pub aspect: Aspect,
    /// How the area of a recording is selected.
    pub record_mode: SnipMode,
    pub record_aspect: Aspect,
    pub delay: u32,
    pub pen_color: Color,
    pub pen_size: u32,
    pub highlighter_color: Color,
    pub highlighter_size: u32,
    /// Custom folder for screenshots; empty means `Pictures\Screenshots`.
    pub shots_dir: String,
    /// Custom folder for screen recordings; empty means `Videos\Screen Recordings`.
    pub recs_dir: String,
    /// How automatically saved screenshots and recordings are named.
    pub name_pattern: NamePattern,
    /// Format of automatically saved screenshots.
    pub shot_format: ShotFormat,
    /// Automatic saves go into a `YYYY-MM` subfolder.
    pub monthly_folders: bool,
    /// Annotating an automatically saved screenshot writes the result back to its file.
    pub save_edits: bool,
    /// Screenshots include the mouse pointer, where it was when the snip started.
    pub shot_pointer: bool,
    /// Screen recordings include the mouse pointer.
    pub record_pointer: bool,
    /// Look for new versions in the background and download them (they install at the next start).
    pub auto_update: bool,
    /// The welcome card that offers to make Kirie the snipping tool was answered.
    pub setup_asked: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hotkey_win_shift_s: true,
            hotkey_print_screen: false,
            hotkey_record: true,
            hotkey_text: true,
            hotkey_repeat: false,
            snip_keys: DEFAULT_SNIP_KEYS,
            record_keys: DEFAULT_RECORD_KEYS,
            text_keys: DEFAULT_TEXT_KEYS,
            repeat_keys: DEFAULT_REPEAT_KEYS,
            last_area: None,
            magnifier: false,
            record_auto_save: true,
            video_copy: VideoCopy::Gif,
            gif_quality: GifQuality::Balanced,
            auto_copy: true,
            auto_save: true,
            ask_save: true,
            multiple_windows: false,
            outline: false,
            outline_color: Color::hex(0xE81224),
            outline_width: 2,
            show_toast: true,
            theme: ThemeMode::System,
            language: LangSetting::System,
            start_with_windows: false,
            run_as_admin: false,
            mode: SnipMode::Element,
            aspect: Aspect::Free,
            record_mode: SnipMode::Rect,
            record_aspect: Aspect::Free,
            delay: 0,
            pen_color: Color::hex(0x000000),
            pen_size: 4,
            highlighter_color: Color::hex(0xFFE600),
            highlighter_size: 16,
            shots_dir: String::new(),
            recs_dir: String::new(),
            name_pattern: NamePattern::Classic,
            shot_format: ShotFormat::Png,
            monthly_folders: false,
            save_edits: false,
            shot_pointer: false,
            record_pointer: true,
            auto_update: true,
            setup_asked: false,
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn b(v: bool) -> &'static str {
    if v {
        "true"
    } else {
        "false"
    }
}

/// `x,y,w,h`.
fn rect_config(r: Rect) -> String {
    format!("{},{},{},{}", r.x, r.y, r.w, r.h)
}

/// Reads [`rect_config`] output; `None` for anything else, or an empty rectangle.
fn parse_rect(v: &str) -> Option<Rect> {
    let n = v.split(',').map(|p| p.trim().parse::<i32>()).collect::<Result<Vec<_>, _>>().ok()?;
    match n[..] {
        [x, y, w, h] if w > 0 && h > 0 => Some(Rect::new(x, y, w, h)),
        _ => None,
    }
}

impl Settings {
    /// `%APPDATA%\Kirie`.
    pub fn dir() -> PathBuf {
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        base.join("Kirie")
    }

    pub fn path() -> PathBuf {
        Self::dir().join("settings.ini")
    }

    pub fn load() -> Settings {
        match std::fs::read_to_string(Self::path()) {
            Ok(text) => Self::parse(&text),
            Err(_) => Settings::default(),
        }
    }

    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "hotkey_win_shift_s" => s.hotkey_win_shift_s = parse_bool(v).unwrap_or(s.hotkey_win_shift_s),
                "hotkey_print_screen" => s.hotkey_print_screen = parse_bool(v).unwrap_or(s.hotkey_print_screen),
                "hotkey_record" => s.hotkey_record = parse_bool(v).unwrap_or(s.hotkey_record),
                "hotkey_text" => s.hotkey_text = parse_bool(v).unwrap_or(s.hotkey_text),
                "hotkey_repeat" => s.hotkey_repeat = parse_bool(v).unwrap_or(s.hotkey_repeat),
                "snip_keys" => s.snip_keys = Hotkey::parse(v).unwrap_or(s.snip_keys),
                "record_keys" => s.record_keys = Hotkey::parse(v).unwrap_or(s.record_keys),
                "text_keys" => s.text_keys = Hotkey::parse(v).unwrap_or(s.text_keys),
                "repeat_keys" => s.repeat_keys = Hotkey::parse(v).unwrap_or(s.repeat_keys),
                "last_area" => s.last_area = parse_rect(v),
                "magnifier" => s.magnifier = parse_bool(v).unwrap_or(s.magnifier),
                "record_auto_save" => s.record_auto_save = parse_bool(v).unwrap_or(s.record_auto_save),
                "video_copy" => s.video_copy = VideoCopy::parse(v).unwrap_or(s.video_copy),
                "gif_quality" => s.gif_quality = GifQuality::parse(v).unwrap_or(s.gif_quality),
                "auto_copy" => s.auto_copy = parse_bool(v).unwrap_or(s.auto_copy),
                "auto_save" => s.auto_save = parse_bool(v).unwrap_or(s.auto_save),
                "ask_save" => s.ask_save = parse_bool(v).unwrap_or(s.ask_save),
                "multiple_windows" => s.multiple_windows = parse_bool(v).unwrap_or(s.multiple_windows),
                "outline" => s.outline = parse_bool(v).unwrap_or(s.outline),
                "outline_color" => s.outline_color = Color::parse_hex(v).unwrap_or(s.outline_color),
                "outline_width" => {
                    s.outline_width = v.parse::<u32>().map(|w| w.clamp(1, 16)).unwrap_or(s.outline_width)
                }
                "show_toast" => s.show_toast = parse_bool(v).unwrap_or(s.show_toast),
                "theme" => {
                    s.theme = match v {
                        "light" => ThemeMode::Light,
                        "dark" => ThemeMode::Dark,
                        _ => ThemeMode::System,
                    }
                }
                "language" => {
                    s.language = match v {
                        "es" => LangSetting::Es,
                        "en" => LangSetting::En,
                        _ => LangSetting::System,
                    }
                }
                "start_with_windows" => s.start_with_windows = parse_bool(v).unwrap_or(s.start_with_windows),
                "run_as_admin" => s.run_as_admin = parse_bool(v).unwrap_or(s.run_as_admin),
                "mode" => s.mode = SnipMode::parse(v).unwrap_or(s.mode),
                "aspect" => s.aspect = Aspect::parse(v).unwrap_or(s.aspect),
                "record_mode" => s.record_mode = SnipMode::parse(v).unwrap_or(s.record_mode),
                "record_aspect" => s.record_aspect = Aspect::parse(v).unwrap_or(s.record_aspect),
                "delay" => s.delay = v.parse::<u32>().ok().filter(|d| DELAYS.contains(d)).unwrap_or(s.delay),
                "pen_color" => s.pen_color = Color::parse_hex(v).unwrap_or(s.pen_color),
                "pen_size" => s.pen_size = v.parse::<u32>().map(|w| w.clamp(1, 48)).unwrap_or(s.pen_size),
                "highlighter_color" => s.highlighter_color = Color::parse_hex(v).unwrap_or(s.highlighter_color),
                "highlighter_size" => {
                    s.highlighter_size = v.parse::<u32>().map(|w| w.clamp(2, 64)).unwrap_or(s.highlighter_size)
                }
                "shots_dir" => s.shots_dir = v.to_string(),
                "recs_dir" => s.recs_dir = v.to_string(),
                "name_pattern" => s.name_pattern = NamePattern::parse(v).unwrap_or(s.name_pattern),
                "shot_format" => s.shot_format = ShotFormat::parse(v).unwrap_or(s.shot_format),
                "monthly_folders" => s.monthly_folders = parse_bool(v).unwrap_or(s.monthly_folders),
                "save_edits" => s.save_edits = parse_bool(v).unwrap_or(s.save_edits),
                "shot_pointer" => s.shot_pointer = parse_bool(v).unwrap_or(s.shot_pointer),
                "record_pointer" => s.record_pointer = parse_bool(v).unwrap_or(s.record_pointer),
                "auto_update" => s.auto_update = parse_bool(v).unwrap_or(s.auto_update),
                "setup_asked" => s.setup_asked = parse_bool(v).unwrap_or(s.setup_asked),
                _ => {}
            }
        }
        s
    }

    pub fn serialize(&self) -> String {
        let theme = match self.theme {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        let lang = match self.language {
            LangSetting::System => "system",
            LangSetting::Es => "es",
            LangSetting::En => "en",
        };
        let mut o = String::from("# Kirie settings\n[kirie]\n");
        let mut kv = |k: &str, v: &str| {
            o.push_str(k);
            o.push('=');
            o.push_str(v);
            o.push('\n');
        };
        kv("hotkey_win_shift_s", b(self.hotkey_win_shift_s));
        kv("hotkey_print_screen", b(self.hotkey_print_screen));
        kv("hotkey_record", b(self.hotkey_record));
        kv("hotkey_text", b(self.hotkey_text));
        kv("hotkey_repeat", b(self.hotkey_repeat));
        kv("snip_keys", &self.snip_keys.to_config());
        kv("record_keys", &self.record_keys.to_config());
        kv("text_keys", &self.text_keys.to_config());
        kv("repeat_keys", &self.repeat_keys.to_config());
        kv("last_area", &self.last_area.map(rect_config).unwrap_or_default());
        kv("magnifier", b(self.magnifier));
        kv("record_auto_save", b(self.record_auto_save));
        kv("video_copy", self.video_copy.key());
        kv("gif_quality", self.gif_quality.key());
        kv("auto_copy", b(self.auto_copy));
        kv("auto_save", b(self.auto_save));
        kv("ask_save", b(self.ask_save));
        kv("multiple_windows", b(self.multiple_windows));
        kv("outline", b(self.outline));
        kv("outline_color", &self.outline_color.to_hex_string());
        kv("outline_width", &self.outline_width.to_string());
        kv("show_toast", b(self.show_toast));
        kv("theme", theme);
        kv("language", lang);
        kv("start_with_windows", b(self.start_with_windows));
        kv("run_as_admin", b(self.run_as_admin));
        kv("mode", self.mode.key());
        kv("aspect", self.aspect.key());
        kv("record_mode", self.record_mode.key());
        kv("record_aspect", self.record_aspect.key());
        kv("delay", &self.delay.to_string());
        kv("pen_color", &self.pen_color.to_hex_string());
        kv("pen_size", &self.pen_size.to_string());
        kv("highlighter_color", &self.highlighter_color.to_hex_string());
        kv("highlighter_size", &self.highlighter_size.to_string());
        kv("shots_dir", &self.shots_dir);
        kv("recs_dir", &self.recs_dir);
        kv("name_pattern", self.name_pattern.key());
        kv("shot_format", self.shot_format.extension());
        kv("monthly_folders", b(self.monthly_folders));
        kv("save_edits", b(self.save_edits));
        kv("shot_pointer", b(self.shot_pointer));
        kv("record_pointer", b(self.record_pointer));
        kv("auto_update", b(self.auto_update));
        kv("setup_asked", b(self.setup_asked));
        o
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(Self::dir())?;
        std::fs::write(Self::path(), self.serialize())
    }
}

// --- Process-wide store (UI thread) --------------------------------------------------------

thread_local! {
    static CURRENT: std::cell::RefCell<Settings> = std::cell::RefCell::new(Settings::default());
    static ON_CHANGE: std::cell::Cell<Option<fn(&Settings, &Settings)>> = const { std::cell::Cell::new(None) };
}

/// Installs the settings loaded at startup.
pub fn init(s: Settings) {
    CURRENT.with(|c| *c.borrow_mut() = s);
}

/// Snapshot of the current settings.
pub fn current() -> Settings {
    CURRENT.with(|c| c.borrow().clone())
}

/// Called after every effective change with `(old, new)`.
pub fn set_on_change(cb: fn(&Settings, &Settings)) {
    ON_CHANGE.with(|c| c.set(Some(cb)));
}

/// Mutates, persists and broadcasts the settings.
pub fn update(f: impl FnOnce(&mut Settings)) {
    let (old, new) = CURRENT.with(|c| {
        let old = c.borrow().clone();
        f(&mut c.borrow_mut());
        let new = c.borrow().clone();
        (old, new)
    });
    if old != new {
        let _ = new.save();
        if let Some(cb) = ON_CHANGE.with(|c| c.get()) {
            cb(&old, &new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mut s = Settings::default();
        s.auto_save = false;
        s.mode = SnipMode::Freeform;
        s.aspect = Aspect::Square;
        s.record_mode = SnipMode::Element;
        s.run_as_admin = true;
        s.record_aspect = Aspect::Vertical;
        s.delay = 5;
        s.theme = ThemeMode::Dark;
        s.language = LangSetting::En;
        s.outline_color = Color::hex(0x123456);
        s.hotkey_record = false;
        s.record_auto_save = false;
        s.video_copy = VideoCopy::Mp4;
        s.gif_quality = GifQuality::High;
        s.hotkey_text = false;
        s.snip_keys = Hotkey::new(crate::hotkey::CTRL | SHIFT, b'X' as u16);
        s.text_keys = Hotkey::parse("Win+Alt+F2").unwrap_or_default();
        s.shots_dir = r"D:\Capturas\Ejemplo".to_string();
        // An `=` inside the value must survive the `key=value` split.
        s.recs_dir = r"E:\Vídeos = demo".to_string();
        s.name_pattern = NamePattern::WithApp;
        s.shot_format = ShotFormat::Jpg;
        s.monthly_folders = true;
        s.save_edits = true;
        s.shot_pointer = true;
        s.record_pointer = false;
        s.auto_update = false;
        s.setup_asked = true;
        s.hotkey_repeat = true;
        s.repeat_keys = Hotkey::new(crate::hotkey::CTRL | SHIFT, b'Q' as u16);
        s.last_area = Some(Rect::new(-1920, 40, 640, 480));
        s.magnifier = true;
        assert_eq!(Settings::parse(&s.serialize()), s);
    }

    #[test]
    fn repeat_and_magnifier_are_opt_in() {
        let s = Settings::parse("");
        assert!(!s.hotkey_repeat && !s.magnifier);
        assert_eq!(s.repeat_keys, DEFAULT_REPEAT_KEYS);
        assert_eq!(s.last_area, None);
        for bad in ["", "1,2,3", "1,2,3,4,5", "1,2,0,4", "a,b,c,d"] {
            assert_eq!(parse_rect(bad), None, "{bad}");
        }
        assert_eq!(parse_rect("-5, 6, 7, 8"), Some(Rect::new(-5, 6, 7, 8)));
    }

    #[test]
    fn auto_save_defaults() {
        let s = Settings::parse("");
        assert!(s.shots_dir.is_empty() && s.recs_dir.is_empty());
        assert_eq!(s.name_pattern, NamePattern::Classic);
        assert_eq!(s.shot_format, ShotFormat::Png);
        assert!(!s.monthly_folders);
        assert!(!s.save_edits);
        let s = Settings::parse("name_pattern=banana\nshot_format=bmp");
        assert_eq!(s.name_pattern, NamePattern::Classic);
        assert_eq!(s.shot_format, ShotFormat::Png);
    }

    #[test]
    fn welcome_is_pending_until_answered() {
        // Settings files from before the welcome card existed get it once too.
        assert!(!Settings::parse("start_with_windows=false").setup_asked);
        assert!(Settings::parse("setup_asked=true").setup_asked);
    }

    #[test]
    fn auto_update_is_on_by_default() {
        assert!(Settings::parse("").auto_update);
        assert!(!Settings::parse("auto_update=off").auto_update);
    }

    #[test]
    fn pointer_defaults() {
        // Same behavior as before the setting existed: recordings show the pointer, snips don't.
        let s = Settings::parse("");
        assert!(!s.shot_pointer);
        assert!(s.record_pointer);
        let s = Settings::parse("shot_pointer=on\nrecord_pointer=off");
        assert!(s.shot_pointer);
        assert!(!s.record_pointer);
    }

    #[test]
    fn recording_defaults() {
        let s = Settings::parse("");
        assert!(s.hotkey_record);
        assert!(s.record_auto_save);
        assert_eq!((s.record_mode, s.record_aspect), (SnipMode::Rect, Aspect::Free));
        assert_eq!(s.video_copy, VideoCopy::Gif);
        assert_eq!(s.gif_quality, GifQuality::Balanced);
    }

    #[test]
    fn garbage_is_ignored() {
        let s = Settings::parse("delay=7\nmode=banana\nnonsense\npen_size=999\nrecord_aspect=0:0");
        assert_eq!(s.delay, 0);
        assert_eq!(s.mode, SnipMode::Element);
        assert_eq!(s.pen_size, 48);
        assert_eq!(s.record_aspect, Aspect::Free);
    }
}
