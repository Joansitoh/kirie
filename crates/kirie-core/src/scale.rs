//! Area-averaging resize: every output pixel is the exact average of the part of the source it
//! covers, so shrunk text stays even at any ratio. Growing repeats pixels.
//!
//! It works in two passes: first whole rows are averaged (plain loops over bytes, which the
//! compiler vectorizes), then the columns of the few rows left. Any part of the result can be
//! made on its own and comes out the same, which lets the editor refresh only what changed.

use std::ops::Range;

use crate::image::Image;
use crate::raster::Rect;

/// Source samples averaged into each output sample along one axis. The weights of an output
/// sample always add up to 256.
struct Axis {
    taps: Vec<(usize, Range<usize>)>,
    weights: Vec<u16>,
}

impl Axis {
    /// Output samples `range` of `src` samples resized to `dst`.
    fn new(src: usize, dst: usize, range: Range<usize>) -> Axis {
        let mut weights = Vec::with_capacity(range.len() * (src / dst + 2));
        let taps = range
            .map(|i| {
                // In units of 1/dst of a source sample.
                let (a, b) = (i * src, (i + 1) * src);
                let (first, start) = (a / dst, weights.len());
                let mut done = 0;
                for s in first..=(b - 1) / dst {
                    let upto = ((b.min((s + 1) * dst) - a) * 256 + src / 2) / src;
                    weights.push((upto - done) as u16);
                    done = upto;
                }
                (first, start..weights.len())
            })
            .collect();
        Axis { taps, weights }
    }

    /// The source samples used.
    fn span(&self) -> Range<usize> {
        match (self.taps.first(), self.taps.last()) {
            (Some(a), Some(b)) => a.0..b.0 + b.1.len(),
            _ => 0..0,
        }
    }
}

fn bytes(px: &[u32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4) }
}

fn bytes_mut(px: &mut [u32]) -> &mut [u8] {
    unsafe { std::slice::from_raw_parts_mut(px.as_mut_ptr() as *mut u8, px.len() * 4) }
}

/// The four channels of a pixel, 16 bits apart.
#[inline]
fn spread(p: u32) -> u64 {
    (p as u64 | ((p as u64) << 24)) & 0x00FF_00FF_00FF_00FF
}

/// Average of `px` with `weights`.
#[inline]
fn average(px: &[u32], weights: &[u16]) -> u32 {
    let sum = px.iter().zip(weights).fold(0x0080_0080_0080_0080, |s, (&p, &k)| s + spread(p) * k as u64);
    let v = (sum >> 8) & 0x00FF_00FF_00FF_00FF;
    (v | (v >> 24)) as u32
}

/// Makes the part `area` of the `w`×`h` picture `src` resized to `tw`×`th`, into the top-left
/// corner of `out`, whose rows are `stride` pixels apart.
pub fn scale_part(
    src: &[u32],
    (w, h): (usize, usize),
    (tw, th): (usize, usize),
    area: Rect,
    out: &mut [u32],
    stride: usize,
) {
    let area = area.intersect(&Rect::new(0, 0, tw as i32, th as i32));
    if area.is_empty() || w == 0 || h == 0 {
        return;
    }
    let cols = Axis::new(w, tw, area.x as usize..area.right() as usize);
    let rows = Axis::new(h, th, area.y as usize..area.bottom() as usize);
    let span = cols.span();
    let mut sums = vec![0u16; span.len() * 4];
    let mut line = vec![0u32; span.len()];
    for ((first, r), dst) in rows.taps.iter().zip(out.chunks_mut(stride)) {
        let row = |i: usize| &src[(first + i) * w + span.start..(first + i) * w + span.end];
        let line: &[u32] = if r.len() == 1 {
            row(0)
        } else {
            // 128 rounds the division by 256 at the end.
            sums.fill(128);
            for (i, &k) in rows.weights[r.clone()].iter().enumerate() {
                for (s, &v) in sums.iter_mut().zip(bytes(row(i))) {
                    *s = s.wrapping_add((v as u16).wrapping_mul(k));
                }
            }
            for (d, &s) in bytes_mut(&mut line).iter_mut().zip(&sums) {
                *d = (s >> 8) as u8;
            }
            &line
        };
        if w == tw {
            dst[..line.len()].copy_from_slice(line);
            continue;
        }
        for (d, (first, r)) in dst.iter_mut().zip(&cols.taps) {
            *d = average(&line[first - span.start..], &cols.weights[r.clone()]);
        }
    }
}

