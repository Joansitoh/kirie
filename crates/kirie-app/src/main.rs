//! Kirie (切り絵): a fast, native snipping tool for Windows.

#![windows_subsystem = "windows"]

mod autostart;
mod host;
mod hotkey;
mod settings_window;
mod toast;

use std::ptr::null;

use kirie_core::i18n::set_lang;
use kirie_core::settings::{self, Settings};
use kirie_core::win::wide;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use host::Command;

fn main() {
    unsafe {
        // The manifest already asks for Per-Monitor v2; this covers unusual launch paths.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = Command::parse(&args);

    let name = wide("Local\\Kirie.SingleInstance.v1");
    let _mutex = unsafe { CreateMutexW(null(), 1, name.as_ptr()) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS && host::forward_to_running(&cmd) {
        return;
    }

    let s = Settings::load();
    set_lang(s.language.resolve());
    settings::init(s);
    let code = host::run(cmd);
    std::process::exit(code);
}
