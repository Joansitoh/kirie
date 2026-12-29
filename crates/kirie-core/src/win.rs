//! Thin, safe-ish helpers over raw Win32 (`windows-sys`).

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW, MonitorFromPoint,
    MonitorFromWindow, SelectObject, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcessToken,
};
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowThreadProcessId, LoadCursorW, MessageBoxW,
    RegisterClassExW, SetForegroundWindow, SetWindowLongPtrW, TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HICON, MB_ICONERROR, MB_OK, MSG, MSGFLT_ALLOW, WM_NCCREATE, WM_NCDESTROY, WNDCLASSEXW,
};

use crate::raster::{Canvas, Rect};

pub use windows_sys::core::PCWSTR;

/// UTF-16, NUL-terminated.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Runs the default action of a file, folder or URL, like a double-click in Explorer. Returns
/// `false` when Windows could not.
///
/// When Kirie runs as administrator Explorer opens it instead, so that the browser or the player
/// does not start with those rights.
pub fn shell_default(owner: HWND, target: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let (file, quoted) = (wide(target), wide(&format!("\"{target}\"")));
    let explorer = wide("explorer.exe");
    let (file, args) = if is_elevated() && !target.contains('"') {
        (explorer.as_ptr(), quoted.as_ptr())
    } else {
        (file.as_ptr(), null())
    };
    let r = unsafe { ShellExecuteW(owner, null(), file, args, null(), SW_SHOWNORMAL) };
    r as isize > 32
}

/// Opens a folder in the user's file manager.
///
/// Uses the folder's default action instead of the "open" verb: an empty
/// `HKCU\Software\Classes\Directory\shell\open` key, which some programs leave behind, hides
/// that verb and makes `ShellExecute("open")` fail with `SE_ERR_NOASSOC` while double-clicks
/// still work. Falls back to starting Explorer on the folder.
pub fn open_folder(owner: HWND, dir: &std::path::Path) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let dir = dir.display().to_string();
    if !shell_default(owner, &dir) {
        let op = wide("open");
        let exe = wide("explorer.exe");
        let args = wide(&format!("\"{dir}\""));
        unsafe { ShellExecuteW(owner, op.as_ptr(), exe.as_ptr(), args.as_ptr(), null(), SW_SHOWNORMAL) };
    }
}

/// Reads a NUL-terminated UTF-16 string.
pub unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(null()) }
}

#[inline]
pub fn loword(v: usize) -> u16 {
    (v & 0xFFFF) as u16
}

#[inline]
pub fn hiword(v: usize) -> u16 {
    ((v >> 16) & 0xFFFF) as u16
}

/// Signed x coordinate packed in an `LPARAM`.
#[inline]
pub fn x_lparam(lp: LPARAM) -> i32 {
    (lp & 0xFFFF) as u16 as i16 as i32
}

/// Signed y coordinate packed in an `LPARAM`.
#[inline]
pub fn y_lparam(lp: LPARAM) -> i32 {
    ((lp >> 16) & 0xFFFF) as u16 as i16 as i32
}

/// Wheel delta from a `WM_MOUSEWHEEL` `WPARAM`.
#[inline]
pub fn wheel_delta(wp: WPARAM) -> i32 {
    ((wp >> 16) & 0xFFFF) as u16 as i16 as i32
}

pub fn rect_from_win(r: &RECT) -> Rect {
    Rect::from_ltrb(r.left, r.top, r.right, r.bottom)
}

pub fn rect_to_win(r: Rect) -> RECT {
    RECT { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}

/// Converts 96-DPI device-independent units to physical pixels.
#[inline]
pub fn dp(v: f32, dpi: u32) -> i32 {
    (v * dpi as f32 / 96.0).round() as i32
}

#[inline]
pub fn dpf(v: f32, dpi: u32) -> f32 {
    v * dpi as f32 / 96.0
}

pub fn dpi_of(hwnd: HWND) -> u32 {
    let d = unsafe { GetDpiForWindow(hwnd) };
    if d == 0 {
        96
    } else {
        d
    }
}

/// Per-window message handler. The boxed handler lives in `GWLP_USERDATA` and is dropped on
/// `WM_NCDESTROY`.
pub trait WindowProc: 'static {
    fn handle(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT>;
}

unsafe extern "system" fn wndproc<T: WindowProc>(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lp as *const CREATESTRUCTW;
        if !cs.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
        }
    }
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut T;
    let mut result = None;
    if !p.is_null() {
        result = (*p).handle(hwnd, msg, wp, lp);
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(p));
        }
    }
    match result {
        Some(r) => r,
        None => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Returns the handler stored for `hwnd` (if it is a window created by [`create_window`] with
/// handler type `T`).
pub unsafe fn handler<'a, T: WindowProc>(hwnd: HWND) -> Option<&'a mut T> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut T;
    if p.is_null() {
        None
    } else {
        Some(&mut *p)
    }
}

pub struct WindowSpec<'a> {
    pub class: &'a str,
    pub title: &'a str,
    pub style: u32,
    pub ex_style: u32,
    pub rect: Rect,
    pub parent: HWND,
    pub cursor: PCWSTR,
    pub icon: HICON,
    /// Extra class styles (e.g. `CS_DROPSHADOW`), OR-ed with `CS_HREDRAW | CS_VREDRAW`.
    pub class_style: u32,
}

