//! "Start with Windows", for the current user and without administrator rights. Two parts:
//!
//! - The value under the per-user `Run` key is the switch: Task Manager and Settings > Apps >
//!   Startup list it and can turn it off.
//! - A scheduled task "at log on" does the actual start. Explorer launches `Run` programs late,
//!   once the desktop settles, and on some machines it skips them altogether at some log-ons;
//!   until Kirie runs, the snip shortcut opens the system tool. If `Run` works too, that second
//!   start finds Kirie running and exits.
//!
//! The task follows the switch: started with the value gone or turned off, it removes itself.
//!
//! With "Run as administrator" the task starts Kirie elevated, without Windows asking at every
//! log-on. Only an elevated Kirie can register it that way, or change it back.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::Mutex;

use kirie_core::win::wide;
use windows::core::{Result, BSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
};
use windows::Win32::System::Variant::VARIANT;
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Task Manager's switch for each `Run` value: an odd first byte means turned off.
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const VALUE: &str = "Kirie";
/// Tells a start by the task from the others.
const LOGON_FLAG: &str = "--logon";
const TASK_ARGS: &str = "--background --logon";
/// Run level of the task that starts Kirie as administrator.
const HIGHEST: &str = "HighestAvailable";

/// The user turned "Start with Windows" on or off in Kirie.
pub fn set(enabled: bool, admin: bool) {
    if enabled {
        write_run_value();
        // Turned off in Task Manager earlier: this turns it on again.
        delete_value(APPROVED_KEY);
    } else {
        delete_value(RUN_KEY);
    }
    sync_task(admin);
}

/// At start-up: keeps the `Run` value (when the setting is on) and the task pointing at the
/// current executable, without overriding what was turned off in Task Manager.
pub fn refresh(setting: bool, admin: bool) {
    if setting {
        write_run_value();
    }
    if switched_on() {
        sync_task(admin);
    }
}

/// Makes the task start Kirie as administrator, or no longer, before returning.
pub fn set_admin(admin: bool) {
    if let Some(done) = sync_task(admin) {
        let _ = done.join();
    }
}

/// Starts Kirie as administrator through the task, which needs no confirmation. `false` when
/// there is no such task.
pub fn run_elevated_task() -> bool {
    let run = || unsafe {
        let task = task_folder()?.GetTask(&task_name())?;
        let exe = std::env::current_exe().unwrap_or_default();
        if !is_current(&task.Xml()?.to_string(), &exe, true) {
            return Err(windows::core::Error::empty());
        }
        task.Run(&VARIANT::default()).map(|_| ())
    };
    with_com(run).is_ok()
}

/// Started by the log-on task.
pub fn from_task(args: &[String]) -> bool {
    args.iter().any(|a| a == LOGON_FLAG)
}

/// `false` for a start by the task after the switch went off; the task is then removed and this
/// process should exit.
pub fn allowed(args: &[String]) -> bool {
    if !from_task(args) || switched_on() {
        return true;
    }
    let _ = with_com(delete_task);
    false
}

// --- Registry --------------------------------------------------------------------------------

fn run_command(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}

fn write_run_value() {
    let Ok(exe) = std::env::current_exe() else { return };
    let (key, name, cmd) = (wide(RUN_KEY), wide(VALUE), wide(&run_command(&exe)));
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            cmd.as_ptr() as *const c_void,
            (cmd.len() * 2) as u32,
        );
    }
}

fn delete_value(key: &str) {
    let (key, name) = (wide(key), wide(VALUE));
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
}

/// The `Run` value exists and Task Manager did not turn it off.
fn switched_on() -> bool {
    let name = wide(VALUE);
    let present = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            null_mut(),
        )
    } == 0;
    let mut flag = [0u8; 16];
    let mut len = flag.len() as u32;
    let flagged = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(APPROVED_KEY).as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            flag.as_mut_ptr() as *mut c_void,
            &mut len,
        )
    } == 0;
    present && !(flagged && flag[0] & 1 == 1)
}

// --- Scheduled task --------------------------------------------------------------------------

