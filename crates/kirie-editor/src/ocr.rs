//! Text recognition with `Windows.Media.Ocr`, run on a worker thread.
//!
//! The editor calls [`spawn`] with a flattened copy of the image. The worker initialises COM
//! (multithreaded apartment), blocks on the WinRT async operation (fine off the UI thread),
//! stores the outcome in a queue and posts [`WM_APP_OCR`] to the editor, which collects it with
//! [`take`].

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use kirie_core::{Color, Image, Rect};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::ocr_prep;
use crate::textsel::{self, Line, OcrText, RectF};

pub const WM_APP_OCR: u32 = WM_APP + 22;

/// Result of one recognition job.
#[derive(Clone, Debug)]
pub enum Outcome {
    /// Recognized text (possibly empty: no text found).
    Text(OcrText),
    /// No OCR language is installed for this user.
    NoLanguage,
    /// The engine failed.
    Failed,
}

/// Finished jobs waiting for their window: `(hwnd, job id, outcome)`.
static RESULTS: Mutex<Vec<(usize, u64, Outcome)>> = Mutex::new(Vec::new());

/// Job ids are unique for the process, so a result can never be mistaken for one of a newer job
/// (or of another window that reused the same handle).
static NEXT_JOB: AtomicU64 = AtomicU64::new(1);

pub fn next_job() -> u64 {
    NEXT_JOB.fetch_add(1, Ordering::Relaxed)
}

/// Starts recognizing `img` for `hwnd`; the result arrives as `WM_APP_OCR`.
pub fn spawn(hwnd: HWND, job: u64, img: Image) {
    let h = hwnd as usize;
    let started = std::thread::Builder::new().name("kirie-ocr".into()).spawn(move || {
        let outcome = recognize(&img);
        if let Ok(mut q) = RESULTS.lock() {
            q.push((h, job, outcome));
        }
        unsafe {
            PostMessageW(h as HWND, WM_APP_OCR, 0, 0);
        }
    });
    if started.is_err() {
        if let Ok(mut q) = RESULTS.lock() {
            q.push((h, job, Outcome::Failed));
        }
        unsafe {
            PostMessageW(hwnd, WM_APP_OCR, 0, 0);
        }
    }
}

/// Result of the text capture shortcut: the whole text of an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextCapture {
    /// Recognized text, lines joined with line breaks (empty: no text found).
    Text(String),
    /// The contents of the QR codes found in the image (at least one); OCR was skipped.
    Qr(Vec<String>),
    NoLanguage,
    Failed,
}

static TEXT_RESULT: Mutex<Option<TextCapture>> = Mutex::new(None);

/// Recognizes all the text of `img` on a worker thread, then posts `msg` to `notify`; the
/// result is collected with [`take_text`].
pub fn spawn_text(notify: HWND, msg: u32, img: Image) {
    let h = notify as usize;
    let finish = move |out: TextCapture| {
        if let Ok(mut r) = TEXT_RESULT.lock() {
            *r = Some(out);
        }
        unsafe {
            PostMessageW(h as HWND, msg, 0, 0);
        }
    };
    let started = std::thread::Builder::new().name("kirie-ocr-text".into()).spawn(move || {
        // A QR code wins over the text around it.
        let codes = crate::qr::decode(&img);
        if !codes.is_empty() {
            finish(TextCapture::Qr(codes));
            return;
        }
        let out = match recognize(&img) {
            Outcome::Text(t) if t.words.is_empty() => TextCapture::Text(String::new()),
            Outcome::Text(t) => TextCapture::Text(t.text_of(0..=t.words.len() - 1, |_| false)),
            Outcome::NoLanguage => TextCapture::NoLanguage,
            Outcome::Failed => TextCapture::Failed,
        };
        finish(out);
    });
    if started.is_err() {
        finish(TextCapture::Failed);
    }
}

/// The result of the last [`spawn_text`], once.
pub fn take_text() -> Option<TextCapture> {
    TEXT_RESULT.lock().ok().and_then(|mut r| r.take())
}

/// Takes every finished job of `hwnd` (also used to drop them when the window closes).
pub fn take(hwnd: HWND) -> Vec<(u64, Outcome)> {
    let h = hwnd as usize;
    let Ok(mut q) = RESULTS.lock() else { return Vec::new() };
    let mut out = Vec::new();
    q.retain(|(w, job, o)| {
        if *w == h {
            out.push((*job, o.clone()));
            false
        } else {
            true
        }
    });
    out
}

