//! Converts a recording into another format on a worker thread, with its edits applied: an
//! animated GIF (for pasting into chats, documents and issues), a lighter MP4 (720p, lower
//! bitrate) or a full-quality MP4.
//!
//! GIFs are made for screen content:
//! * frames are sampled at the quality's frame rate and shrunk with area averaging;
//! * each frame only stores the rectangle that changed, and unchanged pixels inside it are
//!   transparent, so static parts cost nothing;
//! * every frame gets its own palette: exact when it has few colours, NeuQuant otherwise;
//! * frames that did not change are merged into the previous one's delay;
//! * palettes and compression, the slow part, run on several threads.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kirie_core::settings::GifQuality;
use kirie_core::{Image, Rect};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::decoder::{Decoder, MfThread};
use crate::edit::{render, EditList};
use crate::encoder::{self, Encoder, FRAME_100NS, MIN_SIDE};
use crate::scale::{fit_size, resize};

/// What to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Gif(GifQuality),
    /// Full size and quality (a plain copy when there is nothing to edit).
    Mp4,
    /// At most 1280×720 (720×1280 for portrait videos) and a lower bitrate.
    Mp4Small,
}

impl Target {
    pub fn extension(self) -> &'static str {
        match self {
            Target::Gif(_) => "gif",
            Target::Mp4 | Target::Mp4Small => "mp4",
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

/// Starts converting `src`, with `edits` applied, into `dest`. `msg` is posted to `notify` when
/// it ends. `dest` only changes once the result is complete; it may even be `src` itself, as
/// long as nothing keeps that file open by then.
pub fn start(src: PathBuf, dest: PathBuf, target: Target, edits: EditList, notify: HWND, msg: u32) -> Job {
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
        let part = partial_path(&dest);
        let out = convert(&src, &part, target, &edits, &report).and_then(|_| replace(&part, &dest));
        if out.is_err() {
            let _ = std::fs::remove_file(&part);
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

/// Temporary file next to `dest`, different for every export (a cancelled one may still be
/// finishing).
fn partial_path(dest: &Path) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let stem = dest.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = dest.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    dest.with_file_name(format!("~{stem}.{}-{n}.{ext}", std::process::id()))
}

/// Moves the finished file into place. Waits a little when the old one is still open (a player
/// that is closing, an antivirus scan).
fn replace(part: &Path, dest: &Path) -> Result<(), ExportError> {
    let mut tries = 0;
    loop {
        match std::fs::rename(part, dest) {
            Ok(()) => return Ok(()),
            Err(e) if tries >= 20 => return Err(e.into()),
            Err(_) => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn convert(
    src: &Path,
    out: &Path,
    target: Target,
    edits: &EditList,
    report: &dyn Fn(f32) -> bool,
) -> Result<(), ExportError> {
    let mut dec = Decoder::open(src)?;
    if target == Target::Mp4 && !dec.gif && edits.is_identity(dec.duration) {
        drop(dec);
        std::fs::copy(src, out)?;
        report(1.0);
        return Ok(());
    }
    match target {
        Target::Gif(q) => make_gif(&mut dec, out, edits, q, report),
        Target::Mp4 | Target::Mp4Small => make_mp4(&mut dec, out, edits, target == Target::Mp4Small, report),
    }
}

// --- Edited frames -----------------------------------------------------------------------------

/// Cut parts longer than this (3 s) are jumped over; shorter ones are decoded and dropped, which
/// is faster than going back to a key frame.
const SEEK_GAP: i64 = 30_000_000;

/// Decodes the kept parts and calls `emit(output time, source frame)` for each frame, in order.
/// Every part starts with the frame that was on screen at that moment. Returns the length of the
/// result.
fn walk(
    dec: &mut Decoder,
    edits: &EditList,
    report: &dyn Fn(f32) -> bool,
    emit: &mut dyn FnMut(i64, Arc<Image>) -> Result<(), ExportError>,
) -> Result<i64, ExportError> {
    let total = edits.out_duration().max(1);
    // Last frame decoded, and its time.
    let mut shown: Option<Arc<Image>> = None;
    let mut at = 0i64;
    for part in edits.spans() {
        let far = part.start - at > SEEK_GAP;
        let mut first = if far { dec.frame_at(part.start)? } else { dec.advance_to(part.start)? };
        if first.is_none() && shown.is_none() {
            first = dec.next_frame()?;
        }
        if let Some(f) = first {
            at = f.time;
            shown = Some(Arc::new(f.image));
        }
        let Some(img) = &shown else { break };
        emit(edits.to_out(part.start).unwrap_or(0), img.clone())?;
        while let Some(f) = dec.next_frame()? {
            if f.time >= part.end {
                dec.unread(f);
                break;
            }
            at = f.time;
            let Some(out) = edits.to_out(f.time) else { continue };
            if !report(out as f32 / total as f32) {
                return Err(ExportError::Cancelled);
            }
            let img = Arc::new(f.image);
            shown = Some(img.clone());
            emit(out, img)?;
        }
    }
    if shown.is_none() {
        return Err(ExportError::Failed("no frames".into()));
    }
    Ok(total)
}

/// A picture of the result and how long it stays.
struct Shot {
    start: i64,
    end: i64,
    image: Arc<Image>,
}

/// Thins frames out to a frame rate. Frames that come too soon are dropped, unless nothing
/// follows them for a while: what stays on screen is always the latest picture.
struct Sampler {
    step: i64,
    /// When the next frame is wanted.
    next: i64,
    held: Option<(i64, Arc<Image>)>,
    /// The last frame that came too soon after `held`.
    dropped: Option<(i64, Arc<Image>)>,
}

impl Sampler {
    fn new(step: i64) -> Sampler {
        Sampler { step: step.max(1), next: 0, held: None, dropped: None }
    }

    /// Takes the frame shown from `time`; returns the previous picture once it is over.
    fn push(&mut self, time: i64, image: Arc<Image>) -> Option<Shot> {
        // A quarter of a step early still counts.
        let latest = time + self.step / 4;
        if latest < self.next && self.held.is_some() {
            self.dropped = Some((time, image));
            return None;
        }
        while self.next <= latest {
            self.next += self.step;
        }
        if let (Some((late, picture)), Some(held)) = (self.dropped.take(), &mut self.held) {
            if time - late >= self.step {
                held.1 = picture;
            }
        }
        self.held.replace((time, image)).map(|(start, image)| Shot { start, end: time, image })
    }

    fn finish(&mut self, end: i64) -> Option<Shot> {
        let (start, image) = self.held.take()?;
        let image = self.dropped.take().map(|(_, picture)| picture).unwrap_or(image);
        Some(Shot { start, end: end.max(start + 1), image })
    }
}

/// How source frames become output frames.
struct Plan {
    edits: EditList,
    width: u32,
    height: u32,
}

/// Output size for a `w`×`h` video: the visible area, fitted into `max_w`×`max_h`. With `even`,
/// both sides are even and big enough for the H.264 encoder.
fn plan(w: u32, h: u32, edits: &EditList, max_w: u32, max_h: u32, even: bool) -> Plan {
    let mut edits = edits.clone();
    let mut area = edits.visible(w, h);
    if even && area.w > 2 && area.h > 2 {
        // Losing an odd row or column is better than resampling the whole picture.
        area = Rect::new(area.x, area.y, area.w & !1, area.h & !1);
        edits.crop = Some(area);
    }
    let (mut width, mut height) = fit_size(area.w as u32, area.h as u32, max_w, max_h, even);
    if even {
        let k = MIN_SIDE.div_ceil(width.min(height).max(1));
        if k > 1 && width * k <= max_w && height * k <= max_h {
            width *= k;
            height *= k;
        }
    }
    Plan { edits, width, height }
}

impl Plan {
    fn frame<'a>(&self, img: &'a Image) -> Cow<'a, Image> {
        let edited = if self.edits.covers.is_empty() && self.edits.visible(img.width, img.height) == img.rect() {
            Cow::Borrowed(img)
        } else {
            Cow::Owned(render(img, &self.edits, true))
        };
        if (edited.width, edited.height) == (self.width, self.height) {
            edited
        } else {
            Cow::Owned(resize(&edited, self.width, self.height))
        }
    }
}

// --- GIF ---------------------------------------------------------------------------------------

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
        // Most rows of screen content are exactly the same.
        if row == old {
            continue;
        }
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

/// Changed pixels of a frame: the part of the picture they are in, with 0 for the pixels that
/// stay as they were.
struct Patch {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    pixels: Vec<u32>,
}

/// What has to be drawn over `shown` to get `img`, or `None` when it looks the same. Updates
/// `shown` (empty before the first frame).
fn diff(img: &Image, shown: &mut Vec<u32>) -> Option<Patch> {
    let (w, h) = (img.width as usize, img.height as usize);
    if shown.is_empty() {
        shown.extend_from_slice(&img.pixels);
        return Some(Patch { x: 0, y: 0, w, h, pixels: img.pixels.clone() });
    }
    let (bx, by, bw, bh) = changed_box(&img.pixels, shown, w, h)?;
    let mut pixels = Vec::with_capacity(bw * bh);
    for y in by..by + bh {
        let span = y * w + bx..y * w + bx + bw;
        for (new, old) in img.pixels[span.clone()].iter().zip(&mut shown[span]) {
            if differs(*new, *old) {
                *old = *new;
                pixels.push(*new);
            } else {
                pixels.push(0);
            }
        }
    }
    Some(Patch { x: bx, y: by, w: bw, h: bh, pixels })
}

impl Patch {
    /// Palette and compression: the frame, ready to be written once its delay is known.
    fn encode(self, speed: i32) -> gif::Frame<'static> {
        let (palette, indices, transparent) = quantize(&self.pixels, speed);
        let mut frame = gif::Frame {
            left: self.x as u16,
            top: self.y as u16,
            width: self.w as u16,
            height: self.h as u16,
            palette: Some(palette),
            transparent,
            dispose: gif::DisposalMethod::Keep,
            buffer: Cow::Owned(indices),
            ..gif::Frame::default()
        };
        frame.make_lzw_pre_encoded();
        frame
    }
}

#[inline]
fn rgb(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

/// Slot of a colour in a table of `1 << bits` entries.
#[inline]
fn slot(c: u32, bits: u32) -> usize {
    (c.wrapping_mul(0x9E37_79B1) >> (32 - bits)) as usize
}

/// Builds the palette and indices of a frame. `pixels` holds opaque colours, and 0 for the
/// transparent ones. Returns `(palette, indices, transparent index)`.
fn quantize(pixels: &[u32], speed: i32) -> (Vec<u8>, Vec<u8>, Option<u8>) {
    let any_clear = pixels.contains(&0);
    let max_colors = if any_clear { 255 } else { 256 };
    exact_palette(pixels, max_colors, any_clear).unwrap_or_else(|| neuquant(pixels, max_colors, any_clear, speed))
}

/// Lossless palette; `None` when there are more than `max_colors`.
fn exact_palette(pixels: &[u32], max_colors: usize, any_clear: bool) -> Option<(Vec<u8>, Vec<u8>, Option<u8>)> {
    const BITS: u32 = 10;
    const SIZE: usize = 1 << BITS;
    // Open addressing: at most a quarter full.
    let mut keys = [0u32; SIZE];
    let mut values = [0u8; SIZE];
    let mut palette: Vec<u8> = Vec::with_capacity(256 * 3);
    let mut indices = Vec::with_capacity(pixels.len());
    let mut last = (0u32, 0u8);
    for &c in pixels {
        // Transparent pixels get their index at the end, when the colours are counted.
        if c != last.0 && c != 0 {
            let mut i = slot(c, BITS);
            while keys[i] != 0 && keys[i] != c {
                i = (i + 1) % SIZE;
            }
            if keys[i] == 0 {
                let n = palette.len() / 3;
                if n == max_colors {
                    return None;
                }
                keys[i] = c;
                values[i] = n as u8;
                palette.extend_from_slice(&rgb(c));
            }
            last = (c, values[i]);
        }
        indices.push(if c == 0 { 0 } else { last.1 });
    }
    if !any_clear {
        return Some((palette, indices, None));
    }
    let clear = (palette.len() / 3) as u8;
    palette.extend_from_slice(&[0, 0, 0]);
    for (i, &c) in indices.iter_mut().zip(pixels) {
        if c == 0 {
            *i = clear;
        }
    }
    Some((palette, indices, Some(clear)))
}

/// Best palette for a frame with many colours.
fn neuquant(pixels: &[u32], max_colors: usize, any_clear: bool, speed: i32) -> (Vec<u8>, Vec<u8>, Option<u8>) {
    let mut rgba = Vec::with_capacity(pixels.len() * 4);
    for &c in pixels.iter().filter(|c| **c != 0) {
        let [r, g, b] = rgb(c);
        rgba.extend_from_slice(&[r, g, b, 255]);
    }
    let nq = color_quant::NeuQuant::new(speed, max_colors, &rgba);
    let mut palette = nq.color_map_rgb();
    palette.resize(256 * 3, 0);
    let clear = 255u8;
    // Looking a colour up is slow and screen content repeats them: remember the recent ones.
    const BITS: u32 = 14;
    let mut keys = vec![0u32; 1 << BITS];
    let mut values = vec![0u8; 1 << BITS];
    let indices = pixels
        .iter()
        .map(|&c| {
            if c == 0 {
                return clear;
            }
            let i = slot(c, BITS);
            if keys[i] != c {
                let [r, g, b] = rgb(c);
                keys[i] = c;
                values[i] = nq.index_of(&[r, g, b, 255]) as u8;
            }
            values[i]
        })
        .collect();
    (palette, indices, any_clear.then_some(clear))
}

/// A patch on its way to an encoding thread, and where the frame goes back.
struct Work {
    patch: Patch,
    done: Sender<gif::Frame<'static>>,
}

fn next_work(queue: &Mutex<Receiver<Work>>) -> Option<Work> {
    queue.lock().ok()?.recv().ok()
}

/// Writes the frames in order as they come out of the encoding threads. A frame needs the start
/// of the next one: that is how long it stays.
struct GifWriter<'a> {
    enc: &'a mut gif::Encoder<BufWriter<File>>,
    queue: VecDeque<(i64, Receiver<gif::Frame<'static>>)>,
    /// Frames in flight before waiting for the oldest.
    limit: usize,
}

impl GifWriter<'_> {
    fn push(&mut self, start: i64, frame: Receiver<gif::Frame<'static>>) -> Result<(), ExportError> {
        self.queue.push_back((start, frame));
        while self.queue.len() > self.limit.max(1) {
            let end = self.queue[1].0;
            self.write_first(end)?;
        }
        Ok(())
    }

    fn finish(&mut self, end: i64) -> Result<(), ExportError> {
        while let Some(next) = self.queue.get(1).map(|q| q.0) {
            self.write_first(next)?;
        }
        self.write_first(end)
    }

    fn write_first(&mut self, end: i64) -> Result<(), ExportError> {
        let Some((start, frame)) = self.queue.pop_front() else { return Ok(()) };
        let mut f = frame.recv().map_err(|e| ExportError::Failed(e.to_string()))?;
        f.delay = (cs(end) - cs(start)).clamp(2, u16::MAX as i64) as u16;
        self.enc.write_lzw_pre_encoded_frame(&f)?;
        Ok(())
    }
}

fn make_gif(
    dec: &mut Decoder,
    out: &Path,
    edits: &EditList,
    q: GifQuality,
    report: &dyn Fn(f32) -> bool,
) -> Result<(), ExportError> {
    let (fps, max_w, max_h, speed) = gif_params(q);
    let plan = plan(dec.width, dec.height, edits, max_w, max_h, false);
    let file = BufWriter::new(File::create(out)?);
    let mut enc = gif::Encoder::new(file, plan.width as u16, plan.height as u16, &[])?;
    enc.set_repeat(gif::Repeat::Infinite)?;
    // This thread decodes, scales and compares; the others make palettes and compress.
    let threads = std::thread::available_parallelism().map(|n| n.get() - 1).unwrap_or(1).clamp(1, 6);
    std::thread::scope(|scope| -> Result<(), ExportError> {
        let (tx, rx) = channel::<Work>();
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..threads {
            let rx = Arc::clone(&rx);
            scope.spawn(move || {
                while let Some(Work { patch, done }) = next_work(&rx) {
                    // Nobody waits for it any more after a cancellation.
                    let _ = done.send(patch.encode(speed));
                }
            });
        }
        let mut writer = GifWriter { enc: &mut enc, queue: VecDeque::new(), limit: threads * 2 };
        let mut sampler = Sampler::new(10_000_000 / fps.max(1) as i64);
        let mut shown: Vec<u32> = Vec::new();
        let mut add = |shot: Shot| -> Result<(), ExportError> {
            // Nothing moved: the previous frame simply stays longer.
            let Some(patch) = diff(&plan.frame(&shot.image), &mut shown) else { return Ok(()) };
            let (done, frame) = channel();
            tx.send(Work { patch, done }).map_err(|e| ExportError::Failed(e.to_string()))?;
            writer.push(shot.start, frame)
        };
        let end = walk(dec, &plan.edits, report, &mut |time, image| match sampler.push(time, image) {
            Some(shot) => add(shot),
            None => Ok(()),
        })?;
        if let Some(shot) = sampler.finish(end) {
            add(shot)?;
        }
        writer.finish(end)
    })?;
    // Writes the trailer.
    enc.into_inner()?.flush()?;
    report(1.0);
    Ok(())
}

// --- MP4 ---------------------------------------------------------------------------------------

/// A still picture is repeated this often (0.5 s), so players can seek inside it.
const HOLD: i64 = 5_000_000;

/// Splits a picture's time into pieces of at most about [`HOLD`]: `(start, length)`.
fn pieces(start: i64, end: i64) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let mut t = start;
    while end - t > HOLD + FRAME_100NS {
        out.push((t, HOLD));
        t += HOLD;
    }
    out.push((t, (end - t).max(1)));
    out
}

fn make_mp4(
    dec: &mut Decoder,
    out: &Path,
    edits: &EditList,
    small: bool,
    report: &dyn Fn(f32) -> bool,
) -> Result<(), ExportError> {
    let (max_w, max_h) = if !small {
        (encoder::MAX_W, encoder::MAX_H)
    } else {
        let area = edits.visible(dec.width, dec.height);
        if area.w >= area.h {
            (1280, 720)
        } else {
            (720, 1280)
        }
    };
    let plan = plan(dec.width, dec.height, edits, max_w, max_h, true);
    let bitrate = if small {
        // About 1/16 bit per pixel per frame: fine for screen content at this size.
        ((plan.width as u64 * plan.height as u64 * 30) / 16).clamp(400_000, 4_000_000) as u32
    } else {
        encoder::bitrate(plan.width, plan.height)
    };
    let mut enc = Encoder::create_with(out, plan.width, plan.height, bitrate)?;
    // Faster than recorded there are more than 30 frames per second: thin them out. Otherwise
    // keep them all, up to 60.
    let mut sampler = Sampler::new(if edits.speed > 100 { FRAME_100NS } else { FRAME_100NS / 2 });
    let mut add = |shot: Shot| -> Result<(), ExportError> {
        let frame = plan.frame(&shot.image);
        for (time, length) in pieces(shot.start, shot.end) {
            enc.write(&frame.pixels, time, length)?;
        }
        Ok(())
    };
    let end = walk(dec, &plan.edits, report, &mut |time, image| match sampler.push(time, image) {
        Some(shot) => add(shot),
        None => Ok(()),
    })?;
    if let Some(shot) = sampler.finish(end) {
        add(shot)?;
    }
    enc.finish()?;
    report(1.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 10_000_000;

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
        let mut kept = shown.clone();
        let patch = diff(&Image { width: 4, height: 4, pixels: img.clone() }, &mut kept).unwrap();
        assert_eq!((patch.x, patch.y, patch.w, patch.h), (1, 1, 2, 2));
        assert_eq!(patch.pixels, vec![0xFFFF_FFFF, 0, 0, 0xFFFF_FFFF]);
        assert_eq!(kept, img);
    }

    #[test]
    fn exact_palette_with_transparency() {
        let px = [0xFFFF_0000, 0, 0xFF00_FF00, 0xFFFF_0000];
        let (pal, idx, clear) = quantize(&px, 10);
        assert_eq!(clear, Some(2));
        assert_eq!(pal, vec![255, 0, 0, 0, 255, 0, 0, 0, 0]);
        assert_eq!(idx, vec![0, 2, 1, 0]);
    }

    #[test]
    fn exact_palette_takes_256_colors() {
        let px: Vec<u32> = (0..512u32).map(|i| 0xFF00_0000 | ((i % 256) * 0x01_0305)).collect();
        let (pal, idx, clear) = quantize(&px, 10);
        assert_eq!((pal.len(), clear), (256 * 3, None));
        for (c, i) in px.iter().zip(&idx) {
            let i = *i as usize * 3;
            assert_eq!(pal[i..i + 3], rgb(*c));
        }
    }

    #[test]
    fn many_colors_use_neuquant() {
        let mut px: Vec<u32> = (0..1000u32).map(|i| 0xFF00_0000 | (i * 4099)).collect();
        let (pal, idx, clear) = quantize(&px, 10);
        assert_eq!(pal.len(), 256 * 3);
        assert_eq!(idx.len(), 1000);
        assert_eq!(clear, None);
        px.push(0);
        let (_, idx, clear) = quantize(&px, 10);
        assert_eq!((idx[1000], clear), (255, Some(255)));
    }

    fn pic(n: u32) -> Arc<Image> {
        Arc::new(Image { width: 1, height: 1, pixels: vec![n] })
    }

    #[test]
    fn sampler_keeps_the_latest_picture() {
        let mut s = Sampler::new(100);
        assert!(s.push(0, pic(1)).is_none());
        // Too soon, and another one follows right away: dropped.
        assert!(s.push(40, pic(2)).is_none());
        let shot = s.push(90, pic(3)).unwrap();
        assert_eq!((shot.start, shot.end, shot.image.pixels[0]), (0, 90, 1));
        // Too soon, but then it stays on screen: it takes over.
        assert!(s.push(130, pic(4)).is_none());
        let shot = s.push(1000, pic(5)).unwrap();
        assert_eq!((shot.start, shot.end, shot.image.pixels[0]), (90, 1000, 4));
        assert!(s.push(1010, pic(6)).is_none());
        let shot = s.finish(1500).unwrap();
        assert_eq!((shot.start, shot.end, shot.image.pixels[0]), (1000, 1500, 6));
        assert!(s.finish(2000).is_none());
    }

    #[test]
    fn long_stills_are_repeated() {
        assert_eq!(pieces(0, S / 10), vec![(0, S / 10)]);
        assert_eq!(pieces(S, S + 12_000_000), vec![(S, HOLD), (S + HOLD, HOLD), (S + 2 * HOLD, 2_000_000)]);
    }

    #[test]
    fn plans_fit_the_encoder() {
        let mut e = EditList::whole(S);
        let p = plan(1921, 1081, &e, encoder::MAX_W, encoder::MAX_H, true);
        assert_eq!((p.width, p.height), (1920, 1080));
        assert_eq!(p.edits.visible(1921, 1081), Rect::new(0, 0, 1920, 1080));
        e.crop = Some(Rect::new(3, 3, 11, 101));
        let p = plan(1921, 1081, &e, 1280, 720, true);
        assert_eq!((p.width, p.height), (50, 500));
        let p = plan(1921, 1081, &e, 1280, 720, false);
        assert_eq!((p.width, p.height), (11, 101));
    }

    /// Five 2×2 frames of one colour each, 0.2 s apart.
    fn sample_gif(path: &Path) {
        let mut enc = gif::Encoder::new(File::create(path).unwrap(), 2, 2, &[]).unwrap();
        for i in 0..5u8 {
            let f = gif::Frame {
                width: 2,
                height: 2,
                delay: 20,
                palette: Some(vec![i * 50, 0, 0]),
                buffer: Cow::Owned(vec![0; 4]),
                ..gif::Frame::default()
            };
            enc.write_frame(&f).unwrap();
        }
    }

    /// Exports the sample GIF as a GIF and returns `(start time, red)` of each frame.
    fn exported(name: &str, edits: &EditList) -> (Vec<(i64, u32)>, i64) {
        let dir = std::env::temp_dir();
        let id = std::process::id();
        let (src, out) = (dir.join(format!("kirie-{name}-{id}.gif")), dir.join(format!("kirie-{name}-{id}-out.gif")));
        sample_gif(&src);
        convert(&src, &out, Target::Gif(GifQuality::High), edits, &|_| true).unwrap();
        let mut dec = Decoder::open(&out).unwrap();
        let mut frames = Vec::new();
        while let Some(f) = dec.next_frame().unwrap() {
            frames.push((f.time, (f.image.pixels[0] >> 16) & 0xFF));
        }
        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&out);
        (frames, dec.duration)
    }

    #[test]
    fn cuts_and_speed_reach_the_gif() {
        let mut e = EditList::whole(S);
        let all = vec![(0, 0), (2_000_000, 50), (4_000_000, 100), (6_000_000, 150), (8_000_000, 200)];
        assert_eq!(exported("whole", &e), (all, S));
        // Keep 0.1..0.3 s and 0.7..1 s: both start in the middle of a frame.
        e.split(1_000_000);
        e.split(3_000_000);
        e.split(7_000_000);
        e.remove(2);
        e.remove(0);
        let cut = vec![(0, 0), (1_000_000, 50), (2_000_000, 150), (3_000_000, 200)];
        assert_eq!(exported("cut", &e), (cut, 5_000_000));
        e.set_speed(200);
        let fast = vec![(0, 0), (500_000, 50), (1_000_000, 150), (1_500_000, 200)];
        assert_eq!(exported("fast", &e), (fast, 2_500_000));
    }

    #[test]
    fn partial_files_stay_next_to_the_result() {
        let dest = Path::new("C:\\clips\\demo.v2.mp4");
        let (a, b) = (partial_path(dest), partial_path(dest));
        assert_ne!(a, b);
        assert_eq!(a.parent(), dest.parent());
        assert_eq!(a.extension(), dest.extension());
    }

    /// Colours and shapes come back right at sizes that the codec has to pad.
    #[test]
    fn mp4_keeps_colours_at_any_size() {
        const COLORS: [u32; 4] = [0xFFE8_1124, 0xFF00_78D7, 0xFFFF_FFFF, 0xFF10_7C10];
        let _mf = MfThread::start();
        for (w, h) in [(130u32, 66u32), (366, 200), (1000, 574), (600, 700)] {
            let path = std::env::temp_dir().join(format!("kirie-size-{w}-{h}-{}.mp4", std::process::id()));
            let Ok(mut enc) = Encoder::create(&path, w, h) else {
                eprintln!("no H.264 encoder: skipped");
                return;
            };
            // Four blocks.
            let at = |x: u32, y: u32| COLORS[((y * 2 / h) * 2 + x * 2 / w) as usize];
            let px: Vec<u32> = (0..w * h).map(|i| at(i % w, i / w)).collect();
            // Gaps between frames stay gaps.
            for t in [0, 1, 2, 17, 32] {
                enc.write(&px, t * FRAME_100NS, FRAME_100NS).unwrap();
            }
            enc.finish().unwrap();
            let mut dec = Decoder::open(&path).unwrap();
            assert_eq!((dec.width, dec.height), (w, h));
            let mut times = Vec::new();
            while let Some(f) = dec.next_frame().unwrap() {
                times.push((f.time + FRAME_100NS / 2) / FRAME_100NS);
                for (x, y) in [(8, 8), (w - 3, 8), (8, h - 3), (w - 3, h - 3), (w / 4, h / 4), (w * 3 / 4, h * 3 / 4)] {
                    let (got, want) = (rgb(f.image.get(x, y)), rgb(at(x, y)));
                    let off = (0..3).map(|i| got[i].abs_diff(want[i])).max().unwrap();
                    assert!(off <= 12, "{w}x{h} at {x},{y}: {got:?} {want:?}");
                }
            }
            assert_eq!(times, [0, 1, 2, 17, 32], "{w}x{h}");
            drop(dec);
            let _ = std::fs::remove_file(&path);
        }
    }

    /// A real MP4 (red, green and blue seconds) without its middle, at double speed.
    #[test]
    fn mp4_is_cut_and_sped_up() {
        const S: i64 = 10_000_000;
        let _mf = MfThread::start();
        let dir = std::env::temp_dir().join(format!("kirie-mp4-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, out) = (dir.join("src.mp4"), dir.join("out.mp4"));
        let Ok(mut enc) = Encoder::create(&src, 320, 240) else {
            // Windows editions without the media features have no H.264 encoder.
            eprintln!("no H.264 encoder: skipped");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        for i in 0..90i64 {
            let color = [0xFFFF_0000u32, 0xFF00_FF00, 0xFF00_00FF][(i / 30) as usize];
            enc.write(&[color; 320 * 240], i * FRAME_100NS, FRAME_100NS).unwrap();
        }
        enc.finish().unwrap();
        let mut edits = EditList::whole(3 * S);
        assert!(edits.split(S) && edits.split(2 * S) && edits.remove(1));
        edits.set_speed(200);
        edits.crop = Some(Rect::new(10, 10, 200, 100));
        convert(&src, &out, Target::Mp4, &edits, &|_| true).unwrap();
        let mut dec = Decoder::open(&out).unwrap();
        assert_eq!((dec.width, dec.height), (200, 100));
        assert!((dec.duration - S).abs() < S / 5, "duration {}", dec.duration);
        let strongest = |img: &Image| {
            let p = img.get(img.width / 2, img.height / 2);
            let c = rgb(p);
            (0..3).max_by_key(|&i| c[i]).unwrap()
        };
        let first = dec.frame_at(S / 10).unwrap().unwrap();
        assert_eq!(strongest(&first.image), 0);
        let last = dec.frame_at(S * 9 / 10).unwrap().unwrap();
        assert_eq!(strongest(&last.image), 2);
        dec.seek(0).unwrap();
        while let Some(f) = dec.next_frame().unwrap() {
            assert_ne!(strongest(&f.image), 1, "the cut part shows at {}", f.time);
        }
        drop(dec);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
