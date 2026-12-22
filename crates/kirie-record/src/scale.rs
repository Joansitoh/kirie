//! Frame resizing for playback and export.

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

pub use kirie_core::scale::resize;

#[cfg(test)]
mod tests {
    use super::*;
    use kirie_core::{Color, Image};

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
