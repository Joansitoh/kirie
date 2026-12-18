//! Converts a recording into another format on a worker thread: an animated GIF (for pasting
//! into chats, documents and issues) or a lighter MP4 (720p, lower bitrate).
//!
//! GIFs are made for screen content:
//! * frames are sampled at the quality's frame rate and shrunk with area averaging;
//! * each frame only stores the rectangle that changed, and unchanged pixels inside it are
//!   transparent, so static parts cost nothing;
//! * every frame gets its own palette: exact when it has few colours, NeuQuant otherwise;
//! * frames that did not change are merged into the previous one's delay.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use kirie_core::settings::GifQuality;
use kirie_core::Image;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::decoder::{Decoder, MfThread};
use crate::encoder::{Encoder, FRAME_100NS};
use crate::scale::{fit_size, resize};

/// What to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Gif(GifQuality),
    /// At most 1280×720 (720×1280 for portrait videos) and a lower bitrate.
    Mp4Small,
}

impl Target {
    pub fn extension(self) -> &'static str {
        match self {
            Target::Gif(_) => "gif",
            Target::Mp4Small => "mp4",
        }
    }
}

/// Failure of an export. `Cancelled` is not an error to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    Cancelled,
    Failed(String),
}

impl From<windows::core::Error> for ExportError {
    fn from(e: windows::core::Error) -> Self {
        ExportError::Failed(e.to_string())
    }
}

impl From<std::io::Error> for ExportError {
    fn from(e: std::io::Error) -> Self {
        ExportError::Failed(e.to_string())
    }
}

impl From<gif::EncodingError> for ExportError {
    fn from(e: gif::EncodingError) -> Self {
        ExportError::Failed(e.to_string())
    }
}

struct Shared {
    /// Progress in thousandths.
    progress: AtomicU32,
    cancel: AtomicBool,
    result: Mutex<Option<Result<PathBuf, ExportError>>>,
}

/// A running (or finished) export. Dropping it does not stop the thread: call [`Job::cancel`].
pub struct Job {
    pub target: Target,
    pub dest: PathBuf,
    shared: Arc<Shared>,
}

impl Job {
    /// 0.0 ..= 1.0.
    pub fn progress(&self) -> f32 {
        self.shared.progress.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }

    /// The outcome, once the thread has finished (only the first call gets it).
    pub fn take_result(&self) -> Option<Result<PathBuf, ExportError>> {
        self.shared.result.lock().ok()?.take()
    }
}

/// Starts converting `src` into `dest`. `msg` is posted to `notify` when it ends.
pub fn start(src: PathBuf, dest: PathBuf, target: Target, notify: HWND, msg: u32) -> Job {
    let shared =
        Arc::new(Shared { progress: AtomicU32::new(0), cancel: AtomicBool::new(false), result: Mutex::new(None) });
    let job = Job { target, dest: dest.clone(), shared: shared.clone() };
    let notify = notify as isize;
    std::thread::spawn(move || {
        let _mf = MfThread::start();
        let report = |p: f32| {
            shared.progress.store((p.clamp(0.0, 1.0) * 1000.0) as u32, Ordering::Relaxed);
            !shared.cancel.load(Ordering::Relaxed)
        };
        let out = match target {
            Target::Gif(q) => make_gif(&src, &dest, q, &report),
            Target::Mp4Small => make_small_mp4(&src, &dest, &report),
        };
        if out.is_err() {
            let _ = std::fs::remove_file(&dest);
        }
        if let Ok(mut r) = shared.result.lock() {
            *r = Some(out.map(|_| dest));
        }
        unsafe {
            PostMessageW(notify as HWND, msg, 0, 0);
        }
    });
    job
}

/// `(fps, max_w, max_h, NeuQuant sampling factor)`.
fn gif_params(q: GifQuality) -> (u32, u32, u32, i32) {
    let (fps, w, h) = q.params();
    let speed = match q {
        GifQuality::Small => 15,
        GifQuality::Balanced => 10,
        GifQuality::High => 5,
    };
    (fps, w, h, speed)
}

/// Rounded centiseconds (the GIF time unit) of a 100 ns time.
fn cs(t: i64) -> i64 {
    (t + 50_000) / 100_000
}

/// Largest per-channel difference that still counts as "unchanged" (absorbs encoder noise).
const SAME: u32 = 6;

#[inline]
fn differs(a: u32, b: u32) -> bool {
    let d = |s: u32| ((a >> s) & 0xFF).abs_diff((b >> s) & 0xFF) > SAME;
    d(0) || d(8) || d(16)
}

