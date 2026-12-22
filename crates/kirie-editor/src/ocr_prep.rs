//! Image preparation for text recognition, and clean-up of what comes out.
//!
//! The Windows engine is tuned for photos of documents: on screen text (10 to 15 px high, with
//! ClearType fringes) it only does well after a smooth enlargement. Measured on rendered UI text,
//! enlarging 2× with a Lanczos filter instead of repeating pixels cuts wrong characters from
//! about 12 % to 3 %. The engine also skips whole lines now and then; [`missed_text`] finds text
//! that no recognized word covers, so it can be tried again on its own.

use kirie_core::{Image, Rect};

use crate::textsel::RectF;

/// Most pixels handed to the engine (80 MB as BGRA): bigger captures are enlarged less.
const MAX_PIXELS: f64 = 20_000_000.0;
const ENLARGE: f64 = 2.0;

/// Scale factor applied to a `w`×`h` image before recognition: 2× as long as the result stays
/// within [`MAX_PIXELS`] and the engine's `max_dim`, less for huge captures.
pub fn prep_scale(w: u32, h: u32, max_dim: u32) -> f64 {
    let (w, h) = (w.max(1) as f64, h.max(1) as f64);
    let by_dim = max_dim.max(1) as f64 / w.max(h);
    let by_area = (MAX_PIXELS / (w * h)).sqrt().max(1.0);
    ENLARGE.min(by_area).min(by_dim)
}

// --- Resizing ----------------------------------------------------------------------------------

/// Fixed-point precision of the filter weights.
const SHIFT: i32 = 14;

/// Source span and weights of one output pixel.
struct Taps {
    first: usize,
    weights: Vec<i32>,
}

fn lanczos3(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        return 1.0;
    }
    if x.abs() >= 3.0 {
        return 0.0;
    }
    let p = std::f64::consts::PI * x;
    3.0 * p.sin() * (p / 3.0).sin() / (p * p)
}

/// Filter weights that map `src` samples to `dst`; they always add up to one.
fn taps(src: usize, dst: usize) -> Vec<Taps> {
    let ratio = src as f64 / dst as f64;
    let spread = ratio.max(1.0);
    let radius = 3.0 * spread;
    (0..dst)
        .map(|i| {
            let center = (i as f64 + 0.5) * ratio;
            let first = (center - radius).floor().max(0.0) as usize;
            let last = ((center + radius).ceil() as usize).clamp(first + 1, src.max(first + 1));
            let raw: Vec<f64> = (first..last).map(|s| lanczos3((s as f64 + 0.5 - center) / spread)).collect();
            let sum: f64 = raw.iter().sum();
            let one = (1i32 << SHIFT) as f64;
            let mut weights: Vec<i32> = raw.iter().map(|w| (w / sum * one).round() as i32).collect();
            // Rounding must not change the brightness of flat areas.
            let error = (1i32 << SHIFT) - weights.iter().sum::<i32>();
            let mid = weights.len() / 2;
            weights[mid] += error;
            Taps { first, weights }
        })
        .collect()
}