fn recognize(img: &Image) -> Outcome {
    let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as _) };
    // All WinRT objects are dropped inside `run` before COM is torn down.
    let out = run(img);
    if hr >= 0 {
        unsafe { CoUninitialize() };
    }
    out
}

/// The engine for the user's languages, or for the first installed one that has a recognizer.
fn engine() -> windows::core::Result<Option<OcrEngine>> {
    if let Ok(e) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(Some(e));
    }
    Ok(other_engines("")?.into_iter().next())
}

/// Engines for every installed language except `skip` (a BCP 47 tag).
fn other_engines(skip: &str) -> windows::core::Result<Vec<OcrEngine>> {
    let langs = OcrEngine::AvailableRecognizerLanguages()?;
    let mut out = Vec::new();
    for i in 0..langs.Size()? {
        let lang: Language = langs.GetAt(i)?;
        if lang.LanguageTag()?.to_string_lossy() == skip {
            continue;
        }
        if let Ok(e) = OcrEngine::TryCreateFromLanguage(&lang) {
            out.push(e);
        }
    }
    Ok(out)
}

fn run(img: &Image) -> Outcome {
    try_run(img).unwrap_or(Outcome::Failed)
}

fn try_run(img: &Image) -> windows::core::Result<Outcome> {
    let Some(engine) = engine()? else { return Ok(Outcome::NoLanguage) };
    if img.is_empty() {
        return Ok(Outcome::Text(OcrText::default()));
    }
    let flat = img.flatten(Color::WHITE);
    let mut lines = read_all(&engine, &flat)?;
    if lines.is_empty() {
        // Nothing in the user's language: text in another script, perhaps.
        let tag = engine.RecognizerLanguage()?.LanguageTag()?.to_string_lossy();
        for other in other_engines(&tag)?.iter().take(4) {
            lines = read_all(other, &flat)?;
            if !lines.is_empty() {
                break;
            }
        }
    }
    Ok(Outcome::Text(OcrText::from_lines(lines)))
}

/// Recognizes an opaque image: once as a whole, then again the parts that look like text but
/// were skipped.
fn read_all(engine: &OcrEngine, flat: &Image) -> windows::core::Result<Vec<Line>> {
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096);
    let k = ocr_prep::prep_scale(flat.width, flat.height, max_dim);
    let mut lines = read(engine, flat, k, max_dim)?;
    let known: Vec<RectF> = lines.iter().flatten().map(|(_, r)| *r).collect();
    let pieces = ocr_prep::missed_text(flat, &known);
    for found in retry_all(engine, flat, &pieces, max_dim) {
        for line in found {
            // Neighbours that came along in the cut.
            let new = |r: &RectF| !known.iter().any(|q| q.contains(r.x + r.w / 2.0, r.y + r.h / 2.0, 0.0));
            textsel::insert_line(&mut lines, line.into_iter().filter(|(_, r)| new(r)).collect());
        }
    }
    textsel::join_split_lines(&mut lines);
    Ok(lines)
}

/// Enlargements tried on a skipped piece of text.
const PIECE_SCALES: [f64; 2] = [3.0, 2.0];

/// Reads one skipped piece on its own. Boxes come back in `flat` pixels.
fn retry(engine: &OcrEngine, flat: &Image, piece: Rect, max_dim: u32) -> Vec<Line> {
    let (part, (ox, oy)) = ocr_prep::cut_piece(flat, piece);
    // What fails at one size often works at another.
    for k in PIECE_SCALES {
        let mut found = read(engine, &part, k, max_dim).unwrap_or_default();
        let text: String = found.iter().flatten().map(|(t, _)| t.as_str()).collect();
        if ocr_prep::is_plausible(&text) {
            for (_, r) in found.iter_mut().flatten() {
                *r = RectF::new(r.x + ox as f32, r.y + oy as f32, r.w, r.h);
            }
            return found;
        }
    }
    Vec::new()
}

/// Another engine for the same language.
fn twin(engine: &OcrEngine) -> windows::core::Result<OcrEngine> {
    OcrEngine::TryCreateFromLanguage(&engine.RecognizerLanguage()?)
}

