//! Screen capture for Kirie.
//!
//! Capturing uses a single GDI `BitBlt` from the desktop DC into a DIB section. With DWM
//! composition this reads the already-composed frame, costs a few milliseconds even for several
//! 4K monitors and needs no D3D device, swap chain or WinRT activation (which would add tens of
//! milliseconds and megabytes of RAM to every snip).

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use kirie_core::win::{create_dib, rect_from_win};
use kirie_core::{Image, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::DwmGetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, DeleteDC, DeleteObject, EnumDisplayMonitors, GdiFlush, GetDC,
    GetMonitorInfoW, ReleaseDC, SelectObject, CAPTUREBLT, HDC, HMONITOR, MONITORINFO, SRCCOPY,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetSystemMetrics, GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible,
    GWL_EXSTYLE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    WS_EX_TRANSPARENT,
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
    let rect = rect_from_win(&rc);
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
