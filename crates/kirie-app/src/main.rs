//! Kirie (切り絵): a fast, native snipping tool for Windows.

#![windows_subsystem = "windows"]

mod autostart;
mod elevate;
mod host;
mod hotkey;
mod strings;
mod toast;

use std::ptr::null;

use kirie_core::i18n::set_lang;
use kirie_core::settings::{self, Settings};
use kirie_core::update;
use kirie_core::win::{is_elevated, wide};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

use host::Command;

/// Takes the single-instance lock. `false` when another Kirie has it; if that one runs as
/// administrator and this one does not, Windows refuses to even open it.
fn lock() -> (HANDLE, bool) {
    let name = wide("Local\\Kirie.SingleInstance.v1");
    unsafe {
        let mutex = CreateMutexW(null(), 1, name.as_ptr());
        let e = GetLastError();
        (mutex, e != ERROR_ALREADY_EXISTS && !(mutex.is_null() && e == ERROR_ACCESS_DENIED))
    }
}

fn main() {
    unsafe {
        // The manifest already asks for Per-Monitor v2; this covers unusual launch paths.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _);
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // An update starts the new version with `--restarted-from <pid>`: wait for the old process
    // to go, so the single-instance lock below is free.
    let restarted = args.len() >= 2 && args[0] == "--restarted-from";
    if restarted {
        if let Ok(pid) = args[1].parse::<u32>() {
            update::wait_for_process(pid);
        }
        args.drain(..2);
    }
    if !autostart::allowed(&args) {
        return;
    }
    let cmd = Command::parse(&args);

    let (mut mutex, mut first) = lock();
    // A normal process may not wait for one that ran as administrator, so the lock tells when it
    // has gone. Handing the command over to it would leave no Kirie running.
    for _ in 0..150 {
        if first || !restarted {
            break;
        }
        unsafe { CloseHandle(mutex) };
        std::thread::sleep(std::time::Duration::from_millis(100));
        (mutex, first) = lock();
    }
    if !first && host::forward_to_running(&cmd) {
        return;
    }

    // The first instance puts a downloaded update in place and restarts into it.
    if let Ok(exe) = std::env::current_exe() {
        if update::apply_staged(&exe).is_ok() && update::relaunch(&exe, &args) {
            return;
        }
        update::cleanup(&exe);
    }

    let s = Settings::load();
    if s.run_as_admin && !is_elevated() {
        // The one started instead needs the lock.
        unsafe { CloseHandle(mutex) };
        // At log-on both the task and the `Run` value start Kirie, and nobody should be asked.
        if !autostart::from_task(&args)
            && autostart::run_elevated_task()
            && (cmd == Command::Background || host::forward_to_running(&cmd))
        {
            return;
        }
        if std::env::current_exe().is_ok_and(|exe| elevate::restart_as_admin(&exe, &args)) {
            return;
        }
        // Not allowed this time: go on without.
        lock();
    }
    set_lang(s.language.resolve());
    settings::init(s);
    let code = host::run(cmd);
    std::process::exit(code);
}
