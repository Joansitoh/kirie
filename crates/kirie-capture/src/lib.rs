//! Screen capture for Kirie.
//!
//! Capturing uses a single GDI `BitBlt` from the desktop DC into a DIB section. With DWM
//! composition this reads the already-composed frame, costs a few milliseconds even for several
//! 4K monitors and needs no D3D device, swap chain or WinRT activation (which would add tens of
//! milliseconds and megabytes of RAM to every snip).

pub mod boxes;
pub mod elements;

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use kirie_core::win::{create_dib, rect_from_win};
use kirie_core::{Image, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush, GetDC, GetMonitorInfoW,
    GetObjectW, GetWindowRgnBox, ReleaseDC, SelectObject, BITMAP, CAPTUREBLT, HDC, HMONITOR, MONITORINFO, RGN_ERROR,
    SRCCOPY,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, EnumWindows, GetCursorInfo, GetIconInfo, GetSystemMetrics, GetWindowLongW, GetWindowRect, IsIconic,
    IsWindowVisible, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, GWL_EXSTYLE, ICONINFO, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WS_EX_TRANSPARENT,
};

const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
const DWMWA_CLOAKED: u32 = 14;
const MONITORINFOF_PRIMARY: u32 = 1;

/// A display, in physical (per-monitor-DPI-aware) pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub rect: Rect,
    pub work: Rect,
    pub dpi: u32,
    pub primary: bool,
}

/// A top-level window that can be picked in window mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub rect: Rect,
}

/// Bounding box of all monitors.
pub fn virtual_screen() -> Rect {
    unsafe {
        Rect::new(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

unsafe extern "system" fn monitor_cb(hmon: HMONITOR, _hdc: HDC, _rc: *mut RECT, data: LPARAM) -> i32 {
    let out = &mut *(data as *mut Vec<Monitor>);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(hmon, &mut mi) != 0 {
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) < 0 {
            dx = 96;
        }
        out.push(Monitor {
            rect: rect_from_win(&mi.rcMonitor),
            work: rect_from_win(&mi.rcWork),
            dpi: dx.max(96),
            primary: mi.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    1
}

/// All monitors, primary first.
pub fn monitors() -> Vec<Monitor> {
    let mut v: Vec<Monitor> = Vec::new();
    unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(monitor_cb), &mut v as *mut Vec<Monitor> as LPARAM);
    }
    v.sort_by_key(|m| !m.primary);
    v
}

/// Captures a rectangle of the desktop (screen coordinates). Pixels are opaque BGRA.
pub fn capture(r: Rect) -> Option<Image> {
    if r.is_empty() {
        return None;
    }
    unsafe {
        let sdc = GetDC(null_mut());
        if sdc.is_null() {
            return None;
        }
        let mdc = CreateCompatibleDC(sdc);
        let (bmp, bits) = create_dib(r.w, r.h);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(mdc);
            ReleaseDC(null_mut(), sdc);
            return None;
        }
        let old = SelectObject(mdc, bmp);
        let ok = BitBlt(mdc, 0, 0, r.w, r.h, sdc, r.x, r.y, SRCCOPY | CAPTUREBLT) != 0;
        GdiFlush();
        let mut img = None;
        if ok {
            let n = (r.w * r.h) as usize;
            let src = std::slice::from_raw_parts(bits, n);
            let pixels: Vec<u32> = src.iter().map(|p| p | 0xFF00_0000).collect();
            img = Some(Image { width: r.w as u32, height: r.h as u32, pixels });
        }
        SelectObject(mdc, old);
        DeleteObject(bmp);
        DeleteDC(mdc);
        ReleaseDC(null_mut(), sdc);
        img
    }
}

/// The mouse pointer as it looked over a capture: the screen pixels it covers with the pointer
/// painted on top.
///
/// `BitBlt` never captures the pointer, so a snip that should include it gets it pasted on the
/// final image. The frozen screenshot the overlay shows stays free of it (the real pointer is
/// right there while selecting).
pub struct Pointer {
    /// Where the patch sits, in screen coordinates.
    rect: Rect,
    patch: Image,
}

impl Pointer {
    /// Paints the pointer onto `img`, whose top-left corner is at screen position `at`. Pixels
    /// that are fully transparent (outside a freeform cut) stay that way.
    pub fn paste(&self, img: &mut Image, at: (i32, i32)) {
        let area = self.rect.intersect(&Rect::new(at.0, at.1, img.width as i32, img.height as i32));
        if area.is_empty() {
            return;
        }
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let src = self.patch.pixels[((y - self.rect.y) * self.rect.w + (x - self.rect.x)) as usize];
                let dst = &mut img.pixels[((y - at.1) as usize) * img.width as usize + (x - at.0) as usize];
                if *dst >> 24 != 0 {
                    *dst = src;
                }
            }
        }
    }
}