/// Lanczos resize of an opaque image.
pub fn resize_smooth(img: &Image, tw: u32, th: u32) -> Image {
    let (w, h) = (img.width as usize, img.height as usize);
    let (ow, oh) = (tw as usize, th as usize);
    let mut out = Image::new(tw, th);
    if w == 0 || h == 0 || ow == 0 || oh == 0 {
        return out;
    }
    let half = 1i32 << (SHIFT - 1);
    // Columns first, into signed channels: the filter overshoots at sharp edges.
    let cols = taps(w, ow);
    let mut mid = vec![[0i16; 3]; ow * h];
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).min(8);
    let per = h.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (part, dst) in mid.chunks_mut(per * ow).enumerate() {
            let cols = &cols;
            s.spawn(move || {
                for (y, row) in dst.chunks_mut(ow).enumerate() {
                    let y = part * per + y;
                    let src = &img.pixels[y * w..(y + 1) * w];
                    for (d, t) in row.iter_mut().zip(cols) {
                        let mut acc = [half; 3];
                        for (&p, &k) in src[t.first..].iter().zip(&t.weights) {
                            acc[0] += (p & 0xFF) as i32 * k;
                            acc[1] += ((p >> 8) & 0xFF) as i32 * k;
                            acc[2] += ((p >> 16) & 0xFF) as i32 * k;
                        }
                        *d = [(acc[0] >> SHIFT) as i16, (acc[1] >> SHIFT) as i16, (acc[2] >> SHIFT) as i16];
                    }
                }
            });
        }
    });
    let rows = taps(h, oh);
    let per = oh.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (part, dst) in out.pixels.chunks_mut(per * ow).enumerate() {
            let (rows, mid) = (&rows, &mid);
            s.spawn(move || {
                let mut acc = vec![[0i32; 3]; ow];
                for (y, row) in dst.chunks_mut(ow).enumerate() {
                    let t = &rows[part * per + y];
                    acc.fill([half; 3]);
                    for (i, &k) in t.weights.iter().enumerate() {
                        let sy = t.first + i;
                        for (a, p) in acc.iter_mut().zip(&mid[sy * ow..(sy + 1) * ow]) {
                            a[0] += p[0] as i32 * k;
                            a[1] += p[1] as i32 * k;
                            a[2] += p[2] as i32 * k;
                        }
                    }
                    for (d, a) in row.iter_mut().zip(&acc) {
                        let c = |v: i32| (v >> SHIFT).clamp(0, 255) as u32;
                        *d = 0xFF00_0000 | (c(a[2]) << 16) | (c(a[1]) << 8) | c(a[0]);
                    }
                }
            });
        }
    });
    out
}

// --- Text the engine missed --------------------------------------------------------------------

/// Side of the grid cells used to group ink.
const CELL: usize = 4;
/// Luma step between neighbours that counts as ink.
const EDGE: u8 = 28;
/// Heights a line of text can have.
const TEXT_H: std::ops::RangeInclusive<i32> = 6..=64;
/// Most pieces worth a second try (pictures have plenty of edges that are not text).
const MAX_PIECES: usize = 24;

fn luma(p: u32) -> i32 {
    ((((p >> 16) & 0xFF) * 77 + ((p >> 8) & 0xFF) * 150 + (p & 0xFF) * 29) >> 8) as i32
}