/// Reads the skipped pieces, several at a time. The results keep the order of `pieces`.
fn retry_all(engine: &OcrEngine, flat: &Image, pieces: &[Rect], max_dim: u32) -> Vec<Vec<Line>> {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let threads = cores.min(4).min(pieces.len());
    if threads < 2 {
        return pieces.iter().map(|p| retry(engine, flat, *p, max_dim)).collect();
    }
    let next = AtomicUsize::new(0);
    let results = Mutex::new(vec![Vec::new(); pieces.len()]);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                // An engine does one thing at a time: calls that overlap fail.
                let Ok(engine) = twin(engine) else { return };
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(piece) = pieces.get(i) else { break };
                    let found = retry(&engine, flat, *piece, max_dim);
                    if let Ok(mut r) = results.lock() {
                        r[i] = found;
                    }
                }
            });
        }
    });
    results.into_inner().unwrap_or_default()
}

/// One engine pass over `img` enlarged `k` times; boxes come back in `img` pixels.
fn read(engine: &OcrEngine, img: &Image, k: f64, max_dim: u32) -> windows::core::Result<Vec<Line>> {
    let side = |v: u32| ((v as f64 * k).round() as u32).clamp(1, max_dim.max(1));
    let (tw, th) = (side(img.width), side(img.height));
    let scaled: Cow<Image> = if (tw, th) == (img.width, img.height) {
        Cow::Borrowed(img)
    } else {
        Cow::Owned(ocr_prep::resize_smooth(img, tw, th))
    };
    // Kirie pixels are 0xAARRGGBB words, i.e. B, G, R, A bytes in memory: exactly `Bgra8`.
    // The image is opaque, so premultiplied and straight alpha are identical.
    let bytes = unsafe { std::slice::from_raw_parts(scaled.pixels.as_ptr() as *const u8, scaled.pixels.len() * 4) };
    let writer = DataWriter::new()?;
    writer.WriteBytes(bytes)?;
    drop(scaled);
    let buffer = writer.DetachBuffer()?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        tw as i32,
        th as i32,
        BitmapAlphaMode::Premultiplied,
    )?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    let _ = bitmap.Close();
    let (kx, ky) = (img.width as f32 / tw as f32, img.height as f32 / th as f32);
    let mut lines = Vec::new();
    let ocr_lines = result.Lines()?;
    for li in 0..ocr_lines.Size()? {
        let words = ocr_lines.GetAt(li)?.Words()?;
        let mut out = Vec::new();
        for wi in 0..words.Size()? {
            let w = words.GetAt(wi)?;
            let r = w.BoundingRect()?;
            let rect = RectF::new(r.X * kx, r.Y * ky, r.Width * kx, r.Height * ky);
            out.push((ocr_prep::tidy(&w.Text()?.to_string_lossy()), rect));
        }
        if !out.is_empty() {
            lines.push(out);
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirie_core::raster::Canvas;
    use kirie_core::text::{Align, TextRenderer, NORMAL};

    /// Small light-on-dark interface text, the hardest usual case.
    #[test]
    fn reads_small_text() {
        let mut img = Image::filled(320, 60, Color::hex(0x202020));
        let mut c = Canvas::new(&mut img.pixels, 320, 60);
        let mut text = TextRenderer::new();
        for (i, line) in ["Settings saved correctly", "Select another folder"].iter().enumerate() {
            text.draw(&mut c, line, Rect::new(10, 6 + 24 * i as i32, 300, 22), 13, NORMAL, Color::WHITE, Align::Left);
        }
        match recognize(&img) {
            Outcome::Text(t) => {
                let found = t.text_of(0..=99, |_| false);
                assert_eq!(found, "Settings saved correctly\nSelect another folder");
            }
            // Server editions come without recognizers.
            other => eprintln!("text recognition is not available ({other:?}): skipped"),
        }
    }

    #[test]
    fn reading_together_changes_nothing() {
        let mut img = Image::filled(420, 300, Color::hex(0x202020));
        let mut c = Canvas::new(&mut img.pixels, 420, 300);
        let mut text = TextRenderer::new();
        for i in 0..10 {
            let line = format!("Folder number {i} saved correctly");
            text.draw(&mut c, &line, Rect::new(10, 6 + 28 * i, 400, 22), 13, NORMAL, Color::WHITE, Align::Left);
        }
        let Ok(Some(engine)) = engine() else {
            eprintln!("text recognition is not available: skipped");
            return;
        };
        let pieces: Vec<Rect> = (0..10).map(|i| Rect::new(10, 6 + 28 * i, 300, 22)).collect();
        let alone: Vec<_> = pieces.iter().map(|p| retry(&engine, &img, *p, 4096)).collect();
        assert!(alone.iter().all(|l| !l.is_empty()));
        assert_eq!(retry_all(&engine, &img, &pieces, 4096), alone);
    }
}
