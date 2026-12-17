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
        self.pixels.iter().any(|p| p >> 24 != 255)
    }

    /// Composites the image over an opaque background colour.
    pub fn flatten(&self, bg: Color) -> Image {
        let b = bg.with_alpha(255).premul();
        Image {
            width: self.width,
            height: self.height,
            pixels: self.pixels.iter().map(|&p| over(b, p)).collect(),
        }
    }

    /// Straight-alpha RGBA bytes.
    pub fn to_rgba8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for &p in &self.pixels {
            let a = p >> 24;
            let (mut r, mut g, mut b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
            if a != 255 && a != 0 {
                r = (r * 255 + a / 2) / a;
                g = (g * 255 + a / 2) / a;
                b = (b * 255 + a / 2) / a;
            }
            out.extend_from_slice(&[r.min(255) as u8, g.min(255) as u8, b.min(255) as u8, a as u8]);
        }
        out
    }

    /// RGB bytes after compositing over `bg`.
    pub fn to_rgb8(&self, bg: Color) -> Vec<u8> {
        let b = bg.with_alpha(255).premul();
        let mut out = Vec::with_capacity(self.pixels.len() * 3);
        for &p in &self.pixels {
            let q = over(b, p);
            out.extend_from_slice(&[(q >> 16) as u8, (q >> 8) as u8, q as u8]);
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
        let fx = self.width as f32 / tw as f32;
        let fy = self.height as f32 / th as f32;
        for ty in 0..th {
            let y0 = (ty as f32 * fy) as u32;
            let y1 = (((ty + 1) as f32 * fy).ceil() as u32).clamp(y0 + 1, self.height);
            for tx in 0..tw {
                let x0 = (tx as f32 * fx) as u32;
                let x1 = (((tx + 1) as f32 * fx).ceil() as u32).clamp(x0 + 1, self.width);
                let (mut a, mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let p = self.get(x, y);
                        a += p >> 24;
                        r += (p >> 16) & 0xFF;
                        g += (p >> 8) & 0xFF;
                        b += p & 0xFF;
                        n += 1;
                    }
                }
                let n = n.max(1);
                out.pixels[(ty * tw + tx) as usize] =
                    ((a / n) << 24) | ((r / n) << 16) | ((g / n) << 8) | (b / n);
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
        let (w, h) = (self.width, self.height);
        for y in 0..h {
            for x in 0..w {
                if x < t || y < t || x >= w - t || y >= h - t {
                    let i = (y * w + x) as usize;
                    // Only paint visible pixels so freeform snips keep their shape.
                    if out.pixels[i] >> 24 != 0 {
                        out.pixels[i] = c;
                    }
                }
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
    fn thumbnail_fits() {
        let img = Image::filled(400, 200, Color::BLACK);
        let t = img.thumbnail(100, 100);
        assert_eq!((t.width, t.height), (100, 50));
    }
}