/// Creates or removes the task to match the switch, on its own thread: the Task Scheduler can
/// take a while to answer. Each run reads the switch itself, so the last change always wins.
fn sync_task(admin: bool) -> Option<std::thread::JoinHandle<()>> {
    static LOCK: Mutex<()> = Mutex::new(());
    let run = move || {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Without the task the `Run` value still starts Kirie, only later.
        let _ = with_com(|| if switched_on() { ensure_task(admin) } else { delete_task() });
    };
    std::thread::Builder::new().name("kirie-autostart".into()).spawn(run).ok()
}

fn with_com(f: impl FnOnce() -> Result<()>) -> Result<()> {
    unsafe {
        let ours = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let r = f();
        if ours {
            CoUninitialize();
        }
        r
    }
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// Tasks are shared by all the users of the machine, so each one gets a task of their own. The
/// uninstaller (`install.ps1`) removes it by this name.
fn task_name() -> BSTR {
    BSTR::from(format!("Kirie ({})", env("USERNAME")).as_str())
}

fn task_folder() -> Result<ITaskFolder> {
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

/// Registers the task unless it already starts this executable, with the right permissions.
fn ensure_task(admin: bool) -> Result<()> {
    let Ok(exe) = std::env::current_exe() else { return Ok(()) };
    let action = task_action(&exe);
    let folder = task_folder()?;
    unsafe {
        if let Ok(xml) = folder.GetTask(&task_name()).and_then(|t| t.Xml()) {
            if is_current(&xml.to_string(), &exe, admin) {
                return Ok(());
            }
        }
        let user = format!("{}\\{}", env("USERDOMAIN"), env("USERNAME"));
        let none = VARIANT::default();
        folder.RegisterTask(
            &task_name(),
            &BSTR::from(task_xml(&action, &user, admin).as_str()),
            TASK_CREATE_OR_UPDATE.0,
            &none,
            &none,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &none,
        )?;
    }
    Ok(())
}

fn delete_task() -> Result<()> {
    unsafe { task_folder()?.DeleteTask(&task_name(), 0) }
}

fn is_current(xml: &str, exe: &Path, admin: bool) -> bool {
    xml.contains(&xml_escape(&exe.display().to_string())) && xml.contains(TASK_ARGS) && xml.contains(HIGHEST) == admin
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn task_action(exe: &Path) -> String {
    let exe = xml_escape(&exe.display().to_string());
    format!("<Exec><Command>\"{exe}\"</Command><Arguments>{TASK_ARGS}</Arguments></Exec>")
}

/// Naming the user in the trigger is what lets a normal user register a log-on task. Priority 4
/// is normal (the default is below normal), and without a time limit of zero Windows would stop
/// Kirie after three days.
fn task_xml(action: &str, user: &str, admin: bool) -> String {
    let level = if admin { HIGHEST } else { "LeastPrivilege" };
    let user = xml_escape(user);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts Kirie when you sign in. Turn it off in Kirie's settings.</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{level}</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">{action}</Actions>
</Task>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_names_the_user_and_the_executable() {
        let exe = Path::new(r"C:\a&b\kirie.exe");
        let xml = task_xml(&task_action(exe), r"DOMAIN\user", false);
        assert!(xml.contains(r#"<Command>"C:\a&amp;b\kirie.exe"</Command>"#));
        assert_eq!(xml.matches(r"<UserId>DOMAIN\user</UserId>").count(), 2);
        assert!(is_current(&xml, exe, false));
        assert!(!is_current(&xml, Path::new(r"D:\kirie.exe"), false));
        // Changing the permissions registers it again.
        assert!(!is_current(&xml, exe, true));
        assert!(is_current(&task_xml(&task_action(exe), "user", true), exe, true));
    }

    #[test]
    fn task_starts_in_the_background() {
        let args: Vec<String> = TASK_ARGS.split(' ').map(String::from).collect();
        assert_eq!(crate::host::Command::parse(&args), crate::host::Command::Background);
        assert!(args.iter().any(|a| a == LOGON_FLAG));
        // Any other start goes on, whatever the switch says.
        assert!(allowed(&["--background".to_string()]));
    }
}
