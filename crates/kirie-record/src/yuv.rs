//! Conversion between Kirie's pixels and NV12, the format video codecs work in.
//!
//! Media Foundation would do it by itself, but its converters are slow (most of the cost of
//! playing a video) and the one in front of the encoder also repeats frames to fill every gap,
//! so a still screen costs as much as a moving one.

/// How colours are split into brightness and colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matrix {
    Bt601,
    Bt709,
}

impl Matrix {
    /// What players assume for a video that does not say.
    pub fn for_height(h: u32) -> Matrix {
        if h > 576 {
            Matrix::Bt709
        } else {
            Matrix::Bt601
        }
    }
}

/// Weights of red, green and blue in 1/256, for the limited range (16 to 235).
struct Weights {
    y: [i32; 3],
    u: [i32; 3],
    v: [i32; 3],
}

const BT601: Weights = Weights { y: [66, 129, 25], u: [-38, -74, 112], v: [112, -94, -18] };
const BT709: Weights = Weights { y: [47, 157, 16], u: [-26, -86, 112], v: [112, -102, -10] };

#[inline(always)]
fn weigh(k: [i32; 3], r: i32, g: i32, b: i32) -> i32 {
    (k[0] * r + k[1] * g + k[2] * b + 128) >> 8
}

/// Brightness of one row.
#[inline(always)]
fn luma(src: &[u32], out: &mut [u8], k: &Weights) {
    for (d, &p) in out.iter_mut().zip(src) {
        let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
        *d = (16 + weigh(k.y, r as i32, g as i32, b as i32)) as u8;
    }
}

/// Colour of two rows: one value for every 2×2 pixels.
#[inline(always)]
fn chroma(a: &[u32], b: &[u32], out: &mut [u8], k: &Weights) {
    for ((d, a), b) in out.chunks_exact_mut(2).zip(a.chunks_exact(2)).zip(b.chunks_exact(2)) {
        // Red and blue are added up side by side.
        let rb = [a[0], a[1], b[0], b[1]].iter().fold(0x0002_0002, |s, p| s + (p & 0x00FF_00FF));
        let g = [a[0], a[1], b[0], b[1]].iter().fold(2, |s, p| s + ((p >> 8) & 0xFF));
        let (r, g, b) = ((rb >> 18) as i32, (g >> 2) as i32, ((rb & 0xFFFF) >> 2) as i32);
        d[0] = (128 + weigh(k.u, r, g, b)) as u8;
        d[1] = (128 + weigh(k.v, r, g, b)) as u8;
    }
}

#[inline(always)]
fn encode(src: &[u32], w: usize, h: usize, k: &Weights, out: &mut [u8]) {
    let (ys, uvs) = out.split_at_mut(w * h);
    for ((rows, y), uv) in src.chunks_exact(2 * w).zip(ys.chunks_exact_mut(2 * w)).zip(uvs.chunks_exact_mut(w)) {
        luma(rows, y, k);
        chroma(&rows[..w], &rows[w..], uv, k);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn encode_avx2(src: &[u32], w: usize, h: usize, k: &Weights, out: &mut [u8]) {
    encode(src, w, h, k, out)
}

/// Bytes of a `w`×`h` NV12 frame.
pub fn nv12_len(w: u32, h: u32) -> usize {
    w as usize * h as usize * 3 / 2
}

/// Converts top-down rows of opaque pixels. Both sides must be even.
pub fn to_nv12(src: &[u32], w: u32, h: u32, matrix: Matrix, out: &mut [u8]) {
    let (w, h) = (w as usize, h as usize);
    assert!(w > 0 && w % 2 == 0 && h % 2 == 0 && src.len() >= w * h && out.len() >= w * h * 3 / 2);
    let k = if matrix == Matrix::Bt709 { &BT709 } else { &BT601 };
    let src = &src[..w * h];
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        // Safety: the processor has just said that it can.
        unsafe { encode_avx2(src, w, h, k, out) };
        return;
    }
    encode(src, w, h, k, out)
}

/// A decoded frame: rows of brightness and, for every two of them, one of colour.
pub struct Nv12<'a> {
    pub luma: &'a [u8],
    pub chroma: &'a [u8],
    /// Bytes from one row to the next, in both.
    pub pitch: usize,
}

const SHIFT: i32 = 13;

/// Factors of the way back, in 1/8192.
struct Factors {
    black: i32,
    y: i32,
    rv: i32,
    gu: i32,
    gv: i32,
    bu: i32,
}

impl Factors {
    fn new(matrix: Matrix, full_range: bool) -> Factors {
        let (kr, kb) = if matrix == Matrix::Bt709 { (0.2126, 0.0722) } else { (0.299, 0.114) };
        let (black, ys, cs) = if full_range { (0, 1.0, 1.0) } else { (16, 255.0 / 219.0, 255.0 / 224.0) };
        let kg = 1.0 - kr - kb;
        let fix = |v: f64| (v * (1 << SHIFT) as f64).round() as i32;
        Factors {
            black,
            y: fix(ys),
            rv: fix(2.0 * (1.0 - kr) * cs),
            gu: fix(-2.0 * (1.0 - kb) * kb / kg * cs),
            gv: fix(-2.0 * (1.0 - kr) * kr / kg * cs),
            bu: fix(2.0 * (1.0 - kb) * cs),
        }
    }
}

