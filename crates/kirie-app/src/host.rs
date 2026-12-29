//! The invisible host window: tray icon, global shortcuts, inter-process commands and the
//! snip pipeline (overlay → outline → clipboard → auto-save → toast/editor) and screen
//! recordings (overlay → recording session → toast).

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};

use kirie_core::hotkey::{Hotkey, VK_SNAPSHOT};
use kirie_core::i18n::{set_lang, t};
use kirie_core::icons::{self, Icon};
use kirie_core::settings::{self, NamePattern, Settings};
use kirie_core::theme::current_palette;
use kirie_core::ui::{hicon_from_image, show_menu, MenuItem};
use kirie_core::win::{
    accept_messages, class_name, create_window, defer, dpi_of, dwm_set, is_elevated, run_message_loop, wide,
    WindowProc, WindowSpec, DWMWA_TRANSITIONS_FORCEDISABLED,
};
use kirie_core::{appname, encode, output, paths, update, Aspect, Color, Image, Rect, SnipMode};
use kirie_overlay::{Choices, Options, Outcome};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetCursorPos, GetForegroundWindow, GetSystemMetrics,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, KillTimer, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterWindowMessageW, SendMessageW, SetTimer, ShowWindow, HICON, IDC_ARROW, IDOK, MB_ICONWARNING, MB_OKCANCEL,
    SM_CXSMICON, SW_HIDE, SW_SHOW, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_COPYDATA, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use crate::hotkey::Binding;
use crate::{autostart, elevate, hotkey, strings, toast};

pub const WM_TRAY: u32 = WM_APP + 1;
pub const WM_HOOK_SNIP: u32 = WM_APP + 2;
pub const WM_HOOK_RECORD: u32 = WM_APP + 4;
pub const WM_HOOK_TEXT: u32 = WM_APP + 5;
/// The text of a text capture is ready ([`kirie_editor::take_text`]).
const WM_TEXT_DONE: u32 = WM_APP + 6;
/// The update check changed state; posted by its thread so the open pages repaint.
const WM_UPDATE: u32 = WM_APP + 7;
pub const WM_HOOK_REPEAT: u32 = WM_APP + 8;

const HOTKEY_SNIP: i32 = 1;
const HOTKEY_RECORD: i32 = 2;
const HOTKEY_TEXT: i32 = 3;
const HOTKEY_PRTSC: i32 = 4;
const HOTKEY_REPEAT: i32 = 5;
const TIMER_DELAY: usize = 10;
const TIMER_THEME: usize = 11;
const TIMER_UPDATE: usize = 12;
const TIMER_WELCOME: usize = 13;
const TIMER_TRAY: usize = 14;
const TIMER_ADMIN: usize = 15;
/// Time between attempts to add the tray icon while the taskbar is not ready (signing in).
const TRAY_RETRY_MS: u32 = 2_000;
/// The welcome card waits a moment after start-up, and again while something else is on screen.
const WELCOME_DELAY_MS: u32 = 2_000;
/// The card about administrator windows waits like that too, for the snip or its card to go.
const ADMIN_DELAY_MS: u32 = 1_000;
/// First update check after start-up, so it never competes with the launch.
const UPDATE_FIRST_MS: u32 = 30_000;
/// Time between checks while Kirie keeps running.
const UPDATE_EVERY_MS: u32 = 6 * 60 * 60 * 1000;
/// The host window, readable from the update thread (the thread-local [`HOST`] is not).
static HOST_HWND: AtomicIsize = AtomicIsize::new(0);
const COPYDATA_MAGIC: usize = 0x4B49_5249; // "KIRI"
const HOST_CLASS: &str = "Kirie.Host";

/// What the process was asked to do (command line or forwarded from a second instance).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Open,
    Background,
    Snip(Option<SnipMode>),
    /// Capture the last area again.
    Repeat,
    Record,
    /// Snip an area and copy its text.
    Text,
    File(PathBuf),
    Settings,
}

impl Command {
    pub fn parse(args: &[String]) -> Command {
        let Some(a) = args.first() else { return Command::Open };
        let lower = a.to_ascii_lowercase();
        let flag = lower.trim_start_matches(['-', '/']);
        match flag {
            "background" | "tray" | "silent" => Command::Background,
            "settings" => Command::Settings,
            "open" => Command::Open,
            "snip" => Command::Snip(None),
            "snip=last" => Command::Repeat,
            "record" => Command::Record,
            "text" => Command::Text,
            "snip=rect" => Command::Snip(Some(SnipMode::Rect)),
            "snip=window" => Command::Snip(Some(SnipMode::Window)),
            "snip=element" => Command::Snip(Some(SnipMode::Element)),
            "snip=full" => Command::Snip(Some(SnipMode::Full)),
            "snip=freeform" => Command::Snip(Some(SnipMode::Freeform)),
            _ => Command::File(PathBuf::from(a)),
        }
    }

