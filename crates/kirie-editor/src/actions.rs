//! File dialogs, printing and shell integration used by the editor.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use kirie_core::i18n::t;
use kirie_core::win::{bitmap_header, from_wide, wide};
use kirie_core::{encode, paths, Color, Image};
use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::Graphics::Gdi::{
    DeleteDC, GetDeviceCaps, SetBrushOrgEx, SetStretchBltMode, StretchDIBits, BITMAPINFO, DIB_RGB_COLORS, HALFTONE,
    HORZRES, LOGPIXELSX, SRCCOPY, VERTRES,
};
use windows_sys::Win32::Storage::Xps::{EndDoc, EndPage, StartDocW, StartPage, DOCINFOW};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, PrintDlgW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
    OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW, PD_HIDEPRINTTOFILE, PD_NOPAGENUMS, PD_NOSELECTION,
    PD_RETURNDC, PRINTDLGW,
};
use windows_sys::Win32::UI::Shell::{
    DragFinish, DragQueryFileW, SHOpenWithDialog, ShellExecuteW, HDROP, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// "Save as" dialog. Returns the chosen path (extension follows the selected type).
pub fn save_dialog(owner: HWND, suggested: &str) -> Option<PathBuf> {
    let s = t();
    let filter = format!(
        "{} (*.png)\0*.png\0{} (*.jpg)\0*.jpg;*.jpeg\0{} (*.gif)\0*.gif\0",
        s.png_files, s.jpg_files, s.gif_files
    );
    let filter_w = wide(&filter);
    let mut buf = vec![0u16; 4096];
    for (i, c) in suggested.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    let dir = wide(&paths::screenshots_dir().display().to_string());
    let ext = wide("png");
    unsafe {
        let mut ofn: OPENFILENAMEW = zeroed();
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter_w.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrInitialDir = dir.as_ptr();
        ofn.lpstrDefExt = ext.as_ptr();
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
        if GetSaveFileNameW(&mut ofn) == 0 {
            return None;
        }
        let mut p = PathBuf::from(from_wide(&buf));
        let wanted = match ofn.nFilterIndex {
            2 => "jpg",
            3 => "gif",
            _ => "png",
        };
        let has_known = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif"))
            .unwrap_or(false);
        if !has_known {
            p.set_extension(wanted);
        }
        Some(p)
    }
}

/// "Open" dialog for images.
pub fn open_dialog(owner: HWND) -> Option<PathBuf> {
    // Images and recordings first, then each kind on its own.
    let filter = format!(
        "Kirie (*.png;*.jpg;*.jpeg;*.gif;*.mp4)\0*.png;*.jpg;*.jpeg;*.gif;*.mp4\0{} (*.png;*.jpg;*.jpeg;*.gif)\0*.png;*.jpg;*.jpeg;*.gif\0{} (*.mp4)\0*.mp4\0",
        t().image_files,
        crate::video::vs().mp4_files
    );
    let filter_w = wide(&filter);
    let mut buf = vec![0u16; 4096];
    let dir = wide(&paths::screenshots_dir().display().to_string());
    unsafe {
        let mut ofn: OPENFILENAMEW = zeroed();
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter_w.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrInitialDir = dir.as_ptr();
        ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
        if GetOpenFileNameW(&mut ofn) == 0 {
            return None;
        }
    }
    Some(PathBuf::from(from_wide(&buf)))
}

/// Prints the image on one page: actual size when it fits, otherwise scaled down to fit.
pub fn print(owner: HWND, img: &Image, title: &str) -> bool {
    if img.is_empty() {
        return false;
    }
    unsafe {
        let mut pd: PRINTDLGW = zeroed();
        pd.lStructSize = size_of::<PRINTDLGW>() as u32;
        pd.hwndOwner = owner;
        pd.Flags = PD_RETURNDC | PD_NOPAGENUMS | PD_NOSELECTION | PD_HIDEPRINTTOFILE;
        if PrintDlgW(&mut pd) == 0 {
            return false;
        }
        let hdc = pd.hDC;
        let dev_mode = pd.hDevMode;
        let dev_names = pd.hDevNames;
        let mut ok = false;
        if !hdc.is_null() {
            let name = wide(title);
            let di = DOCINFOW {
                cbSize: size_of::<DOCINFOW>() as i32,
                lpszDocName: name.as_ptr(),
                lpszOutput: null(),
                lpszDatatype: null(),
                fwType: 0,
            };
            if StartDocW(hdc, &di) > 0 {
                StartPage(hdc);
                let (pw, ph) = (GetDeviceCaps(hdc, HORZRES as i32) as f32, GetDeviceCaps(hdc, VERTRES as i32) as f32);
                let dpi = GetDeviceCaps(hdc, LOGPIXELSX as i32).max(96) as f32;
                let scale = dpi / 96.0;
                let (mut w, mut h) = (img.width as f32 * scale, img.height as f32 * scale);
                let fit = (pw / w).min(ph / h).min(1.0);
                w *= fit;
                h *= fit;
                let x = ((pw - w) / 2.0).max(0.0);
                let flat = img.flatten(Color::WHITE);
                let mut bmi: BITMAPINFO = zeroed();
                bmi.bmiHeader = bitmap_header(flat.width as i32, flat.height as i32);
                SetStretchBltMode(hdc, HALFTONE);
                SetBrushOrgEx(hdc, 0, 0, null_mut());
                StretchDIBits(
                    hdc,
                    x as i32,
                    0,
                    w as i32,
                    h as i32,
                    0,
                    0,
                    flat.width as i32,
                    flat.height as i32,
                    flat.pixels.as_ptr() as *const c_void,
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                EndPage(hdc);
                EndDoc(hdc);
                ok = true;
            }
            DeleteDC(hdc);
        }
        if !dev_mode.is_null() {
            GlobalFree(dev_mode);
        }
        if !dev_names.is_null() {
            GlobalFree(dev_names);
        }
        ok
    }
}

/// Writes the image to `%TEMP%\Kirie\<stem>.png` (for "open with" and sharing).
pub fn export_temp(img: &Image, stem: &str) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("Kirie");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{stem}.png"));
    encode::save(img, &path).ok()?;
    Some(path)
}

/// Shows the system "Open with" dialog for a file.
pub fn open_with(owner: HWND, path: &Path) {
    let f = wide(&path.display().to_string());
    let info = OPENASINFO { pcszFile: f.as_ptr(), pcszClass: null(), oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC };
    unsafe {
        SHOpenWithDialog(owner, &info);
    }
}

/// Reveals a file in File Explorer.
pub fn reveal(owner: HWND, path: &Path) {
    let op = wide("open");
    let exe = wide("explorer.exe");
    let args = wide(&format!("/select,\"{}\"", path.display()));
    unsafe {
        ShellExecuteW(owner, op.as_ptr(), exe.as_ptr(), args.as_ptr(), null(), SW_SHOWNORMAL);
    }
}

/// Opens a folder in File Explorer.
pub fn open_folder(owner: HWND, dir: &Path) {
    kirie_core::win::open_folder(owner, dir);
}

/// Text on the clipboard, if any.
pub fn clipboard_text(owner: HWND) -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        if OpenClipboard(owner) == 0 {
            return None;
        }
        let mut out = None;
        // The handle belongs to the clipboard: it is only read, never freed.
        let h = GetClipboardData(CF_UNICODETEXT);
        if !h.is_null() {
            let p = GlobalLock(h) as *const u16;
            if !p.is_null() {
                out = Some(kirie_core::win::from_wide_ptr(p));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        out.filter(|s| !s.is_empty())
    }
}

/// First file of a `WM_DROPFILES` drop.
pub fn dropped_file(hdrop: HDROP) -> Option<PathBuf> {
    unsafe {
        let mut buf = vec![0u16; 4096];
        let n = DragQueryFileW(hdrop, 0, buf.as_mut_ptr(), buf.len() as u32);
        DragFinish(hdrop);
        if n == 0 {
            None
        } else {
            Some(PathBuf::from(from_wide(&buf)))
        }
    }
}

/// The modern "Select folder" dialog, opened at `initial`. Returns the chosen file-system folder,
/// or `None` when cancelled.
pub fn pick_folder(owner: HWND, initial: &Path) -> Option<PathBuf> {
    unsafe { try_pick_folder(owner, initial).ok().flatten() }
}

unsafe fn try_pick_folder(owner: HWND, initial: &Path) -> windows::core::Result<Option<PathBuf>> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
        SIGDN_FILESYSPATH,
    };

    let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    let options = dialog.GetOptions()?;
    dialog.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
    let start = wide(&initial.display().to_string());
    if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(start.as_ptr()), None) {
        let _ = dialog.SetFolder(&item);
    }
    if dialog.Show(Some(windows::Win32::Foundation::HWND(owner))).is_err() {
        // Cancelled.
        return Ok(None);
    }
    let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
    let path = kirie_core::win::from_wide_ptr(name.0);
    CoTaskMemFree(Some(name.0 as *const c_void));
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}
