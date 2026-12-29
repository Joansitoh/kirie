//! Kirie's editor window: annotate, crop, zoom, save, copy, share and print snips.

mod actions;
mod doc;
mod flyout;
mod glyphs;
mod guides;
mod ocr;
mod ocr_prep;
mod pin;
mod qr;
mod redact;
mod settings_page;
mod share;
mod strings;
mod textmark;
mod textsel;
mod video;
mod window;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::ptr::null_mut;

use kirie_core::Image;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindow, PostMessageW, ShowWindow, HICON, SW_RESTORE, SW_SHOW,
};

/// Hooks the editor uses to talk back to the application.
#[derive(Clone, Copy)]
pub struct Callbacks {
    pub new_snip: fn(HWND),
    /// "New" while the camera/video switch is on video.
    pub new_recording: fn(HWND),
}

fn noop(_: HWND) {}

thread_local! {
    static CALLBACKS: Cell<Callbacks> = const { Cell::new(Callbacks { new_snip: noop, new_recording: noop }) };
    static EDITORS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    static LAST: Cell<HWND> = const { Cell::new(null_mut()) };
    static PENDING: RefCell<Vec<(HWND, Image, Option<PathBuf>)>> = const { RefCell::new(Vec::new()) };
    static ICON: Cell<HICON> = const { Cell::new(null_mut()) };
}

pub fn set_callbacks(cb: Callbacks) {
    CALLBACKS.with(|c| c.set(cb));
}

pub(crate) fn callbacks() -> Callbacks {
    CALLBACKS.with(|c| c.get())
}

pub(crate) fn app_icon() -> HICON {
    ICON.with(|i| {
        if i.get().is_null() {
            i.set(kirie_core::ui::hicon_from_image(&kirie_core::icons::app_logo(32)));
        }
        i.get()
    })
}

pub(crate) fn register(hwnd: HWND) {
    EDITORS.with(|e| e.borrow_mut().push(hwnd));
    LAST.with(|l| l.set(hwnd));
}

pub(crate) fn unregister(hwnd: HWND) {
    EDITORS.with(|e| e.borrow_mut().retain(|h| *h != hwnd));
    PENDING.with(|p| p.borrow_mut().retain(|(h, _, _)| *h != hwnd));
    LAST.with(|l| {
        if l.get() == hwnd {
            l.set(EDITORS.with(|e| e.borrow().last().copied()).unwrap_or(null_mut()));
        }
    });
}

pub(crate) fn set_last(hwnd: HWND) {
    LAST.with(|l| l.set(hwnd));
}

pub(crate) fn take_pending(hwnd: HWND) -> Option<(Image, Option<PathBuf>)> {
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        let i = p.iter().rposition(|(h, _, _)| *h == hwnd)?;
        // Only the newest image matters; drop older ones queued for the same window.
        let (_, img, path) = p.remove(i);
        p.retain(|(h, _, _)| *h != hwnd);
        Some((img, path))
    })
}

/// Opens a new editor window (empty when `image` is `None`).
pub fn open(image: Option<Image>, path: Option<PathBuf>) -> HWND {
    window::create(image, path)
}

/// Replaces the content of an existing editor window. Safe to call from anywhere: the image is
/// queued and loaded by the window's own message handler.
pub fn show_image(hwnd: HWND, image: Image, path: Option<PathBuf>) {
    if unsafe { IsWindow(hwnd) } == 0 {
        open(Some(image), path);
        return;
    }
    PENDING.with(|p| p.borrow_mut().push((hwnd, image, path)));
    unsafe {
        PostMessageW(hwnd, window::WM_APP_LOAD, 0, 0);
    }
}

/// Opens a screen recording in the editor's player: in the most recent editor window (unless
/// `new_window`) or in a new one. Call it from the top-level loop, not from a window procedure.
pub fn open_video(path: PathBuf, new_window: bool) -> HWND {
    let h = match last_window() {
        Some(h) if !new_window => h,
        _ => open(None, None),
    };
    if h.is_null() {
        return h;
    }
    window::load_video(h, path);
    unsafe {
        ShowWindow(h, if IsIconic(h) != 0 { SW_RESTORE } else { SW_SHOW });
    }
    kirie_core::win::force_foreground(h);
    h
}

/// `true` for files the editor opens in the video player.
pub fn is_video(path: &std::path::Path) -> bool {
    video::is_video(path)
}

/// The most recently active editor window, if any.
pub fn last_window() -> Option<HWND> {
    let h = LAST.with(|l| l.get());
    if !h.is_null() && unsafe { IsWindow(h) } != 0 {
        Some(h)
    } else {
        None
    }
}

/// An editor window holds changes that closing it now would lose.
pub fn has_unsaved() -> bool {
    EDITORS.with(|e| e.borrow().clone()).into_iter().any(window::has_unsaved)
}

/// Shows the settings page in the most recent editor window, or in a new empty one.
pub fn open_settings() {
    let h = match last_window() {
        Some(h) => h,
        None => open(None, None),
    };
    if h.is_null() {
        return;
    }
    unsafe {
        ShowWindow(h, if IsIconic(h) != 0 { SW_RESTORE } else { SW_SHOW });
        PostMessageW(h, window::WM_APP_SETTINGS, 0, 0);
    }
    kirie_core::win::force_foreground(h);
}

pub use ocr::TextCapture;

/// Text capture: recognizes the text of `image` in the background and posts `msg` to `notify`
/// when done; collect it with [`take_text`].
pub fn extract_text(notify: HWND, msg: u32, image: Image) {
    ocr::spawn_text(notify, msg, image);
}

/// The result of the last [`extract_text`], once.
pub fn take_text() -> Option<TextCapture> {
    ocr::take_text()
}

/// Puts text on the clipboard.
pub fn copy_text(owner: HWND, text: &str) -> bool {
    kirie_core::clipboard::copy_text(owner, text)
}

/// Opens `image` in an editor (a new one, or the last one unless `new_window`) with text
/// actions turned on.
pub fn open_for_text(image: Image, new_window: bool) {
    let h = match last_window() {
        Some(h) if !new_window => {
            show_image(h, image, None);
            unsafe { ShowWindow(h, if IsIconic(h) != 0 { SW_RESTORE } else { SW_SHOW }) };
            kirie_core::win::force_foreground(h);
            h
        }
        _ => open(Some(image), None),
    };
    if !h.is_null() {
        unsafe {
            PostMessageW(h, window::WM_APP_TEXT_MODE, 0, 0);
        }
    }
}

/// Re-applies theme and language to every open editor.
pub fn refresh_all() {
    for h in EDITORS.with(|e| e.borrow().clone()) {
        unsafe {
            PostMessageW(h, window::WM_APP_REFRESH, 0, 0);
        }
    }
}

/// Pins `image` on screen in an always-on-top window, with its top-left corner at `origin`
/// (screen pixels) or centred on the cursor.
pub fn pin(image: Image, origin: Option<(i32, i32)>) -> HWND {
    pin::show(image, origin)
}

/// Closes every pinned image.
pub fn close_all_pins() {
    pin::close_all();
}

/// "Pin to screen" in the current language, for menus outside the editor.
pub fn pin_label() -> &'static str {
    pin::label()
}

/// `true` for an http(s) address (what a QR code may hold).
pub fn is_web_url(s: &str) -> bool {
    qr::is_web_url(s)
}

/// Opens an http(s) address in the default browser; anything else is ignored.
pub fn open_url(url: &str) -> bool {
    qr::open_url(url)
}