    fn encode(&self) -> String {
        match self {
            Command::Open => "open".into(),
            Command::Background => "background".into(),
            Command::Settings => "settings".into(),
            Command::Record => "record".into(),
            Command::Text => "text".into(),
            Command::Repeat => "snip=last".into(),
            Command::Snip(None) => "snip".into(),
            Command::Snip(Some(m)) => format!(
                "snip={}",
                match m {
                    SnipMode::Rect => "rect",
                    SnipMode::Window => "window",
                    SnipMode::Element => "element",
                    SnipMode::Full => "full",
                    SnipMode::Freeform => "freeform",
                }
            ),
            Command::File(p) => p.display().to_string(),
        }
    }
}

/// Where a snip request came from; decides where the result goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Shortcut,
    Editor(isize),
}

thread_local! {
    static HOST: Cell<HWND> = const { Cell::new(null_mut()) };
    static SNIPPING: Cell<bool> = const { Cell::new(false) };
    static PENDING: Cell<Option<(Source, Option<SnipMode>)>> = const { Cell::new(None) };
    /// Editor hidden while a recording made from it runs.
    static RECORD_EDITOR: Cell<Option<isize>> = const { Cell::new(None) };
    /// Image of the text capture being recognized.
    static TEXT_IMAGE: std::cell::RefCell<Option<Image>> = const { std::cell::RefCell::new(None) };
    /// Screen rectangle of the last snip, so pinning it from the toast puts it back in place.
    static LAST_SNIP_RECT: Cell<Option<Rect>> = const { Cell::new(None) };
    /// "Not now" to running as administrator: not offered again until Kirie restarts.
    static ADMIN_DECLINED: Cell<bool> = const { Cell::new(false) };
}

pub fn host() -> HWND {
    HOST.with(|h| h.get())
}

/// Sends the command to an already running instance. Returns `true` on success.
pub fn forward_to_running(cmd: &Command) -> bool {
    let class = wide(&class_name::<Host>(HOST_CLASS));
    unsafe {
        let mut target = FindWindowW(class.as_ptr(), null());
        for _ in 0..20 {
            if !target.is_null() {
                break;
            }
            windows_sys::Win32::System::Threading::Sleep(100);
            target = FindWindowW(class.as_ptr(), null());
        }
        if target.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(target, &mut pid);
        AllowSetForegroundWindow(pid);
        let payload: Vec<u16> = cmd.encode().encode_utf16().collect();
        let cds = COPYDATASTRUCT {
            dwData: COPYDATA_MAGIC,
            cbData: (payload.len() * 2) as u32,
            lpData: payload.as_ptr() as *mut c_void,
        };
        SendMessageW(target, WM_COPYDATA, 0, &cds as *const COPYDATASTRUCT as LPARAM);
    }
    true
}

pub struct Host {
    icon: HICON,
    taskbar_created: u32,
}

fn app_icon(size: i32) -> HICON {
    hicon_from_image(&icons::app_logo(size.max(16) as u32))
}

fn tray(hwnd: HWND, icon: HICON, add: bool) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        if add {
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = icon;
            for (i, c) in "Kirie".encode_utf16().enumerate() {
                nid.szTip[i] = c;
            }
            // A slow taskbar may take the icon and still report a failure, so look for it first.
            if Shell_NotifyIconW(NIM_MODIFY, &nid) == 0 && Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
                SetTimer(hwnd, TIMER_TRAY, TRAY_RETRY_MS, None);
            }
        } else {
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}

const MENU_NEW: u32 = 1;
const MENU_OPEN: u32 = 2;
const MENU_SETTINGS: u32 = 3;
const MENU_QUIT: u32 = 4;
const MENU_RECORD: u32 = 5;
const MENU_TEXT: u32 = 6;
const MENU_UPDATE: u32 = 7;
const MENU_REPEAT: u32 = 8;
const RECORD_RED: Color = Color::hex(0xE81123);

