//! Text rendering: GDI rasterizes glyphs (grayscale anti-aliasing) into a scratch DIB, which is
//! then used as a coverage mask to blend any colour onto a [`Canvas`]. This keeps text correct
//! on translucent (Mica) surfaces where plain GDI text would lose its alpha.

use std::mem::zeroed;
use std::ptr::null_mut;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateFontIndirectW, DeleteDC, DeleteObject, DrawTextW, GdiFlush, GetTextFaceW, SelectObject,
    SetBkMode, SetTextColor, ANTIALIASED_QUALITY, DEFAULT_CHARSET, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, HBITMAP, HDC, HFONT, HGDIOBJ, LOGFONTW,
    TRANSPARENT,
};

use crate::raster::{scale, Canvas, Color, Rect};
use crate::win::create_dib;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub const NORMAL: i32 = 400;
pub const SEMIBOLD: i32 = 600;
pub const BOLD: i32 = 700;

pub struct TextRenderer {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
    fonts: Vec<(i32, i32, HFONT)>,
    face: [u16; 32],
}

fn face_array(name: &str) -> [u16; 32] {
    let mut a = [0u16; 32];
    for (i, c) in name.encode_utf16().take(31).enumerate() {
        a[i] = c;
    }
    a
}

/// Coverage of dark text, by the coverage GDI gives.
static BOOST: OnceLock<[u8; 256]> = OnceLock::new();

fn boost_table() -> [u8; 256] {
    std::array::from_fn(|i| ((i as f32 / 255.0).powf(0.8) * 255.0) as u8)
}

impl TextRenderer {
    pub fn new() -> Self {
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        let mut t = Self {
            dc,
            bmp: null_mut(),
            old: null_mut(),
            bits: null_mut(),
            w: 0,
            h: 0,
            fonts: Vec::new(),
            face: face_array("Segoe UI Variable Text"),
        };
        // Windows 10 has no "Segoe UI Variable": fall back to classic Segoe UI.
        let f = t.font(14, NORMAL);
        unsafe {
            SelectObject(t.dc, f);
            let mut got = [0u16; 32];
            let n = GetTextFaceW(t.dc, 32, got.as_mut_ptr());
            let got = String::from_utf16_lossy(&got[..(n.max(0) as usize).min(32)]);
            if !got.trim_end_matches('\0').eq_ignore_ascii_case("Segoe UI Variable Text") {
                for (_, _, f) in t.fonts.drain(..) {
                    DeleteObject(f);
                }
                t.face = face_array("Segoe UI");
            }
        }
        t
    }

    fn font(&mut self, size: i32, weight: i32) -> HFONT {
        if let Some(f) = self.fonts.iter().find(|f| f.0 == size && f.1 == weight) {
            return f.2;
        }
        let f = unsafe {
            let mut lf: LOGFONTW = zeroed();
            lf.lfHeight = -size;
            lf.lfWeight = weight;
            lf.lfCharSet = DEFAULT_CHARSET as _;
            lf.lfQuality = ANTIALIASED_QUALITY as _;
            lf.lfFaceName = self.face;
            CreateFontIndirectW(&lf)
        };
        self.fonts.push((size, weight, f));
        f
    }

    fn ensure(&mut self, w: i32, h: i32) {
        if w <= self.w && h <= self.h && !self.bmp.is_null() {
            return;
        }
        let (w, h) = (w.max(self.w).max(64), h.max(self.h).max(16));
        unsafe {
            if !self.bmp.is_null() {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bmp);
            }
            let (bmp, bits) = create_dib(w, h);
            self.bmp = bmp;
            self.bits = bits;
            self.old = SelectObject(self.dc, bmp);
        }
        self.w = w;
        self.h = h;
    }

    /// Size of a single line of text.
    pub fn measure(&mut self, text: &str, size: i32, weight: i32) -> (i32, i32) {
        self.calc(text, size, weight, 0, DT_SINGLELINE | DT_NOPREFIX)
    }

    /// Size of word-wrapped text constrained to `max_w`.
    pub fn measure_wrapped(&mut self, text: &str, size: i32, weight: i32, max_w: i32) -> (i32, i32) {
        self.calc(text, size, weight, max_w, DT_WORDBREAK | DT_NOPREFIX)
    }

    fn calc(&mut self, text: &str, size: i32, weight: i32, max_w: i32, flags: u32) -> (i32, i32) {
        if text.is_empty() {
            return (0, size);
        }
        let f = self.font(size, weight);
        let mut buf: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT { left: 0, top: 0, right: max_w, bottom: 0 };
        unsafe {
            SelectObject(self.dc, f);
            DrawTextW(self.dc, buf.as_mut_ptr(), buf.len() as i32, &mut rc, flags | DT_CALCRECT);
        }
        (rc.right - rc.left, rc.bottom - rc.top)
    }

    /// Draws one line of text vertically centred in `r`, ellipsized if too long.
    pub fn draw(&mut self, c: &mut Canvas, text: &str, r: Rect, size: i32, weight: i32, color: Color, align: Align) {
        let a = match align {
            Align::Left => DT_LEFT,
            Align::Center => DT_CENTER,
            Align::Right => DT_RIGHT,
        };
        self.render(c, text, r, size, weight, color, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | a);
    }

    /// Draws word-wrapped text starting at the top of `r`.
    pub fn draw_wrapped(&mut self, c: &mut Canvas, text: &str, r: Rect, size: i32, weight: i32, color: Color) {
        self.render(c, text, r, size, weight, color, DT_WORDBREAK | DT_LEFT);
    }

    fn render(&mut self, c: &mut Canvas, text: &str, r: Rect, size: i32, weight: i32, color: Color, flags: u32) {
        let vis = r.intersect(&c.clip());
        if vis.is_empty() || text.is_empty() {
            return;
        }
        self.ensure(r.w, r.h);
        if self.bits.is_null() {
            return;
        }
        let stride = self.w as usize;
        let bits = unsafe { std::slice::from_raw_parts_mut(self.bits, stride * self.h as usize) };
        for y in 0..r.h as usize {
            bits[y * stride..y * stride + r.w as usize].fill(0);
        }
        let f = self.font(size, weight);
        let mut buf: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT { left: 0, top: 0, right: r.w, bottom: r.h };
        unsafe {
            SelectObject(self.dc, f);
            SetTextColor(self.dc, 0x00FF_FFFF);
            SetBkMode(self.dc, TRANSPARENT as _);
            DrawTextW(self.dc, buf.as_mut_ptr(), buf.len() as i32, &mut rc, flags | DT_NOPREFIX);
            GdiFlush();
        }
        let src = color.premul();
        // Dark text on light backgrounds looks too thin with linear coverage; boost it a bit.
        let boost = (color.luma() < 0.5).then(|| BOOST.get_or_init(boost_table));
        for y in vis.y..vis.bottom() {
            let row = (y - r.y) as usize * stride;
            for x in vis.x..vis.right() {
                let s = bits[row + (x - r.x) as usize];
                let mut cov = (s >> 8) & 0xFF;
                if cov == 0 {
                    continue;
                }
                if let Some(b) = boost {
                    cov = b[cov as usize] as u32;
                }
                c.blend_px(x, y, scale(src, cov));
            }
        }
    }
}

impl Drop for TextRenderer {
    fn drop(&mut self) {
        unsafe {
            for (_, _, f) in self.fonts.drain(..) {
                DeleteObject(f);
            }
            if !self.bmp.is_null() {
                SelectObject(self.dc, self.old);
                DeleteObject(self.bmp);
            }
            DeleteDC(self.dc);
        }
    }
}