/// Bounding box `(x, y, w, h)` of the pixels of `img` that differ from `shown`.
fn changed_box(img: &[u32], shown: &[u32], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..h {
        let row = &img[y * w..(y + 1) * w];
        let old = &shown[y * w..(y + 1) * w];
        let first = row.iter().zip(old).position(|(a, b)| differs(*a, *b));
        let Some(first) = first else { continue };
        let last = row.iter().zip(old).rposition(|(a, b)| differs(*a, *b)).unwrap_or(first);
        x0 = x0.min(first);
        x1 = x1.max(last + 1);
        y0 = y0.min(y);
        y1 = y + 1;
    }
    if x0 == usize::MAX {
        None
    } else {
        Some((x0, y0, x1 - x0, y1 - y0))
    }
}

/// Builds the palette and indices of a frame. `pixels` holds `Some(color)` for the pixels to
/// paint and `None` for transparent ones. Returns `(palette, indices, transparent index)`.
fn quantize(pixels: &[Option<u32>], speed: i32) -> (Vec<u8>, Vec<u8>, Option<u8>) {
    let any_clear = pixels.iter().any(|p| p.is_none());
    let max_colors = if any_clear { 255 } else { 256 };
    let mut exact: HashMap<u32, u8> = HashMap::new();
    let mut overflow = false;
    for c in pixels.iter().flatten() {
        let c = c & 0x00FF_FFFF;
        if !exact.contains_key(&c) {
            if exact.len() == max_colors {
                overflow = true;
                break;
            }
            let i = exact.len() as u8;
            exact.insert(c, i);
        }
    }
    let rgb = |c: u32| [(c >> 16) as u8, (c >> 8) as u8, c as u8];
    if !overflow {
        let n = exact.len();
        let mut palette = vec![0u8; (n + usize::from(any_clear)).max(1) * 3];
        for (&c, &i) in &exact {
            palette[i as usize * 3..i as usize * 3 + 3].copy_from_slice(&rgb(c));
        }
        let clear = n as u8;
        let indices = pixels.iter().map(|p| p.map(|c| exact[&(c & 0x00FF_FFFF)]).unwrap_or(clear)).collect();
        return (palette, indices, any_clear.then_some(clear));
    }
    let mut rgba = Vec::with_capacity(pixels.len() * 4);
    for c in pixels.iter().flatten() {
        rgba.extend_from_slice(&rgb(*c));
        rgba.push(255);
    }
    let nq = color_quant::NeuQuant::new(speed, max_colors, &rgba);
    let mut palette = nq.color_map_rgb();
    palette.resize(256 * 3, 0);
    let clear = 255u8;
    let indices = pixels
        .iter()
        .map(|p| match p {
            Some(c) => {
                let [r, g, b] = rgb(*c);
                nq.index_of(&[r, g, b, 255]) as u8
            }
            None => clear,
        })
        .collect();
    (palette, indices, any_clear.then_some(clear))
}

struct PendingFrame {
    frame: gif::Frame<'static>,
    start: i64,
}

/// Writes a frame once the next one (or the end) tells how long it stays.
fn write_pending(enc: &mut gif::Encoder<BufWriter<File>>, p: PendingFrame, end: i64) -> Result<(), gif::EncodingError> {
    let mut f = p.frame;
    f.delay = (cs(end) - cs(p.start)).clamp(2, u16::MAX as i64) as u16;
    enc.write_frame(&f)
}

fn make_gif(src: &Path, dest: &Path, q: GifQuality, report: &dyn Fn(f32) -> bool) -> Result<(), ExportError> {
    let (fps, max_w, max_h, speed) = gif_params(q);
    let mut dec = Decoder::open(src)?;
    let (ow, oh) = fit_size(dec.width, dec.height, max_w, max_h, false);
    let (w, h) = (ow as usize, oh as usize);
    let file = BufWriter::new(File::create(dest)?);
    let mut enc = gif::Encoder::new(file, ow as u16, oh as u16, &[])?;
    enc.set_repeat(gif::Repeat::Infinite)?;
    let step = 10_000_000 / fps.max(1) as i64;
    let duration = dec.duration.max(1);
    let mut next_sample = 0i64;
    let mut shown: Vec<u32> = Vec::new();
    let mut pending: Option<PendingFrame> = None;
    let mut last_time = 0i64;
    while let Some(fr) = dec.next_frame()? {
        if !report(fr.time as f32 / duration as f32) {
            return Err(ExportError::Cancelled);
        }
        last_time = fr.time;
        // Sample at the GIF frame rate (a quarter of a GIF frame early still counts).
        if fr.time + step / 4 < next_sample {
            continue;
        }
        while next_sample <= fr.time {
            next_sample += step;
        }
        let img: Image = resize(&fr.image, ow, oh);
        let first = shown.is_empty();
        let (bx, by, bw, bh) = if first {
            shown = img.pixels.clone();
            (0, 0, w, h)
        } else {
            match changed_box(&img.pixels, &shown, w, h) {
                Some(b) => b,
                // Nothing moved: the previous frame simply stays longer.
                None => continue,
            }
        };
        let mut px: Vec<Option<u32>> = Vec::with_capacity(bw * bh);
        for y in by..by + bh {
            for x in bx..bx + bw {
                let i = y * w + x;
                let c = img.pixels[i];
                if first || differs(c, shown[i]) {
                    shown[i] = c;
                    px.push(Some(c));
                } else {
                    px.push(None);
                }
            }
        }
        let (palette, indices, transparent) = quantize(&px, speed);
        let frame = gif::Frame {
            left: bx as u16,
            top: by as u16,
            width: bw as u16,
            height: bh as u16,
            palette: Some(palette),
            transparent,
            dispose: gif::DisposalMethod::Keep,
            buffer: Cow::Owned(indices),
            ..gif::Frame::default()
        };
        if let Some(p) = pending.take() {
            write_pending(&mut enc, p, fr.time)?;
        }
        pending = Some(PendingFrame { frame, start: fr.time });
    }
    if let Some(p) = pending.take() {
        let end = dec.duration.max(last_time + step);
        write_pending(&mut enc, p, end)?;
    }
    // Writes the trailer.
    enc.into_inner()?.flush()?;
    report(1.0);
    Ok(())
}