fn tray_menu(hwnd: HWND) {
    let s = t();
    let cur = settings::current();
    let keys = |on: bool, k: Hotkey| if on && k.is_valid() { k.display() } else { String::new() };
    let mut items = Vec::new();
    if let update::State::Ready(version) = update::state() {
        items.push(MenuItem::new(MENU_UPDATE, &strings::s().tray_update.replace("{0}", &version)).icon(Icon::Check));
        items.push(MenuItem::separator());
    }
    items.extend([
        MenuItem::new(MENU_NEW, s.tray_new.split('\t').next().unwrap_or(s.tray_new))
            .icon(Icon::Scissors)
            .shortcut(&keys(cur.hotkey_win_shift_s, cur.snip_keys)),
        MenuItem::new(MENU_REPEAT, strings::s().tray_repeat)
            .icon(Icon::SnipRect)
            .shortcut(&keys(cur.hotkey_repeat, cur.repeat_keys))
            .enabled(last_area(&cur).is_some()),
        MenuItem::new(MENU_RECORD, kirie_record::strings::s().tray_record)
            .swatch(RECORD_RED)
            .shortcut(&keys(cur.hotkey_record, cur.record_keys)),
        MenuItem::new(MENU_TEXT, strings::s().tray_text)
            .icon(Icon::Copy)
            .shortcut(&keys(cur.hotkey_text, cur.text_keys)),
        MenuItem::new(MENU_OPEN, s.tray_open).icon(Icon::Picture),
        MenuItem::new(MENU_SETTINGS, s.tray_settings).icon(Icon::Settings),
        MenuItem::separator(),
        MenuItem::new(MENU_QUIT, s.tray_quit).icon(Icon::Close),
    ]);
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    let anchor = Rect::new(pt.x, pt.y, 1, 1);
    match show_menu(hwnd, anchor, items, current_palette(), dpi_of(hwnd)) {
        Some(MENU_NEW) => request_snip(Source::Shortcut, None, 0),
        Some(MENU_REPEAT) => request_repeat(),
        Some(MENU_RECORD) => request_record(Source::Shortcut),
        Some(MENU_TEXT) => request_text(),
        Some(MENU_OPEN) => open_main(),
        Some(MENU_SETTINGS) => kirie_editor::open_settings(),
        Some(MENU_UPDATE) => defer(restart_for_update),
        Some(MENU_QUIT) => quit(),
        _ => {}
    }
}

/// Runs from the update thread whenever the update state changes.
fn update_changed() {
    let h = HOST_HWND.load(Ordering::Relaxed) as HWND;
    if !h.is_null() {
        unsafe {
            PostMessageW(h, WM_UPDATE, 0, 0);
        }
    }
}

/// Installs the downloaded update and starts the new version in place of this process.
fn restart_for_update() {
    let Ok(exe) = std::env::current_exe() else { return };
    if update::apply_staged(&exe).is_ok() && update::relaunch(&exe, &["--background".to_string()]) {
        quit();
    }
}

/// Closes the host window (posted, so it never destroys a window from inside its own handler).
pub fn quit() {
    let h = host();
    if !h.is_null() {
        unsafe {
            PostMessageW(h, WM_CLOSE, 0, 0);
        }
    }
}

impl WindowProc for Host {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_TRAY => {
                match (lp & 0xFFFF) as u32 {
                    WM_LBUTTONUP => defer(open_main),
                    WM_RBUTTONUP | WM_CONTEXTMENU => defer(move || tray_menu(hwnd)),
                    _ => {}
                }
                Some(0)
            }
            WM_HOTKEY => {
                match wp as i32 {
                    HOTKEY_SNIP | HOTKEY_PRTSC => defer(|| request_snip(Source::Shortcut, None, 0)),
                    HOTKEY_RECORD => defer(|| request_record(Source::Shortcut)),
                    HOTKEY_TEXT => defer(request_text),
                    HOTKEY_REPEAT => defer(request_repeat),
                    _ => {}
                }
                Some(0)
            }
            WM_HOOK_TEXT => {
                defer(request_text);
                Some(0)
            }
            WM_HOOK_REPEAT => {
                defer(request_repeat);
                Some(0)
            }
            WM_UPDATE => {
                kirie_editor::refresh_all();
                Some(0)
            }
            WM_TEXT_DONE => {
                if let Some(result) = kirie_editor::take_text() {
                    defer(move || text_done(result));
                }
                Some(0)
            }
            WM_HOOK_SNIP => {
                defer(|| request_snip(Source::Shortcut, None, 0));
                Some(0)
            }
            WM_HOOK_RECORD => {
                defer(|| request_record(Source::Shortcut));
                Some(0)
            }
            WM_TIMER => {
                unsafe { KillTimer(hwnd, wp) };
                if wp == TIMER_DELAY {
                    if let Some((src, mode)) = PENDING.with(|p| p.take()) {
                        defer(move || run_snip(src, mode, Kind::Snip));
                    }
                } else if wp == TIMER_THEME {
                    kirie_editor::refresh_all();
                } else if wp == TIMER_UPDATE && settings::current().auto_update {
                    update::check();
                    unsafe { SetTimer(hwnd, TIMER_UPDATE, UPDATE_EVERY_MS, None) };
                } else if wp == TIMER_WELCOME {
                    offer_welcome(hwnd);
                } else if wp == TIMER_ADMIN {
                    offer_admin();
                } else if wp == TIMER_TRAY {
                    tray(hwnd, self.icon, true);
                }
                Some(0)
            }
            WM_SETTINGCHANGE => {
                // Theme/accent changes arrive as "ImmersiveColorSet"; debounce the refresh.
                unsafe { SetTimer(hwnd, TIMER_THEME, 300, None) };
                Some(0)
            }
            WM_COPYDATA => {
                let cds = lp as *const COPYDATASTRUCT;
                if !cds.is_null() {
                    let cds = unsafe { &*cds };
                    if cds.dwData == COPYDATA_MAGIC && !cds.lpData.is_null() {
                        let n = cds.cbData as usize / 2;
                        let s = unsafe { std::slice::from_raw_parts(cds.lpData as *const u16, n) };
                        let text = String::from_utf16_lossy(s);
                        let cmd = Command::parse(&[text]);
                        // Run after SendMessage returns so the sender is not blocked.
                        PENDING_CMD.with(|c| *c.borrow_mut() = Some(cmd));
                        unsafe { PostMessageW(hwnd, WM_RUN_CMD, 0, 0) };
                    }
                }
                Some(1)
            }
            WM_RUN_CMD => {
                if let Some(cmd) = PENDING_CMD.with(|c| c.take()) {
                    defer(move || execute(cmd));
                }
                Some(0)
            }
            WM_DESTROY => {
                tray(hwnd, self.icon, false);
                hotkey::shutdown(hwnd);
                unsafe { PostQuitMessage(0) };
                Some(0)
            }
            m if m == self.taskbar_created && m != 0 => {
                tray(hwnd, self.icon, true);
                Some(0)
            }
            _ => None,
        }
    }
}