/// Areas of an opaque image that look like a line of text but are not covered by any of the
/// recognized `words`, widest first.
pub fn missed_text(img: &Image, words: &[RectF]) -> Vec<Rect> {
    let (w, h) = (img.width as usize, img.height as usize);
    if w < 2 || h < 2 {
        return Vec::new();
    }
    // Ink: sharp luma steps outside the known words.
    let mut ink = vec![false; w * h];
    let lum: Vec<u8> = img.pixels.iter().map(|&p| luma(p) as u8).collect();
    let step = |a: u8, b: u8| a.abs_diff(b) > EDGE;
    for (y, (out, row)) in ink.chunks_exact_mut(w).zip(lum.chunks_exact(w)).enumerate() {
        for ((o, a), b) in out.iter_mut().zip(row).zip(&row[1..]) {
            *o = step(*a, *b);
        }
        if let Some(below) = lum.get((y + 1) * w..(y + 2) * w) {
            for ((o, a), b) in out.iter_mut().zip(row).zip(below) {
                *o |= step(*a, *b);
            }
        }
    }
    let bounds = img.rect();
    for r in words {
        let r = r.outer(2.0).intersect(&bounds);
        for y in r.y..r.bottom() {
            let a = y as usize * w;
            ink[a + r.x as usize..a + r.right() as usize].fill(false);
        }
    }
    let (gw, gh) = (w.div_ceil(CELL), h.div_ceil(CELL));
    let mut on = vec![false; gw * gh];
    for (y, row) in ink.chunks_exact(w).enumerate() {
        for (cell, dots) in on[y / CELL * gw..].iter_mut().zip(row.chunks(CELL)) {
            *cell |= dots.contains(&true);
        }
    }
    // Letters and words of a line are up to three cells apart.
    for row in on.chunks_mut(gw) {
        let mut last: Option<usize> = None;
        for x in 0..gw {
            if row[x] {
                if let Some(l) = last.filter(|l| x - l <= 4) {
                    row[l..x].fill(true);
                }
                last = Some(x);
            }
        }
    }
    let mut boxes = Vec::new();
    let mut stack = Vec::new();
    for start in 0..on.len() {
        if !on[start] {
            continue;
        }
        on[start] = false;
        stack.push(start);
        let (mut x0, mut y0, mut x1, mut y1) = (gw, gh, 0, 0);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % gw, i / gw);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            let near = [
                (x > 0).then(|| i.wrapping_sub(1)),
                (x + 1 < gw).then_some(i + 1),
                (y > 0).then(|| i.wrapping_sub(gw)),
                (y + 1 < gh).then_some(i + gw),
            ];
            for n in near.into_iter().flatten() {
                if on[n] {
                    on[n] = false;
                    stack.push(n);
                }
            }
        }
        // From cells to the exact ink.
        let cells =
            Rect::from_ltrb((x0 * CELL) as i32, (y0 * CELL) as i32, ((x1 + 1) * CELL) as i32, ((y1 + 1) * CELL) as i32)
                .intersect(&bounds);
        if let Some(b) = ink_bounds(&ink, w, cells) {
            if b.h <= *TEXT_H.end() {
                boxes.push(b);
            }
        }
    }
    let mut lines = join_pieces(boxes);
    lines.retain(|b| TEXT_H.contains(&b.h) && b.w >= b.h);
    lines.sort_by_key(|b| std::cmp::Reverse(b.w));
    lines.truncate(MAX_PIECES);
    lines
}

/// Smallest box around the ink inside `r`.
fn ink_bounds(ink: &[bool], w: usize, r: Rect) -> Option<Rect> {
    let mut out: Option<Rect> = None;
    for y in r.y..r.bottom() {
        let row = &ink[y as usize * w + r.x as usize..y as usize * w + r.right() as usize];
        let (Some(a), Some(b)) = (row.iter().position(|v| *v), row.iter().rposition(|v| *v)) else { continue };
        let line = Rect::from_ltrb(r.x + a as i32, y, r.x + b as i32 + 2, y + 2);
        out = Some(out.map(|o| o.union(&line)).unwrap_or(line));
    }
    out
}

/// Joins boxes that belong to the same line: at the same height and close to each other.
fn join_pieces(mut boxes: Vec<Rect>) -> Vec<Rect> {
    // Left to right, so every line grows from its first letter.
    boxes.sort_by_key(|b| b.x);
    // Pictures full of edges are not worth a quadratic search.
    boxes.truncate(2000);
    let mut out: Vec<Rect> = Vec::new();
    for b in boxes {
        let same_line = |a: &Rect| {
            let h = a.h.max(b.h);
            ((a.y + a.bottom()) - (b.y + b.bottom())).abs() < h && b.x - a.right() < h * 3 / 2
        };
        match out.iter_mut().find(|a| same_line(a)) {
            Some(a) => *a = a.union(&b),
            None => out.push(b),
        }
    }
    out
}

/// Margin around a piece handed to the engine on its own, in image pixels.
pub const PIECE_MARGIN: i32 = 12;
/// Surroundings kept around a piece.
const PIECE_KEEP: i32 = 3;

