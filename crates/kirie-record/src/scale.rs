//! Frame resizing for playback and export.

use kirie_core::Image;

/// Largest size with the same aspect ratio as `w`×`h` that fits in `max_w`×`max_h`, never
/// larger than the original. With `even`, both sides are rounded down to even numbers (what
/// the H.264 encoder needs).
pub fn fit_size(w: u32, h: u32, max_w: u32, max_h: u32, even: bool) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0);
    }
    let k = (max_w as f64 / w as f64).min(max_h as f64 / h as f64).min(1.0);
    let mut ow = ((w as f64 * k).round() as u32).max(1);
    let mut oh = ((h as f64 * k).round() as u32).max(1);
    if even {
        ow = (ow & !1).max(2);
        oh = (oh & !1).max(2);
    }
    (ow, oh)
}

/// Area-averaging resize (shrinks cleanly; when growing it repeats pixels). Returns a copy when
/// the size is unchanged.
pub fn resize(img: &Image, ow: u32, oh: u32) -> Image {
    let (w, h) = (img.width as usize, img.height as usize);
    let (ow_, oh_) = (ow as usize, oh as usize);
    if w == 0 || h == 0 || ow_ == 0 || oh_ == 0 {
        return Image::new(ow, oh);
    }
    if (w, h) == (ow_, oh_) {
        return img.clone();
    }
    // Source column span of each output column.
    let cols: Vec<(usize, usize)> = (0..ow_)
        .map(|x| {
            let a = x * w / ow_;
            let b = ((x + 1) * w / ow_).max(a + 1).min(w);
            (a, b)
        })
        .collect();
    let mut out = Image::new(ow, oh);
    let mut acc = vec![[0u32; 4]; ow_];
    for y in 0..oh_ {
        let y0 = y * h / oh_;
        let y1 = ((y + 1) * h / oh_).max(y0 + 1).min(h);
        for a in acc.iter_mut() {
            *a = [0; 4];
        }
        for sy in y0..y1 {
            let row = &img.pixels[sy * w..(sy + 1) * w];
            for (x, &(a, b)) in cols.iter().enumerate() {
                let s = &mut acc[x];
                for &p in &row[a..b] {
                    s[0] += p & 0xFF;
                    s[1] += (p >> 8) & 0xFF;
                    s[2] += (p >> 16) & 0xFF;
                    s[3] += p >> 24;
                }
            }
        }
        let rows = (y1 - y0) as u32;
        let dst = &mut out.pixels[y * ow_..(y + 1) * ow_];
        for (x, &(a, b)) in cols.iter().enumerate() {
            let n = rows * (b - a) as u32;
            let s = acc[x];
            let half = n / 2;
            dst[x] = (((s[3] + half) / n) << 24)
                | (((s[2] + half) / n) << 16)
                | (((s[1] + half) / n) << 8)
                | ((s[0] + half) / n);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirie_core::raster::Color;

    #[test]
    fn fit_keeps_aspect_and_never_grows() {
        assert_eq!(fit_size(1920, 1080, 800, 800, false), (800, 450));
        assert_eq!(fit_size(400, 300, 800, 800, false), (400, 300));
        assert_eq!(fit_size(1001, 601, 500, 500, true), (500, 300));
    }

    #[test]
    fn resize_averages() {
        let mut img = Image::filled(2, 2, Color::hex(0x000000));
        img.pixels[0] = 0xFFFF_FFFF;
        img.pixels[3] = 0xFFFF_FFFF;
        let small = resize(&img, 1, 1);
        assert_eq!(small.pixels[0], 0xFF80_8080);
        let same = resize(&img, 2, 2);
        assert_eq!(same, img);
    }
}