const WM_RUN_CMD: u32 = WM_APP + 3;

thread_local! {
    static PENDING_CMD: std::cell::RefCell<Option<Command>> = const { std::cell::RefCell::new(None) };
}

/// The global shortcuts the settings ask for.
fn bindings(s: &Settings) -> Vec<Binding> {
    let mut out: Vec<Binding> = Vec::new();
    let mut add = |on: bool, key: Hotkey, id: i32, msg: u32| {
        // A combination already taken by an earlier action is skipped rather than fired twice.
        if on && key.is_valid() && !out.iter().any(|b| b.key == key) {
            out.push(Binding { key, id, msg });
        }
    };
    add(s.hotkey_win_shift_s, s.snip_keys, HOTKEY_SNIP, WM_HOOK_SNIP);
    add(s.hotkey_record, s.record_keys, HOTKEY_RECORD, WM_HOOK_RECORD);
    add(s.hotkey_text, s.text_keys, HOTKEY_TEXT, WM_HOOK_TEXT);
    add(s.hotkey_repeat, s.repeat_keys, HOTKEY_REPEAT, WM_HOOK_REPEAT);
    add(s.hotkey_print_screen, Hotkey::new(0, VK_SNAPSHOT), HOTKEY_PRTSC, WM_HOOK_SNIP);
    out
}

fn apply_hotkeys(s: &Settings) {
    hotkey::configure(host(), &bindings(s));
}

/// The settings page records a new shortcut through the keyboard hook; the global shortcuts
/// pause meanwhile so the chord does not also fire.
fn capture_keys(target: Option<HWND>) {
    match target {
        Some(h) => {
            hotkey::configure(host(), &[]);
            hotkey::set_capture(Some(h));
        }
        None => {
            hotkey::set_capture(None);
            apply_hotkeys(&settings::current());
        }
    }
}

/// Applies side effects of settings changes.
fn on_settings_changed(old: &Settings, new: &Settings) {
    if bindings(old) != bindings(new) {
        apply_hotkeys(new);
    }
    if old.start_with_windows != new.start_with_windows {
        autostart::set(new.start_with_windows, new.run_as_admin);
    }
    if old.run_as_admin != new.run_as_admin {
        defer(apply_admin);
    }
    if old.auto_update != new.auto_update {
        let h = host();
        if new.auto_update {
            update::check();
            unsafe { SetTimer(h, TIMER_UPDATE, UPDATE_EVERY_MS, None) };
        } else {
            unsafe { KillTimer(h, TIMER_UPDATE) };
        }
    }
    if old.language != new.language {
        set_lang(new.language.resolve());
    }
    if old.language != new.language || old.theme != new.theme {
        kirie_editor::refresh_all();
    }
}

/// Shows the welcome card that offers to make Kirie the snipping tool. A snip, a recording or
/// another card on screen postpones it.
fn offer_welcome(hwnd: HWND) {
    if settings::current().setup_asked {
        return;
    }
    if SNIPPING.with(|s| s.get()) || kirie_record::is_active() || toast::is_showing() {
        unsafe { SetTimer(hwnd, TIMER_WELCOME, WELCOME_DELAY_MS, None) };
        return;
    }
    toast::show_welcome(welcome_answered);
}