/// The part of `img` around `piece` with a plain margin (text touching the edge of the image is
/// recognized badly). Returns the image and the position of its top-left corner in `img`.
pub fn cut_piece(img: &Image, piece: Rect) -> (Image, (i32, i32)) {
    let src = piece.inflate(PIECE_KEEP).intersect(&img.rect());
    let part = img.crop(src);
    let (w, h) = (part.width as usize, part.height as usize);
    // Background: the median of the first and last rows, channel by channel.
    let edge: Vec<u32> =
        part.pixels.iter().take(w).chain(part.pixels.iter().skip(w * h.saturating_sub(1))).copied().collect();
    let median = |shift: u32| {
        let mut v: Vec<u32> = edge.iter().map(|p| (p >> shift) & 0xFF).collect();
        v.sort_unstable();
        v.get(v.len() / 2).copied().unwrap_or(0xFF)
    };
    let bg = 0xFF00_0000 | (median(16) << 16) | (median(8) << 8) | median(0);
    let m = PIECE_MARGIN as usize;
    let mut out = Image::new((w + 2 * m) as u32, (h + 2 * m) as u32);
    out.pixels.fill(bg);
    let ow = out.width as usize;
    for y in 0..h {
        let d = (y + m) * ow + m;
        out.pixels[d..d + w].copy_from_slice(&part.pixels[y * w..(y + 1) * w]);
    }
    (out, (src.x - PIECE_MARGIN, src.y - PIECE_MARGIN))
}

/// `true` when text found on a second try is worth keeping (icons come out as stray signs).
pub fn is_plausible(text: &str) -> bool {
    let signs = text.chars().filter(|c| !c.is_whitespace()).count();
    let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
    letters >= 2 && letters * 2 >= signs
}

// --- Clean-up ----------------------------------------------------------------------------------

