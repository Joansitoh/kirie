//! In-memory bitmap used everywhere in Kirie.

use crate::raster::{over, Color, Rect};

/// Premultiplied BGRA bitmap (`0xAARRGGBB` per pixel, top-down rows).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Image {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, pixels: vec![0; (width as usize) * (height as usize)] }
    }

    pub fn filled(width: u32, height: u32, color: Color) -> Self {
        Self { width, height, pixels: vec![color.premul(); (width as usize) * (height as usize)] }
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn rect(&self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> u32 {
        self.pixels[(y * self.width + x) as usize]
    }

    /// Copies the sub-rectangle `r` (clamped to the image).
    pub fn crop(&self, r: Rect) -> Image {
        let r = r.intersect(&self.rect());
        if r.is_empty() {
            return Image::default();
        }
        let mut out = Image::new(r.w as u32, r.h as u32);
        for y in 0..r.h {
            let si = ((r.y + y) as usize) * self.width as usize + r.x as usize;
            let di = (y as usize) * r.w as usize;
            out.pixels[di..di + r.w as usize].copy_from_slice(&self.pixels[si..si + r.w as usize]);
        }
        out
    }

    pub fn has_transparency(&self) -> bool {
        // ANDing a block of pixels keeps the loop free of branches, so it vectorizes.
        self.pixels.chunks(4096).any(|c| c.iter().fold(u32::MAX, |a, p| a & p) >> 24 != 255)
    }

    /// Composites the image over an opaque background colour.
    pub fn flatten(&self, bg: Color) -> Image {
        let b = bg.with_alpha(255).premul();
        Image { width: self.width, height: self.height, pixels: self.pixels.iter().map(|&p| over(b, p)).collect() }
    }

    /// Straight-alpha RGBA bytes.
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.pixels.len() * 4];
        for (d, &p) in out.chunks_exact_mut(4).zip(&self.pixels) {
            let a = p >> 24;
            let (mut r, mut g, mut b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
            if a != 255 && a != 0 {
                r = (r * 255 + a / 2) / a;
                g = (g * 255 + a / 2) / a;
                b = (b * 255 + a / 2) / a;
            }
            d[0] = r.min(255) as u8;
            d[1] = g.min(255) as u8;
            d[2] = b.min(255) as u8;
            d[3] = a as u8;
        }
        out
    }

    /// RGB bytes after compositing over `bg`.
    pub fn to_rgb8(&self, bg: Color) -> Vec<u8> {
        let b = bg.with_alpha(255).premul();
        let mut out = vec![0u8; self.pixels.len() * 3];
        for (d, &p) in out.chunks_exact_mut(3).zip(&self.pixels) {
            let q = over(b, p);
            d[0] = (q >> 16) as u8;
            d[1] = (q >> 8) as u8;
            d[2] = q as u8;
        }
        out
    }

    /// Builds an image from straight-alpha RGBA bytes.
    pub fn from_rgba8(width: u32, height: u32, rgba: &[u8]) -> Image {
        let mut img = Image::new(width, height);
        for (dst, s) in img.pixels.iter_mut().zip(rgba.chunks_exact(4)) {
            *dst = Color::argb(s[3], s[0], s[1], s[2]).premul();
        }
        img
    }

    /// Builds an opaque image from RGB bytes.
    pub fn from_rgb8(width: u32, height: u32, rgb: &[u8]) -> Image {
        let mut img = Image::new(width, height);
        for (dst, s) in img.pixels.iter_mut().zip(rgb.chunks_exact(3)) {
            *dst = Color::rgb(s[0], s[1], s[2]).0;
        }
        img
    }

    /// Box-filtered downscale that fits inside `max_w` x `max_h` (never upscales).
    pub fn thumbnail(&self, max_w: u32, max_h: u32) -> Image {
        if self.is_empty() {
            return Image::default();
        }
        let s = (max_w as f32 / self.width as f32).min(max_h as f32 / self.height as f32).min(1.0);
        let tw = ((self.width as f32 * s).round() as u32).max(1);
        let th = ((self.height as f32 * s).round() as u32).max(1);
        self.resize_box(tw, th)
    }

    /// Area-average resize (good quality for downscaling).
    pub fn resize_box(&self, tw: u32, th: u32) -> Image {
        let mut out = Image::new(tw, th);
        if self.is_empty() || out.is_empty() {
            return out;
        }
        let fx = self.width as f32 / tw as f32;
        let fy = self.height as f32 / th as f32;
        // Source span of output pixel `i`, along either axis.
        let span = |i: u32, f: f32, len: u32| -> (usize, usize) {
            let a = ((i as f32 * f) as u32).min(len - 1);
            let b = (((i + 1) as f32 * f).ceil() as u32).clamp(a + 1, len);
            (a as usize, b as usize)
        };
        let cols: Vec<(usize, usize)> = (0..tw).map(|x| span(x, fx, self.width)).collect();
        let w = self.width as usize;
        for (ty, dst) in out.pixels.chunks_exact_mut(tw as usize).enumerate() {
            let (y0, y1) = span(ty as u32, fy, self.height);
            for (d, &(x0, x1)) in dst.iter_mut().zip(&cols) {
                let (mut a, mut r, mut g, mut b) = (0u32, 0u32, 0u32, 0u32);
                for y in y0..y1 {
                    for &p in &self.pixels[y * w + x0..y * w + x1] {
                        a += p >> 24;
                        r += (p >> 16) & 0xFF;
                        g += (p >> 8) & 0xFF;
                        b += p & 0xFF;
                    }
                }
                let n = ((y1 - y0) * (x1 - x0)) as u32;
                *d = ((a / n) << 24) | ((r / n) << 16) | ((g / n) << 8) | (b / n);
            }
        }
        out
    }

    /// Draws a solid border of `thickness` pixels along the inside edge of the image.
    pub fn with_border(&self, thickness: u32, color: Color) -> Image {
        let mut out = self.clone();
        let t = thickness.min(self.width / 2).min(self.height / 2);
        if t == 0 {
            return out;
        }
        let c = color.with_alpha(255).premul();
        // Only visible pixels are painted, so freeform snips keep their shape.
        let paint = |px: &mut [u32]| px.iter_mut().filter(|p| **p >> 24 != 0).for_each(|p| *p = c);
        let (w, h, t) = (self.width as usize, self.height as usize, t as usize);
        for (y, row) in out.pixels.chunks_exact_mut(w).enumerate() {
            if y < t || y >= h - t {
                paint(row);
            } else {
                paint(&mut row[..t]);
                paint(&mut row[w - t..]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_clamps() {
        let img = Image::filled(4, 4, Color::WHITE);
        let c = img.crop(Rect::new(2, 2, 10, 10));
        assert_eq!((c.width, c.height), (2, 2));
    }

    #[test]
    fn rgba_roundtrip_opaque() {
        let img = Image::filled(2, 1, Color::hex(0x336699));
        let back = Image::from_rgba8(2, 1, &img.to_rgba8());
        assert_eq!(img, back);
    }

    #[test]
    fn transparency_is_found_anywhere() {
        let mut img = Image::filled(100, 100, Color::WHITE);
        assert!(!img.has_transparency());
        img.pixels[9_999] = 0xFE00_0000;
        assert!(img.has_transparency());
        assert!(!Image::default().has_transparency());
    }

    #[test]
    fn byte_exports() {
        let mut img = Image::filled(2, 1, Color::hex(0x336699));
        img.pixels[1] = 0x8040_0000; // half-transparent red, premultiplied
        assert_eq!(img.to_rgba8(), [0x33, 0x66, 0x99, 255, 128, 0, 0, 128]);
        assert_eq!(img.to_rgb8(Color::BLACK), [0x33, 0x66, 0x99, 64, 0, 0]);
    }

    #[test]
    fn border_only_touches_the_edge() {
        let mut img = Image::filled(5, 5, Color::WHITE);
        img.pixels[0] = 0;
        let out = img.with_border(1, Color::BLACK);
        assert_eq!(out.pixels[0], 0, "cut-out pixels stay transparent");
        assert_eq!(out.pixels.iter().filter(|p| **p == 0xFF00_0000).count(), 15);
        assert_eq!(out.get(1, 1), 0xFFFF_FFFF);
        assert_eq!(out.get(4, 2), 0xFF00_0000);
    }

    #[test]
    fn box_resize_averages() {
        let mut img = Image::filled(4, 2, Color::BLACK);
        for i in [0, 1, 4, 5] {
            img.pixels[i] = 0xFFFF_FFFF;
        }
        assert_eq!(img.resize_box(2, 1).pixels, [0xFFFF_FFFF, 0xFF00_0000]);
        assert_eq!(img.resize_box(8, 4).get(3, 3), 0xFFFF_FFFF);
        assert!(Image::default().resize_box(3, 3).pixels.iter().all(|p| *p == 0));
    }

    #[test]
    fn thumbnail_fits() {
        let img = Image::filled(400, 200, Color::BLACK);
        let t = img.thumbnail(100, 100);
        assert_eq!((t.width, t.height), (100, 50));
    }
}