/// "Use Kirie" starts it with Windows and gives it the snip shortcut and the Print Screen key
/// (the settings hook applies both). Either answer is final: the card does not come back.
fn welcome_answered(yes: bool) {
    settings::update(|s| {
        s.setup_asked = true;
        if yes {
            s.start_with_windows = true;
            s.hotkey_win_shift_s = true;
            s.hotkey_print_screen = true;
        }
    });
}

/// Restarts Kirie with the permissions the setting asks for, unless it has them.
fn apply_admin() {
    let want = settings::current().run_as_admin;
    let Ok(exe) = std::env::current_exe() else { return };
    let args = ["--background".to_string()];
    if want == is_elevated() {
        autostart::set_admin(want);
        return;
    }
    let agreed = !kirie_editor::has_unsaved() || confirm(strings::s().restart_unsaved);
    let done = agreed
        && if want {
            elevate::restart_as_admin(&exe, &args)
        } else {
            // First the task, which only an elevated process can change.
            autostart::set_admin(false);
            elevate::restart_as_user(&exe, &args)
        };
    if done {
        quit();
    } else {
        settings::update(|s| s.run_as_admin = !want);
        kirie_editor::refresh_all();
    }
}

fn confirm(text: &str) -> bool {
    let (text, title) = (wide(text), wide("Kirie"));
    let owner = kirie_editor::last_window().unwrap_or(null_mut());
    unsafe { MessageBoxW(owner, text.as_ptr(), title.as_ptr(), MB_OKCANCEL | MB_ICONWARNING) == IDOK }
}

/// A snip was asked for over an administrator's window and Kirie is not elevated.
fn admin_missed() {
    let s = settings::current();
    if s.show_toast && !s.run_as_admin && !ADMIN_DECLINED.with(|d| d.get()) {
        unsafe { SetTimer(host(), TIMER_ADMIN, ADMIN_DELAY_MS, None) };
    }
}

/// Windows answered the shortcut. That is only a miss if Kirie was meant to.
fn system_snipped() {
    let s = settings::current();
    if s.hotkey_win_shift_s || s.hotkey_print_screen {
        admin_missed();
    }
}

fn offer_admin() {
    if SNIPPING.with(|s| s.get()) || kirie_record::is_active() || toast::is_showing() {
        unsafe { SetTimer(host(), TIMER_ADMIN, ADMIN_DELAY_MS, None) };
        return;
    }
    toast::show_admin(|yes| {
        if yes {
            settings::update(|s| s.run_as_admin = true);
            kirie_editor::refresh_all();
        } else {
            ADMIN_DECLINED.with(|d| d.set(true));
        }
    });
}

/// Creates the host window and runs the application until it quits.
pub fn run(cmd: Command) -> i32 {
    let small = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let icon = app_icon(small * 2);
    let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
    let hwnd = create_window(
        &WindowSpec {
            class: HOST_CLASS,
            title: "Kirie",
            style: WS_OVERLAPPED,
            ex_style: WS_EX_TOOLWINDOW,
            rect: Rect::new(0, 0, 0, 0),
            parent: null_mut(),
            cursor: IDC_ARROW,
            icon,
            class_style: 0,
        },
        Host { icon, taskbar_created },
    );
    if hwnd.is_null() {
        return 1;
    }
    HOST.with(|h| h.set(hwnd));
    tray(hwnd, icon, true);
    let s = settings::current();
    apply_hotkeys(&s);
    kirie_core::hotkey::set_capture_handler(capture_keys);
    autostart::refresh(s.start_with_windows, s.run_as_admin);
    if is_elevated() {
        // Second launches, and the taskbar, run without administrator rights.
        accept_messages(hwnd, &[WM_COPYDATA, WM_TRAY, taskbar_created]);
    } else {
        elevate::watch(system_snipped);
    }
    settings::set_on_change(on_settings_changed);
    HOST_HWND.store(hwnd as isize, Ordering::Relaxed);
    update::set_hooks(update_changed, restart_for_update);
    if s.auto_update {
        unsafe { SetTimer(hwnd, TIMER_UPDATE, UPDATE_FIRST_MS, None) };
    }
    if !s.setup_asked {
        if s.start_with_windows {
            // Already set up by hand: there is nothing to offer.
            settings::update(|s| s.setup_asked = true);
        } else {
            unsafe { SetTimer(hwnd, TIMER_WELCOME, WELCOME_DELAY_MS, None) };
        }
    }
    kirie_editor::set_callbacks(kirie_editor::Callbacks {
        new_snip: |from| {
            let src = Source::Editor(from as isize);
            defer(move || request_snip(src, None, settings::current().delay))
        },
        new_recording: |from| {
            let src = Source::Editor(from as isize);
            defer(move || request_record(src))
        },
    });
    execute(cmd);
    let code = run_message_loop();
    // A snip taken right before quitting may still be on its way to the clipboard or the disk.
    output::wait_all();
    code
}