/// Undoes confusions the engine makes with screen fonts, only where the right reading is clear:
/// `EI` → `El`, `totaI` → `total`, `aplicadón` → `aplicación`, `1O0` → `100`.
pub fn tidy(word: &str) -> String {
    let mut c: Vec<char> = word.chars().collect();
    let n = c.len();
    let letter = |c: &[char], i: usize| c.get(i).map(|c| c.is_alphabetic()).unwrap_or(false);
    let digit = |c: &[char], i: usize| c.get(i).map(|c| c.is_ascii_digit()).unwrap_or(false);
    for i in 0..n {
        // A capital I closing a lower-case word, or the article "El".
        if c[i] == 'I' && i > 0 && !letter(&c, i + 1) && !digit(&c, i + 1) {
            let article = c[i - 1] == 'E' && !(i > 1 && letter(&c, i - 2));
            if article || c[i - 1].is_lowercase() {
                c[i] = 'l';
            }
        }
        // Letters between two digits.
        if i > 0 && digit(&c, i - 1) {
            let next = if matches!(c.get(i + 1), Some('.' | ',' | ':')) { i + 2 } else { i + 1 };
            // `1O0`, `1OO5`: look past a run of the same letter.
            let run = (i..n).take_while(|&j| c[j] == c[i]).count();
            if digit(&c, next) || digit(&c, i + run) {
                match c[i] {
                    'O' | 'o' => c[i] = '0',
                    'I' | 'l' => c[i] = '1',
                    _ => {}
                }
            }
        }
    }
    let mut out: String = c.into_iter().collect();
    // "ci" read as "d": Spanish has many words in -ación and hardly any in -adón.
    if n >= 6 && out.ends_with("adón") {
        out.truncate(out.len() - "dón".len());
        out.push_str("ción");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirie_core::Color;

    #[test]
    fn scale_limits() {
        assert_eq!(prep_scale(800, 600, 10000), 2.0);
        assert_eq!(prep_scale(1920, 1080, 10000), 2.0);
        let k = prep_scale(3840, 2160, 10000);
        assert!(k > 1.5 && k < 1.6);
        assert_eq!(prep_scale(8000, 8000, 10000), 1.0);
        assert!((prep_scale(20000, 1000, 10000) - 0.5).abs() < 1e-9);
        assert!(prep_scale(0, 0, 0) > 0.0);
    }

    #[test]
    fn resize_keeps_flat_colours_and_edges() {
        let mut img = Image::filled(20, 10, Color::hex(0x336699));
        let big = resize_smooth(&img, 40, 20);
        assert_eq!((big.width, big.height), (40, 20));
        assert!(big.pixels.iter().all(|&p| p == 0xFF33_6699));
        // Left half black: both sides keep their colour away from the edge.
        for y in 0..10usize {
            img.pixels[y * 20..y * 20 + 10].fill(0xFF00_0000);
        }
        let big = resize_smooth(&img, 40, 20);
        assert_eq!(big.get(2, 10), 0xFF00_0000);
        assert_eq!(big.get(37, 10), 0xFF33_6699);
        let small = resize_smooth(&img, 10, 5);
        assert_eq!((small.width, small.height), (10, 5));
        assert_eq!(small.get(0, 2), 0xFF00_0000);
    }

    /// Fake text: vertical bars two pixels wide, every five pixels.
    fn bars(img: &mut Image, r: Rect) {
        for y in r.y..r.bottom() {
            for x in (r.x..r.right()).filter(|x| (x - r.x) % 5 < 2) {
                let i = (y as u32 * img.width + x as u32) as usize;
                img.pixels[i] = 0xFF00_0000;
            }
        }
    }

    #[test]
    fn finds_only_uncovered_lines() {
        let mut img = Image::filled(200, 120, Color::WHITE);
        bars(&mut img, Rect::new(10, 10, 90, 12));
        bars(&mut img, Rect::new(10, 50, 60, 12));
        // Too tall to be text.
        bars(&mut img, Rect::new(150, 10, 40, 100));
        let both = missed_text(&img, &[]);
        assert_eq!(both.len(), 2);
        assert!(both[0].w > both[1].w);
        let one = missed_text(&img, &[RectF::new(10.0, 10.0, 90.0, 12.0)]);
        assert_eq!(one.len(), 1);
        assert!(one[0].contains(12, 55) && one[0].contains(60, 55));
        assert!(one[0].h <= 16);
        assert!(missed_text(&Image::filled(50, 50, Color::WHITE), &[]).is_empty());
    }

    #[test]
    fn pieces_get_a_margin() {
        let mut img = Image::filled(100, 40, Color::hex(0x202020));
        bars(&mut img, Rect::new(0, 10, 50, 12));
        let (p, (x, y)) = cut_piece(&img, Rect::new(0, 10, 50, 12));
        assert_eq!((x, y), (-PIECE_MARGIN, 10 - PIECE_KEEP - PIECE_MARGIN));
        assert_eq!(p.get(0, 0), 0xFF20_2020);
        assert_eq!((p.width, p.height), (53 + 24, 18 + 24));
    }

    #[test]
    fn plausible_text() {
        assert!(is_plausible("Sí") && is_plausible("IVA 21%"));
        assert!(!is_plausible("0\"") && !is_plausible("—") && !is_plausible("a...;;"));
    }

    #[test]
    fn clear_confusions_are_fixed() {
        assert_eq!(tidy("EI"), "El");
        assert_eq!(tidy("(EI"), "(El");
        assert_eq!(tidy("totaI"), "total");
        assert_eq!(tidy("totaI:"), "total:");
        assert_eq!(tidy("aplicadón"), "aplicación");
        assert_eq!(tidy("1O0"), "100");
        assert_eq!(tidy("1OO5"), "1005");
        assert_eq!(tidy("1l,5"), "11,5");
    }

    #[test]
    fn everything_else_is_left_alone() {
        for w in ["userId", "I", "II", "III", "AEI", "perdón", "cordón", "5l", "10O", "O2", "Info", "getItem"] {
            assert_eq!(tidy(w), w);
        }
    }
}