/// Renders the pointer over `shot`, a capture whose top-left corner is at screen position
/// `origin`. `None` when the pointer is hidden or outside the capture.
pub fn pointer_over(shot: &Image, origin: (i32, i32)) -> Option<Pointer> {
    unsafe {
        let mut ci: CURSORINFO = zeroed();
        ci.cbSize = size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 || ci.flags & CURSOR_SHOWING == 0 || ci.hCursor.is_null() {
            return None;
        }
        let mut ii: ICONINFO = zeroed();
        if GetIconInfo(ci.hCursor, &mut ii) == 0 {
            return None;
        }
        // Size of the shape: the colour bitmap, or for black-and-white pointers the mask, which
        // holds the AND and XOR masks one above the other.
        let (bmp, mono) = if ii.hbmColor.is_null() { (ii.hbmMask, true) } else { (ii.hbmColor, false) };
        let mut bm: BITMAP = zeroed();
        let got = GetObjectW(bmp, size_of::<BITMAP>() as i32, &mut bm as *mut BITMAP as *mut c_void);
        let (w, h) = if got == 0 { (32, 32) } else { (bm.bmWidth, if mono { bm.bmHeight / 2 } else { bm.bmHeight }) };
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask);
        }
        if !ii.hbmColor.is_null() {
            DeleteObject(ii.hbmColor);
        }
        let full = Rect::new(ci.ptScreenPos.x - ii.xHotspot as i32, ci.ptScreenPos.y - ii.yHotspot as i32, w, h);
        let area = full.intersect(&Rect::new(origin.0, origin.1, shot.width as i32, shot.height as i32));
        if area.is_empty() {
            return None;
        }

        let mdc = CreateCompatibleDC(null_mut());
        let (dib, bits) = create_dib(area.w, area.h);
        if mdc.is_null() || dib.is_null() || bits.is_null() {
            if !dib.is_null() {
                DeleteObject(dib);
            }
            if !mdc.is_null() {
                DeleteDC(mdc);
            }
            return None;
        }
        let old = SelectObject(mdc, dib);
        let n = (area.w * area.h) as usize;
        {
            let px = std::slice::from_raw_parts_mut(bits, n);
            for y in 0..area.h {
                let s = ((area.y - origin.1 + y) as usize) * shot.width as usize + (area.x - origin.0) as usize;
                let d = (y as usize) * area.w as usize;
                px[d..d + area.w as usize].copy_from_slice(&shot.pixels[s..s + area.w as usize]);
            }
        }
        DrawIconEx(mdc, full.x - area.x, full.y - area.y, ci.hCursor, 0, 0, 0, null_mut(), DI_NORMAL);
        GdiFlush();
        let drawn = std::slice::from_raw_parts(bits as *const u32, n);
        let pixels = drawn.iter().map(|p| p | 0xFF00_0000).collect();
        let patch = Image { width: area.w as u32, height: area.h as u32, pixels };
        SelectObject(mdc, old);
        DeleteObject(dib);
        DeleteDC(mdc);
        Some(Pointer { rect: area, patch })
    }
}

unsafe extern "system" fn window_cb(hwnd: HWND, data: LPARAM) -> i32 {
    let out = &mut *(data as *mut Vec<WindowInfo>);
    if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
        return 1;
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TRANSPARENT != 0 {
        return 1;
    }
    let mut cloaked: u32 = 0;
    DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as _, &mut cloaked as *mut u32 as *mut c_void, 4);
    if cloaked != 0 {
        return 1;
    }
    let mut rc: RECT = zeroed();
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS as _,
        &mut rc as *mut RECT as *mut c_void,
        size_of::<RECT>() as u32,
    );
    if hr < 0 {
        GetWindowRect(hwnd, &mut rc);
    }
    let mut rect = rect_from_win(&rc);
    // A window cut to a shape (docks and bars often cover the whole monitor) is only there where
    // the shape is.
    let mut shape: RECT = zeroed();
    if GetWindowRgnBox(hwnd, &mut shape) != RGN_ERROR as _ {
        GetWindowRect(hwnd, &mut rc);
        rect = rect.intersect(&rect_from_win(&shape).offset(rc.left, rc.top));
    }
    if rect.w > 1 && rect.h > 1 {
        out.push(WindowInfo { hwnd: hwnd as isize, rect });
    }
    1
}

/// Visible top-level windows in z-order (topmost first), screen coordinates.
pub fn visible_windows() -> Vec<WindowInfo> {
    let mut v: Vec<WindowInfo> = Vec::new();
    unsafe {
        EnumWindows(Some(window_cb), &mut v as *mut Vec<WindowInfo> as LPARAM);
    }
    v
}

/// Topmost window containing a point.
pub fn window_at(windows: &[WindowInfo], x: i32, y: i32) -> Option<WindowInfo> {
    windows.iter().copied().find(|w| w.rect.contains(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_paste_keeps_cut_out_pixels_transparent() {
        let mut patch = Image::new(2, 1);
        patch.pixels = vec![0xFF11_2233, 0xFF44_5566];
        let p = Pointer { rect: Rect::new(10, 20, 2, 1), patch };
        // A 4x2 snip whose corner is at screen (9, 20); its pixel at x = 10 was cut away.
        let mut img = Image::new(4, 2);
        img.pixels = vec![0xFF00_0000, 0, 0xFF00_0000, 0xFF00_0000, 0xFF00_0000, 0, 0, 0];
        p.paste(&mut img, (9, 20));
        assert_eq!(img.pixels[0], 0xFF00_0000);
        assert_eq!(img.pixels[1], 0, "transparent pixels stay transparent");
        assert_eq!(img.pixels[2], 0xFF44_5566);
        assert_eq!(img.pixels[3], 0xFF00_0000, "outside the patch");
        // A snip that doesn't reach the pointer is left alone.
        let mut far = Image::filled(3, 3, kirie_core::Color::hex(0x112233));
        let before = far.clone();
        p.paste(&mut far, (100, 100));
        assert_eq!(far, before);
    }

    #[test]
    fn window_hit_test_uses_z_order() {
        let ws = [
            WindowInfo { hwnd: 1, rect: Rect::new(10, 10, 10, 10) },
            WindowInfo { hwnd: 2, rect: Rect::new(0, 0, 100, 100) },
        ];
        assert_eq!(window_at(&ws, 15, 15).map(|w| w.hwnd), Some(1));
        assert_eq!(window_at(&ws, 50, 50).map(|w| w.hwnd), Some(2));
        assert_eq!(window_at(&ws, 500, 500), None);
    }
}