pub fn execute(cmd: Command) {
    match cmd {
        Command::Open => open_main(),
        Command::Background => {}
        Command::Settings => kirie_editor::open_settings(),
        Command::Snip(mode) => request_snip(Source::Shortcut, mode, 0),
        Command::Record => request_record(Source::Shortcut),
        Command::Text => request_text(),
        Command::Repeat => request_repeat(),
        Command::File(path) if kirie_editor::is_video(&path) => {
            kirie_editor::open_video(path, true);
        }
        Command::File(path) => match encode::load(&path) {
            Ok(img) => {
                kirie_editor::open(Some(img), Some(path));
            }
            Err(_) => kirie_core::win::error_box(null_mut(), "Kirie", t().open_failed),
        },
    }
}

/// Shows the most recent editor window, or opens an empty one.
pub fn open_main() {
    match kirie_editor::last_window() {
        Some(h) => unsafe {
            ShowWindow(h, SW_SHOW);
            kirie_core::win::force_foreground(h);
        },
        None => {
            kirie_editor::open(None, None);
        }
    }
}

/// Starts a snip now or after `delay` seconds.
pub fn request_snip(source: Source, mode: Option<SnipMode>, delay: u32) {
    if SNIPPING.with(|s| s.get()) {
        return;
    }
    if kirie_record::is_active() {
        // The overlay would end up in the video.
        kirie_record::focus();
        return;
    }
    if delay > 0 {
        if let Source::Editor(h) = source {
            hide_for_capture(h as HWND);
        }
        PENDING.with(|p| p.set(Some((source, mode))));
        unsafe { SetTimer(host(), TIMER_DELAY, delay * 1000, None) };
        return;
    }
    run_snip(source, mode, Kind::Snip);
}

/// The rectangle "repeat last area" captures: the last one, cut to the monitors connected now.
fn last_area(s: &Settings) -> Option<Rect> {
    clamp_area(s.last_area?, kirie_capture::virtual_screen())
}

/// The part of `area` inside `screen`, unless nothing useful is left.
fn clamp_area(area: Rect, screen: Rect) -> Option<Rect> {
    let r = area.intersect(&screen);
    (r.w >= 2 && r.h >= 2).then_some(r)
}

/// Captures the area of the last area or window snip again, without the overlay. The first
/// time, when there is none, it is a normal area snip.
pub fn request_repeat() {
    if SNIPPING.with(|s| s.get()) {
        return;
    }
    if kirie_record::is_active() {
        kirie_record::focus();
        return;
    }
    let s = settings::current();
    let Some(rect) = last_area(&s) else {
        run_snip(Source::Shortcut, Some(SnipMode::Rect), Kind::Snip);
        return;
    };
    toast::hide();
    // Wait for the screen without the card (or the tray menu this came from).
    unsafe { DwmFlush() };
    paths::set_capture_app(if s.name_pattern == NamePattern::WithApp { appname::foreground_app() } else { None });
    let Some(mut image) = kirie_capture::capture(rect) else { return };
    if s.shot_pointer {
        if let Some(p) = kirie_capture::pointer_over(&image, (rect.x, rect.y)) {
            p.paste(&mut image, (rect.x, rect.y));
        }
    }
    LAST_SNIP_RECT.with(|r| r.set(Some(rect)));
    deliver(image, None);
}

/// Text capture: an area snip whose text (not the image) ends up on the clipboard.
pub fn request_text() {
    if SNIPPING.with(|s| s.get()) {
        return;
    }
    if kirie_record::is_active() {
        kirie_record::focus();
        return;
    }
    run_snip(Source::Shortcut, Some(SnipMode::Rect), Kind::Text);
}

/// The text of a text capture is ready: copy it and say so.
fn text_done(result: kirie_editor::TextCapture) {
    let Some(image) = TEXT_IMAGE.with(|t| t.borrow_mut().take()) else { return };
    let st = strings::s();
    match result {
        kirie_editor::TextCapture::Text(text) if !text.trim().is_empty() => {
            if kirie_editor::copy_text(host(), &text) && settings::current().show_toast {
                toast::show_text(image, Some(text), open_text_in_editor);
            }
        }
        kirie_editor::TextCapture::Text(_) => toast::show_text(image, None, open_text_in_editor),
        kirie_editor::TextCapture::Qr(codes) => {
            let content = codes.join("\n");
            if kirie_editor::copy_text(host(), &content) && settings::current().show_toast {
                toast::show_qr(image, content, open_text_in_editor);
            }
        }
        kirie_editor::TextCapture::NoLanguage => kirie_core::win::error_box(null_mut(), "Kirie", st.text_no_language),
        kirie_editor::TextCapture::Failed => kirie_core::win::error_box(null_mut(), "Kirie", st.text_failed),
    }
}

fn open_text_in_editor(image: Image) {
    kirie_editor::open_for_text(image, settings::current().multiple_windows);
}