/// Bottom-up 32-bit RGB rows, as [`Encoder::write`] wants them.
fn bottom_up_bytes(img: &Image, out: &mut Vec<u8>) {
    out.clear();
    let w = img.width as usize;
    for y in (0..img.height as usize).rev() {
        for &p in &img.pixels[y * w..(y + 1) * w] {
            out.extend_from_slice(&p.to_le_bytes());
        }
    }
}

fn make_small_mp4(src: &Path, dest: &Path, report: &dyn Fn(f32) -> bool) -> Result<(), ExportError> {
    let mut dec = Decoder::open(src)?;
    let (mw, mh) = if dec.width >= dec.height { (1280, 720) } else { (720, 1280) };
    let (ow, oh) = fit_size(dec.width, dec.height, mw, mh, true);
    // About 1/16 bit per pixel per frame: fine for screen content at this size.
    let bitrate = ((ow as u64 * oh as u64 * 30) / 16).clamp(400_000, 4_000_000) as u32;
    let enc = Encoder::create_with(dest, ow, oh, bitrate)?;
    let duration = dec.duration.max(1);
    let mut bytes = Vec::new();
    let mut prev: Option<(i64, Image)> = None;
    while let Some(fr) = dec.next_frame()? {
        if !report(fr.time as f32 / duration as f32) {
            return Err(ExportError::Cancelled);
        }
        let img = resize(&fr.image, ow, oh);
        if let Some((t, p)) = prev.take() {
            bottom_up_bytes(&p, &mut bytes);
            enc.write(&bytes, t, (fr.time - t).max(1))?;
        }
        prev = Some((fr.time, img));
    }
    if let Some((t, p)) = prev {
        bottom_up_bytes(&p, &mut bytes);
        enc.write(&bytes, t, FRAME_100NS)?;
    }
    enc.finish()?;
    report(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centiseconds_round() {
        assert_eq!(cs(0), 0);
        assert_eq!(cs(666_667), 7);
        assert_eq!(cs(10_000_000), 100);
    }

    #[test]
    fn noise_is_not_a_change() {
        assert!(!differs(0xFF10_2030, 0xFF12_2234));
        assert!(differs(0xFF10_2030, 0xFF10_2040));
    }

    #[test]
    fn box_covers_changes() {
        let shown = vec![0xFF00_0000u32; 16];
        let mut img = shown.clone();
        img[5] = 0xFFFF_FFFF; // (1, 1)
        img[10] = 0xFFFF_FFFF; // (2, 2)
        assert_eq!(changed_box(&img, &shown, 4, 4), Some((1, 1, 2, 2)));
        assert_eq!(changed_box(&shown, &shown, 4, 4), None);
    }

    #[test]
    fn exact_palette_with_transparency() {
        let px = [Some(0xFFFF_0000), None, Some(0xFF00_FF00), Some(0xFFFF_0000)];
        let (pal, idx, clear) = quantize(&px, 10);
        assert_eq!(clear, Some(2));
        assert_eq!(pal.len(), 9);
        assert_eq!(idx[0], idx[3]);
        assert_eq!(idx[1], 2);
        let red = idx[0] as usize * 3;
        assert_eq!(&pal[red..red + 3], &[255, 0, 0]);
    }

    #[test]
    fn many_colors_use_neuquant() {
        let px: Vec<Option<u32>> = (0..1000u32).map(|i| Some(0xFF00_0000 | (i * 4099))).collect();
        let (pal, idx, clear) = quantize(&px, 10);
        assert_eq!(pal.len(), 256 * 3);
        assert_eq!(idx.len(), 1000);
        assert_eq!(clear, None);
    }
}
