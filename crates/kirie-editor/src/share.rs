//! "Share" via the Windows share sheet.
//!
//! The shell exposes its share UI as an `IExecuteCommand` handler (the same verb File Explorer
//! uses). `windows-sys` has no COM interface wrappers, so the two vtables needed are declared by
//! hand. If anything fails, the file is revealed in Explorer instead.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;

use kirie_core::win::wide;
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows_sys::Win32::UI::Shell::{SHCreateItemFromParsingName, SHCreateShellItemArrayFromShellItem};

const CLSID_SHARE_COMMAND: GUID = GUID::from_u128(0xe2bf9676_5f8f_435c_97eb_11607a5bedf7);
const IID_IEXECUTE_COMMAND: GUID = GUID::from_u128(0x7f9185b0_cb92_43c5_80a9_92277a4f7b54);
const IID_IOBJECT_WITH_SELECTION: GUID = GUID::from_u128(0x1c9cd5bb_98e9_4491_a60f_31aacc72b83c);
const IID_ISHELL_ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const IID_ISHELL_ITEM_ARRAY: GUID = GUID::from_u128(0xb63ea76d_1f85_456f_a19c_48159efa858b);

#[repr(C)]
struct UnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct ObjectWithSelectionVtbl {
    base: UnknownVtbl,
    set_selection: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
    get_selection: usize,
}

#[repr(C)]
struct ExecuteCommandVtbl {
    base: UnknownVtbl,
    set_key_state: usize,
    set_parameters: usize,
    set_position: usize,
    set_show_window: usize,
    set_no_show_ui: usize,
    set_directory: usize,
    execute: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

unsafe fn vtbl<T>(obj: *mut c_void) -> &'static T {
    &**(obj as *mut *const T)
}

unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        (vtbl::<UnknownVtbl>(obj).release)(obj);
    }
}

unsafe fn try_share(path: &Path) -> bool {
    let p = wide(&path.display().to_string());
    let mut item: *mut c_void = null_mut();
    if SHCreateItemFromParsingName(p.as_ptr(), null_mut(), &IID_ISHELL_ITEM, &mut item) < 0 || item.is_null() {
        return false;
    }
    let mut array: *mut c_void = null_mut();
    let hr = SHCreateShellItemArrayFromShellItem(item, &IID_ISHELL_ITEM_ARRAY, &mut array);
    release(item);
    if hr < 0 || array.is_null() {
        return false;
    }
    let mut cmd: *mut c_void = null_mut();
    if CoCreateInstance(&CLSID_SHARE_COMMAND, null_mut(), CLSCTX_ALL, &IID_IEXECUTE_COMMAND, &mut cmd) < 0
        || cmd.is_null()
    {
        release(array);
        return false;
    }
    let mut sel: *mut c_void = null_mut();
    let ok = (vtbl::<UnknownVtbl>(cmd).query_interface)(cmd, &IID_IOBJECT_WITH_SELECTION, &mut sel) >= 0
        && !sel.is_null()
        && (vtbl::<ObjectWithSelectionVtbl>(sel).set_selection)(sel, array) >= 0
        && (vtbl::<ExecuteCommandVtbl>(cmd).execute)(cmd) >= 0;
    release(sel);
    release(cmd);
    release(array);
    ok
}

/// Opens the Windows share sheet for a file (falls back to showing it in Explorer).
pub fn share_file(owner: HWND, path: &Path) {
    if !unsafe { try_share(path) } {
        crate::actions::reveal(owner, path);
    }
}