/// Opens the overlay with the switch on screen recording.
pub fn request_record(source: Source) {
    if SNIPPING.with(|s| s.get()) {
        return;
    }
    if kirie_record::is_active() {
        kirie_record::focus();
        return;
    }
    run_snip(source, None, Kind::Record);
}

fn hide_for_capture(h: HWND) {
    unsafe {
        if IsWindow(h) != 0 && IsWindowVisible(h) != 0 {
            dwm_set(h, DWMWA_TRANSITIONS_FORCEDISABLED, 1);
            ShowWindow(h, SW_HIDE);
            DwmFlush();
        }
    }
}

fn restore_after_capture(h: HWND) {
    unsafe {
        if IsWindow(h) != 0 {
            ShowWindow(h, SW_SHOW);
            dwm_set(h, DWMWA_TRANSITIONS_FORCEDISABLED, 0);
            kirie_core::win::force_foreground(h);
        }
    }
}

/// What the overlay was opened for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Snip,
    Record,
    Text,
}

fn run_snip(source: Source, mode: Option<SnipMode>, kind: Kind) {
    let record = kind == Kind::Record;
    let text = kind == Kind::Text;
    SNIPPING.with(|s| s.set(true));
    // Shortcuts registered with Windows do get here from an administrator's window.
    if !is_elevated() && elevate::is_admin_window(unsafe { GetForegroundWindow() }) {
        admin_missed();
    }
    let card = toast::is_showing();
    toast::hide();
    if card {
        // The card must be off the screen before it is captured.
        unsafe { DwmFlush() };
    }
    let editor = match source {
        Source::Editor(h) => Some(h as HWND),
        Source::Shortcut => None,
    };
    if let Some(h) = editor {
        hide_for_capture(h);
    }
    let s = settings::current();
    // Named after the application in front before the overlay takes over.
    let app = if s.name_pattern == NamePattern::WithApp && !text { appname::foreground_app() } else { None };
    paths::set_capture_app(app);
    // A text capture is always an immediate area snip and leaves the snip preferences alone.
    let opts = Options {
        choices: Choices {
            mode: mode.unwrap_or(s.mode),
            aspect: if text { Aspect::Free } else { s.aspect },
            record_mode: s.record_mode,
            record_aspect: s.record_aspect,
        },
        delay: if text { 0 } else { s.delay },
        palette: current_palette(),
        show_delay: !text,
        record,
        // Not for text capture: a pointer over the words would only get in the OCR's way.
        pointer: s.shot_pointer && !text,
        magnifier: s.magnifier,
    };
    let (outcome, choices) = kirie_overlay::select(&opts);
    SNIPPING.with(|s| s.set(false));
    if !text {
        // Full screen snips are taken at once: remembered, there would be no overlay next time.
        let full = matches!(outcome, Outcome::Captured { mode: SnipMode::Full, .. });
        settings::update(|s| {
            if !full {
                s.mode = choices.mode;
            }
            s.aspect = choices.aspect;
            s.record_mode = choices.record_mode;
            s.record_aspect = choices.record_aspect;
        });
    }
    match outcome {
        Outcome::Cancelled => {
            if let Some(h) = editor {
                restore_after_capture(h);
            }
        }
        Outcome::Delay { secs } => {
            settings::update(|s| s.delay = secs);
            PENDING.with(|p| p.set(Some((source, Some(choices.mode)))));
            unsafe { SetTimer(host(), TIMER_DELAY, secs * 1000, None) };
        }
        Outcome::Captured { image, .. } if text => {
            if let Some(h) = editor {
                restore_after_capture(h);
            }
            TEXT_IMAGE.with(|t| *t.borrow_mut() = Some(image.clone()));
            kirie_editor::extract_text(host(), WM_TEXT_DONE, image);
        }
        Outcome::Captured { image, mode, rect } => {
            if matches!(mode, SnipMode::Rect | SnipMode::Window | SnipMode::Element) {
                settings::update(|s| s.last_area = Some(rect));
            }
            LAST_SNIP_RECT.with(|r| r.set(Some(rect)));
            deliver(image, editor);
        }
        Outcome::Record { rect, shape, aspect, window } => {
            if let Some(w) = window {
                // What is recorded is the screen, so nothing else may cover the window.
                kirie_core::win::force_foreground(w as HWND);
            }
            // The editor stays hidden while recording and comes back afterwards.
            RECORD_EDITOR.with(|r| r.set(editor.map(|h| h as isize)));
            let area = kirie_record::Area { rect, shape, aspect };
            if !kirie_record::start(area, current_palette(), recording_done) {
                if let Some(h) = RECORD_EDITOR.with(|r| r.take()) {
                    restore_after_capture(h as HWND);
                }
            }
        }
    }
}

