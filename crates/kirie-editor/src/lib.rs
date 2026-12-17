//! Kirie's editor window (placeholder API; the full editor lands in a follow-up commit).

use std::path::PathBuf;
use std::ptr::null_mut;

use kirie_core::Image;
use windows_sys::Win32::Foundation::HWND;

/// Hooks the editor uses to talk back to the application.
#[derive(Clone, Copy)]
pub struct Callbacks {
    pub new_snip: fn(HWND),
    pub open_settings: fn(HWND),
}

pub fn set_callbacks(_cb: Callbacks) {}

/// Opens a new editor window (empty when `image` is `None`).
pub fn open(_image: Option<Image>, _path: Option<PathBuf>) -> HWND {
    null_mut()
}

/// Replaces the content of an existing editor window.
pub fn show_image(_hwnd: HWND, _image: Image, _path: Option<PathBuf>) {}

/// The most recently active editor window, if any.
pub fn last_window() -> Option<HWND> {
    None
}

/// Re-applies theme and language to every open editor.
pub fn refresh_all() {}