/// Window class name actually registered for handler type `T`. Each handler type gets its own
/// class (the class owns the window procedure, which is monomorphized per type).
pub fn class_name<T: 'static>(base: &str) -> String {
    let mut h: u32 = 0x811C_9DC5;
    for b in std::any::type_name::<T>().bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{base}.{h:08x}")
}

/// Registers (idempotently) a window class bound to handler type `T` and creates a window.
pub fn create_window<T: WindowProc>(spec: &WindowSpec<'_>, state: T) -> HWND {
    unsafe {
        let class = wide(&class_name::<T>(spec.class));
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | spec.class_style,
            lpfnWndProc: Some(wndproc::<T>),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance(),
            hIcon: spec.icon,
            hCursor: LoadCursorW(null_mut(), spec.cursor),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
            hIconSm: spec.icon,
        };
        // Fails harmlessly when the class already exists.
        RegisterClassExW(&wc);
        let title = wide(spec.title);
        let boxed = Box::into_raw(Box::new(state));
        CreateWindowExW(
            spec.ex_style,
            class.as_ptr(),
            title.as_ptr(),
            spec.style,
            spec.rect.x,
            spec.rect.y,
            spec.rect.w,
            spec.rect.h,
            spec.parent,
            null_mut(),
            hinstance(),
            boxed as *const c_void,
        )
    }
}

thread_local! {
    static DEFERRED: std::cell::RefCell<std::collections::VecDeque<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(std::collections::VecDeque::new());
}

/// Queues work to run from the top-level message loop, outside of any window procedure.
///
/// Anything that spins a nested modal loop (menus, dialogs, the snipping overlay) or that needs
/// to reach another window's state is deferred this way, so a window procedure never re-enters
/// itself while it holds `&mut self`.
pub fn defer(f: impl FnOnce() + 'static) {
    DEFERRED.with(|d| d.borrow_mut().push_back(Box::new(f)));
}

fn run_deferred() {
    loop {
        let job = DEFERRED.with(|d| d.borrow_mut().pop_front());
        match job {
            Some(f) => f(),
            None => break,
        }
    }
}

/// Runs the thread's message loop until `WM_QUIT`.
pub fn run_message_loop() -> i32 {
    unsafe {
        let mut msg: MSG = zeroed();
        loop {
            run_deferred();
            let r = GetMessageW(&mut msg, null_mut(), 0, 0);
            if r == 0 || r == -1 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        msg.wParam as i32
    }
}

/// Brings a window to the foreground even when another process owns the focus.
pub fn force_foreground(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let me = GetCurrentThreadId();
        let other = if fg.is_null() { 0 } else { GetWindowThreadProcessId(fg, null_mut()) };
        let attach = other != 0 && other != me;
        if attach {
            AttachThreadInput(other, me, 1);
        }
        SetForegroundWindow(hwnd);
        BringWindowToTop(hwnd);
        SetFocus(hwnd);
        if attach {
            AttachThreadInput(other, me, 0);
        }
    }
}

pub fn error_box(hwnd: HWND, title: &str, text: &str) {
    let (t, m) = (wide(title), wide(text));
    unsafe {
        MessageBoxW(hwnd, m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

/// Work area and full rectangle of the monitor nearest to a window.
pub fn monitor_of_window(hwnd: HWND) -> (Rect, Rect) {
    unsafe {
        let m = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        monitor_rects(m)
    }
}

pub fn monitor_of_point(x: i32, y: i32) -> (Rect, Rect) {
    unsafe {
        let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        monitor_rects(m)
    }
}

unsafe fn monitor_rects(m: windows_sys::Win32::Graphics::Gdi::HMONITOR) -> (Rect, Rect) {
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(m, &mut mi);
    (rect_from_win(&mi.rcWork), rect_from_win(&mi.rcMonitor))
}

// --- Administrator rights --------------------------------------------------------------------

/// The process a token belongs to runs as administrator.
pub unsafe fn token_elevated(token: HANDLE) -> bool {
    let mut e: TOKEN_ELEVATION = zeroed();
    let mut len = 0;
    let size = size_of::<TOKEN_ELEVATION>() as u32;
    GetTokenInformation(token, TokenElevation, &mut e as *mut _ as *mut c_void, size, &mut len) != 0
        && e.TokenIsElevated != 0
}

/// This process runs as administrator.
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let yes = token_elevated(token);
        CloseHandle(token);
        yes
    }
}

/// Lets `messages` from normal programs through to a window of an elevated Kirie, which Windows
/// otherwise blocks.
pub fn accept_messages(hwnd: HWND, messages: &[u32]) {
    for m in messages {
        unsafe { ChangeWindowMessageFilterEx(hwnd, *m, MSGFLT_ALLOW, null_mut()) };
    }
}

// --- Messages missing from (or scattered across) the bindings ------------------------------

pub const WM_MOUSELEAVE: u32 = 0x02A3;
pub const WM_NCMOUSELEAVE: u32 = 0x02A2;

// --- DWM -------------------------------------------------------------------------------------

pub const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
pub const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
pub const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub const DWMWA_BORDER_COLOR: u32 = 34;
pub const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;

pub const DWMWCP_ROUND: u32 = 2;
pub const DWMWCP_ROUNDSMALL: u32 = 3;
pub const DWMSBT_NONE: u32 = 1;
pub const DWMSBT_MAINWINDOW: u32 = 2;
pub const DWMSBT_TRANSIENTWINDOW: u32 = 3;

pub fn dwm_set(hwnd: HWND, attr: u32, value: u32) {
    unsafe {
        DwmSetWindowAttribute(hwnd, attr as _, &value as *const u32 as *const c_void, 4);
    }
}

pub fn set_dark_mode(hwnd: HWND, dark: bool) {
    dwm_set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, dark as u32);
}