/// End of a recording session (runs from the top-level loop).
fn recording_done(outcome: kirie_record::Outcome) {
    if let Some(h) = RECORD_EDITOR.with(|r| r.take()) {
        restore_after_capture(h as HWND);
    }
    match outcome {
        kirie_record::Outcome::Saved(mut rec) => {
            if !rec.saved {
                match kirie_record::save_as(null_mut(), &rec.path) {
                    Some(p) => rec.path = p,
                    None => return,
                }
            }
            // Like the Snipping Tool, the recording opens in the editor, ready to play, copy
            // (as a GIF by default) or share.
            kirie_editor::open_video(rec.path, settings::current().multiple_windows);
        }
        kirie_record::Outcome::Failed(err) => {
            let msg = format!("{}\n\n{err}", kirie_record::strings::s().failed);
            kirie_core::win::error_box(null_mut(), "Kirie", &msg);
        }
        kirie_record::Outcome::Cancelled | kirie_record::Outcome::Discarded => {}
    }
}

/// Post-processing shared by every snip. Compressing, copying and saving happen in the
/// background, so the card or the editor comes up at once.
fn deliver(image: Image, editor: Option<HWND>) {
    let s = settings::current();
    let image = if s.outline { image.with_border(s.outline_width, s.outline_color) } else { image };
    let saved = s.auto_save.then(auto_save_path);
    if s.auto_copy || saved.is_some() {
        output::deliver(host(), image.clone(), s.auto_copy, saved.clone());
    }
    match editor {
        Some(h) if !s.multiple_windows => {
            restore_after_capture(h);
            kirie_editor::show_image(h, image, saved);
        }
        Some(h) => {
            restore_after_capture(h);
            kirie_editor::open(Some(image), saved);
        }
        None => {
            if s.show_toast {
                toast::show(image, saved, s.auto_copy, open_from_toast);
            }
        }
    }
}

fn open_from_toast(image: Image, path: Option<PathBuf>) {
    let s = settings::current();
    match kirie_editor::last_window() {
        Some(h) if !s.multiple_windows => {
            kirie_editor::show_image(h, image, path);
            unsafe { ShowWindow(h, SW_SHOW) };
            kirie_core::win::force_foreground(h);
        }
        _ => {
            kirie_editor::open(Some(image), path);
        }
    }
}

/// File for the snip being saved: the screenshots folder with the configured name, format and
/// subfolder.
fn auto_save_path() -> PathBuf {
    let ext = settings::current().shot_format.extension();
    let stem = paths::auto_name(t().file_prefix);
    let path = paths::unique_path(&paths::auto_save_dir(paths::Media::Screenshot), &stem, ext);
    paths::mark_auto_saved(&path);
    path
}

/// Pins a snip on screen: where it was captured when it is the last snip, else at the cursor.
pub fn pin_snip(image: Image) {
    let origin = LAST_SNIP_RECT
        .with(|r| r.get())
        .filter(|r| r.w == image.width as i32 && r.h == image.height as i32)
        .map(|r| (r.x, r.y));
    kirie_editor::pin(image, origin);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_survive_forwarding() {
        for cmd in [
            Command::Open,
            Command::Background,
            Command::Settings,
            Command::Record,
            Command::Text,
            Command::Repeat,
            Command::Snip(None),
            Command::Snip(Some(SnipMode::Freeform)),
            Command::Snip(Some(SnipMode::Element)),
            Command::File(PathBuf::from(r"C:\shots\one.png")),
        ] {
            assert_eq!(Command::parse(&[cmd.encode()]), cmd);
        }
        assert_eq!(Command::parse(&["--snip=last".to_string()]), Command::Repeat);
    }

    #[test]
    fn last_area_follows_the_monitors() {
        let screen = Rect::new(-1920, 0, 3840, 1080);
        let r = Rect::new(-100, 50, 300, 200);
        assert_eq!(clamp_area(r, screen), Some(r));
        // The monitor on the left was unplugged.
        assert_eq!(clamp_area(r, Rect::new(0, 0, 1920, 1080)), Some(Rect::new(0, 50, 200, 200)));
        assert_eq!(clamp_area(Rect::new(-1000, 0, 300, 200), Rect::new(0, 0, 1920, 1080)), None);
    }

    #[test]
    fn repeat_shortcut_is_bound_only_when_on() {
        let mut s = Settings::default();
        assert!(!bindings(&s).iter().any(|b| b.id == HOTKEY_REPEAT));
        s.hotkey_repeat = true;
        assert!(bindings(&s).iter().any(|b| b.id == HOTKEY_REPEAT && b.key == settings::DEFAULT_REPEAT_KEYS));
        // A combination already in use is not fired twice.
        s.hotkey_win_shift_s = true;
        s.repeat_keys = s.snip_keys;
        assert!(!bindings(&s).iter().any(|b| b.id == HOTKEY_REPEAT));
    }
}
