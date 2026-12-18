//! Clipboard output: `CF_DIB` for compatibility plus a registered `PNG` format that keeps alpha.

use std::borrow::Cow;

use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Threading::Sleep;

use crate::encode::encode_png;
use crate::image::Image;
use crate::raster::Color;
use crate::win::wide;

const CF_DIB: u32 = 8;

/// Serializes an image as a packed bottom-up 32-bit DIB (`BITMAPINFOHEADER` + pixels).
pub fn dib_bytes(img: &Image) -> Vec<u8> {
    let (w, h) = (img.width, img.height);
    let mut out = Vec::with_capacity(40 + (w * h * 4) as usize);
    let push32 = |o: &mut Vec<u8>, v: u32| o.extend_from_slice(&v.to_le_bytes());
    push32(&mut out, 40); // biSize
    push32(&mut out, w); // biWidth
    push32(&mut out, h); // biHeight (positive: bottom-up)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    push32(&mut out, 0); // biCompression = BI_RGB
    push32(&mut out, w * h * 4); // biSizeImage
    push32(&mut out, 3780); // biXPelsPerMeter (96 dpi)
    push32(&mut out, 3780); // biYPelsPerMeter
    push32(&mut out, 0); // biClrUsed
    push32(&mut out, 0); // biClrImportant
    for y in (0..h).rev() {
        let row = &img.pixels[(y * w) as usize..((y + 1) * w) as usize];
        for &p in row {
            out.extend_from_slice(&p.to_le_bytes());
        }
    }
    out
}

unsafe fn set_data(fmt: u32, bytes: &[u8]) -> bool {
    let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
    if h.is_null() {
        return false;
    }
    let p = GlobalLock(h) as *mut u8;
    if p.is_null() {
        GlobalFree(h);
        return false;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    GlobalUnlock(h);
    if SetClipboardData(fmt, h).is_null() {
        GlobalFree(h);
        return false;
    }
    true
}

/// Puts an image on the clipboard. Returns `false` if the clipboard could not be opened.
pub fn copy_image(owner: HWND, img: &Image) -> bool {
    if img.is_empty() {
        return false;
    }
    let flat: Cow<Image> =
        if img.has_transparency() { Cow::Owned(img.flatten(Color::WHITE)) } else { Cow::Borrowed(img) };
    let dib = dib_bytes(&flat);
    let png = encode_png(img).ok();
    unsafe {
        let mut opened = false;
        for _ in 0..20 {
            if OpenClipboard(owner) != 0 {
                opened = true;
                break;
            }
            Sleep(15);
        }
        if !opened {
            return false;
        }
        EmptyClipboard();
        let ok = set_data(CF_DIB, &dib);
        if let Some(p) = png {
            let name = wide("PNG");
            let fmt = RegisterClipboardFormatW(name.as_ptr());
            if fmt != 0 {
                set_data(fmt, &p);
            }
        }
        CloseClipboard();
        ok
    }
}

const CF_HDROP: u32 = 15;

/// `DROPFILES` header followed by a double-NUL-terminated list of wide paths.
pub fn hdrop_bytes(paths: &[std::path::PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&20u32.to_le_bytes()); // pFiles: offset of the list
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    out.extend_from_slice(&0u32.to_le_bytes()); // fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for p in paths {
        for c in p.as_os_str().to_string_lossy().encode_utf16() {
            out.extend_from_slice(&c.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// Puts files on the clipboard the way Explorer's "Copy" does, so they paste as attachments in
/// chats and mail, as files in Explorer, and as uploads in browsers.
pub fn copy_files(owner: HWND, paths: &[std::path::PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    let drop = hdrop_bytes(paths);
    unsafe {
        let mut opened = false;
        for _ in 0..20 {
            if OpenClipboard(owner) != 0 {
                opened = true;
                break;
            }
            Sleep(15);
        }
        if !opened {
            return false;
        }
        EmptyClipboard();
        let ok = set_data(CF_HDROP, &drop);
        // DROPEFFECT_COPY: pasting copies instead of moving the file.
        let name = wide("Preferred DropEffect");
        let fmt = RegisterClipboardFormatW(name.as_ptr());
        if fmt != 0 {
            set_data(fmt, &1u32.to_le_bytes());
        }
        CloseClipboard();
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_layout() {
        let img = Image::filled(3, 2, Color::hex(0x010203));
        let d = dib_bytes(&img);
        assert_eq!(d.len(), 40 + 3 * 2 * 4);
        assert_eq!(&d[40..44], &[0x03, 0x02, 0x01, 0xFF]);
    }

    #[test]
    fn hdrop_layout() {
        let d = hdrop_bytes(&[std::path::PathBuf::from("C:\\a.gif")]);
        assert_eq!(&d[0..4], &20u32.to_le_bytes());
        assert_eq!(&d[16..20], &1u32.to_le_bytes());
        // "C:\a.gif" (8 chars) + NUL, then the final NUL.
        assert_eq!(d.len(), 20 + (8 + 1) * 2 + 2);
        assert_eq!(&d[d.len() - 4..], &[0, 0, 0, 0]);
    }
}