#[inline(always)]
fn decode(src: &Nv12, w: usize, f: &Factors, out: &mut [u32]) {
    // What the colour adds to each channel, for every column of a pair of rows.
    let mut add = [vec![0i32; w + 1], vec![0i32; w + 1], vec![0i32; w + 1]];
    let [red, green, blue] = &mut add;
    for (y, dst) in out.chunks_exact_mut(w).enumerate() {
        if y % 2 == 0 {
            let row = &src.chroma[y / 2 * src.pitch..][..w.div_ceil(2) * 2];
            let pairs = red.chunks_exact_mut(2).zip(green.chunks_exact_mut(2)).zip(blue.chunks_exact_mut(2));
            for (((r, g), b), c) in pairs.zip(row.chunks_exact(2)) {
                let (u, v) = (c[0] as i32 - 128, c[1] as i32 - 128);
                r.fill(f.rv * v);
                g.fill(f.gu * u + f.gv * v);
                b.fill(f.bu * u);
            }
        }
        let row = &src.luma[y * src.pitch..][..w];
        for ((((d, &l), &r), &g), &b) in dst.iter_mut().zip(row).zip(&*red).zip(&*green).zip(&*blue) {
            let l = (l as i32 - f.black) * f.y + (1 << (SHIFT - 1));
            let c = |v: i32| (v >> SHIFT).clamp(0, 255) as u32;
            *d = 0xFF00_0000 | (c(l + r) << 16) | (c(l + g) << 8) | c(l + b);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn decode_avx2(src: &Nv12, w: usize, f: &Factors, out: &mut [u32]) {
    decode(src, w, f, out)
}

/// Converts the top-left `w` columns of a frame into opaque pixels, as many rows as fit in
/// `out`. Panics when `src` is too short.
pub fn from_nv12(src: &Nv12, w: u32, matrix: Matrix, full_range: bool, out: &mut [u32]) {
    let (w, f) = (w as usize, Factors::new(matrix, full_range));
    if w == 0 {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        // Safety: the processor has just said that it can.
        unsafe { decode_avx2(src, w, &f, out) };
        return;
    }
    decode(src, w, &f, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: [u32; 8] = [
        0xFFFF_0000,
        0xFF00_FF00,
        0xFF00_00FF,
        0xFFFF_FFFF,
        0xFF00_0000,
        0xFF80_8080,
        0xFF00_78D7,
        0xFFE8_1124,
    ];

    #[test]
    fn known_values() {
        let mut out = [0u8; 6];
        for (color, matrix, want) in [
            (0xFFFF_FFFFu32, Matrix::Bt709, (235, 128, 128)),
            (0xFF00_0000, Matrix::Bt601, (16, 128, 128)),
            (0xFFFF_0000, Matrix::Bt601, (82, 90, 240)),
            (0xFFFF_0000, Matrix::Bt709, (63, 102, 240)),
            (0xFF00_00FF, Matrix::Bt709, (32, 240, 118)),
        ] {
            to_nv12(&[color; 4], 2, 2, matrix, &mut out);
            let near = |a: u8, b: i32| (a as i32 - b).abs() <= 1;
            assert!(near(out[0], want.0) && near(out[4], want.1) && near(out[5], want.2), "{color:x} {out:?}");
        }
    }

    #[test]
    fn colours_survive_the_round_trip() {
        for matrix in [Matrix::Bt601, Matrix::Bt709] {
            // Two pixels of each colour across, padded rows, and an odd size on the way back.
            let src: Vec<u32> = (0..4 * 16).map(|i| COLORS[i % 16 / 2]).collect();
            let mut nv = vec![0u8; nv12_len(16, 4)];
            to_nv12(&src, 16, 4, matrix, &mut nv);
            let frame = Nv12 { luma: &nv[..64], chroma: &nv[64..], pitch: 16 };
            let mut back = vec![0u32; 15 * 3];
            from_nv12(&frame, 15, matrix, false, &mut back);
            for (i, p) in back.iter().enumerate() {
                let want = COLORS[i % 15 / 2];
                for s in [0, 8, 16, 24] {
                    assert!(((p >> s) & 0xFF).abs_diff((want >> s) & 0xFF) <= 3, "{p:x} {want:x}");
                }
            }
        }
    }

    #[test]
    fn full_range_is_not_stretched() {
        let frame = Nv12 { luma: &[0, 255, 128, 16], chroma: &[128, 128], pitch: 2 };
        let mut out = [0u32; 4];
        from_nv12(&frame, 2, Matrix::Bt601, true, &mut out);
        assert_eq!(out, [0xFF00_0000, 0xFFFF_FFFF, 0xFF80_8080, 0xFF10_1010]);
    }
}