pub fn set_corners(hwnd: HWND, pref: u32) {
    dwm_set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, pref);
}

/// Enables a system backdrop (Mica / Acrylic) and extends it over the whole client area.
/// Returns `false` (and leaves the frame alone) where the system has no backdrops (Windows 10).
pub fn set_backdrop(hwnd: HWND, kind: u32) -> bool {
    unsafe {
        let hr = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE as _,
            &kind as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );
        if hr < 0 {
            return false;
        }
        let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        DwmExtendFrameIntoClientArea(hwnd, &m) >= 0
    }
}

// --- Back buffer -----------------------------------------------------------------------------

/// Creates a top-down 32-bit DIB section.
pub fn create_dib(w: i32, h: i32) -> (HBITMAP, *mut u32) {
    unsafe {
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader = bitmap_header(w, h);
        let mut bits: *mut c_void = null_mut();
        let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        (bmp, bits as *mut u32)
    }
}

/// Header for a top-down 32-bit BGRA bitmap.
pub fn bitmap_header(w: i32, h: i32) -> BITMAPINFOHEADER {
    BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB as _,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    }
}

/// Draws a whole top-down 32-bit pixel buffer (`pw`×`ph`) 1:1 at `(dx, dy)` of `hdc`.
pub fn draw_pixels(hdc: HDC, dx: i32, dy: i32, px: &[u32], pw: i32, ph: i32) {
    if pw <= 0 || ph <= 0 || px.len() < (pw * ph) as usize {
        return;
    }
    unsafe {
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader = bitmap_header(pw, ph);
        StretchDIBits(hdc, dx, dy, pw, ph, 0, 0, pw, ph, px.as_ptr() as *const c_void, &bmi, DIB_RGB_COLORS, SRCCOPY);
    }
}

/// Off-screen 32-bit surface selected into a memory DC; draw into it, then `present`.
pub struct BackBuffer {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl BackBuffer {
    pub fn new() -> Self {
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        Self { dc, bmp: null_mut(), old: null_mut(), bits: null_mut(), w: 0, h: 0 }
    }

    pub fn dc(&self) -> HDC {
        self.dc
    }

    pub fn size(&self) -> (i32, i32) {
        (self.w, self.h)
    }

    fn release(&mut self) {
        unsafe {
            if !self.bmp.is_null() {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bmp);
                self.bmp = null_mut();
                self.bits = null_mut();
            }
        }
    }

    /// Gives the surface this size. Returns `true` when it is a new one, with nothing drawn on it.
    pub fn ensure(&mut self, w: i32, h: i32) -> bool {
        let (w, h) = (w.max(1), h.max(1));
        if w == self.w && h == self.h && !self.bmp.is_null() {
            return false;
        }
        self.release();
        let (bmp, bits) = create_dib(w, h);
        if bmp.is_null() || bits.is_null() {
            self.w = 0;
            self.h = 0;
            return true;
        }
        self.bmp = bmp;
        self.bits = bits;
        self.old = unsafe { SelectObject(self.dc, bmp) };
        self.w = w;
        self.h = h;
        true
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        if self.bits.is_null() {
            return Default::default();
        }
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    pub fn canvas(&mut self) -> Canvas<'_> {
        let (w, h) = (self.w, self.h);
        Canvas::new(self.pixels(), w, h)
    }

    /// Copies the area `r` of the buffer to the same position of `hdc`.
    pub fn present(&self, hdc: HDC, r: Rect) {
        unsafe {
            BitBlt(hdc, r.x, r.y, r.w, r.h, self.dc, r.x, r.y, SRCCOPY);
        }
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        self.release();
        unsafe {
            DeleteDC(self.dc);
        }
    }
}