/// `img` resized to `tw`×`th`.
pub fn resize(img: &Image, tw: u32, th: u32) -> Image {
    if (tw, th) == (img.width, img.height) {
        return img.clone();
    }
    let mut out = Image::new(tw, th);
    let area = out.rect();
    scale_part(
        &img.pixels,
        (img.width as usize, img.height as usize),
        (tw as usize, th as usize),
        area,
        &mut out.pixels,
        tw.max(1) as usize,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::Color;

    fn noise(w: u32, h: u32) -> Image {
        let mut s = 1u32;
        let mut next = || {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            0xFF00_0000 | (s >> 8)
        };
        Image { width: w, height: h, pixels: (0..w * h).map(|_| next()).collect() }
    }

    #[test]
    fn weights_always_add_up() {
        for (src, dst) in [(1, 1), (7, 3), (3, 7), (1920, 1919), (5000, 3), (1366, 1000)] {
            let a = Axis::new(src, dst, 0..dst);
            for (first, r) in &a.taps {
                assert_eq!(a.weights[r.clone()].iter().map(|&w| w as u32).sum::<u32>(), 256);
                assert!(first + r.len() <= src);
            }
        }
    }

    #[test]
    fn averages_match_the_definition() {
        let img = noise(53, 37);
        let (tw, th) = (20, 11);
        let out = resize(&img, tw, th);
        for (tx, ty) in [(0, 0), (7, 5), (19, 10), (13, 2)] {
            for shift in [0, 8, 16] {
                let mut sum = 0.0;
                for y in 0..37 {
                    for x in 0..53 {
                        let part = |i: u32, n: u32, src: u32, dst: u32| {
                            let (a, b) = (i as f64 * src as f64 / dst as f64, (i + 1) as f64 * src as f64 / dst as f64);
                            ((n + 1) as f64).min(b) - (n as f64).max(a)
                        };
                        let k = part(tx, x, 53, tw).max(0.0) * part(ty, y, 37, th).max(0.0);
                        sum += k * ((img.get(x, y) >> shift) & 0xFF) as f64;
                    }
                }
                let want = sum * (tw * th) as f64 / (53.0 * 37.0);
                let got = ((out.get(tx, ty) >> shift) & 0xFF) as f64;
                assert!((want - got).abs() < 4.0, "{want} {got}");
            }
        }
    }

    #[test]
    fn a_part_equals_the_same_part_of_the_whole() {
        let img = noise(101, 67);
        for (tw, th) in [(50, 33), (90, 60), (101, 40), (150, 80)] {
            let whole = resize(&img, tw, th);
            let area = Rect::new(13, 9, 21, 17);
            let mut part = vec![0u32; 30 * 17];
            scale_part(&img.pixels, (101, 67), (tw as usize, th as usize), area, &mut part, 30);
            let want = whole.crop(area);
            for y in 0..17 {
                assert_eq!(part[y * 30..y * 30 + 21], want.pixels[y * 21..(y + 1) * 21]);
            }
        }
    }

    #[test]
    fn flat_colours_and_odd_sizes() {
        let img = Image::filled(1000, 700, Color::hex(0x3366FF));
        for (w, h) in [(1, 1), (3, 700), (999, 2), (1500, 900)] {
            assert!(resize(&img, w, h).pixels.iter().all(|&p| p == 0xFF33_66FF));
        }
        assert!(resize(&Image::default(), 4, 4).pixels.iter().all(|&p| p == 0));
        assert!(resize(&img, 0, 5).is_empty());
        assert_eq!(resize(&img, 1000, 700), img);
    }
}
