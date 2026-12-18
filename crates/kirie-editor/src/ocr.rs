//! Text recognition with `Windows.Media.Ocr`, run on a worker thread.
//!
//! The editor calls [`spawn`] with a flattened copy of the image. The worker initialises COM
//! (multithreaded apartment), blocks on the WinRT async operation (fine off the UI thread),
//! stores the outcome in a queue and posts [`WM_APP_OCR`] to the editor, which collects it with
//! [`take`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use kirie_core::{Color, Image};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Threading::Sleep;
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::textsel::{OcrText, RectF};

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

fn engine() -> windows::core::Result<Option<OcrEngine>> {
    if let Ok(e) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(Some(e));
    }
    let langs = OcrEngine::AvailableRecognizerLanguages()?;
    if langs.Size()? == 0 {
        return Ok(None);
    }
    let first: Language = langs.GetAt(0)?;
    Ok(OcrEngine::TryCreateFromLanguage(&first).ok())
}

/// Scale factor applied to the image before recognition: small screenshots are enlarged (small
/// UI text is recognized better), huge ones shrunk to the engine's limit.
pub fn prep_scale(w: u32, h: u32, max_dim: u32) -> f32 {
    let m = w.max(h).max(1) as f32;
    let max_dim = max_dim.max(1) as f32;
    if m > max_dim {
        max_dim / m
    } else if m * 2.0 <= max_dim.min(2400.0) {
        2.0
    } else {
        1.0
    }
}

fn run(img: &Image) -> Outcome {
    try_run(img).unwrap_or(Outcome::Failed)
}

fn try_run(img: &Image) -> windows::core::Result<Outcome> {
    let Some(engine) = engine()? else { return Ok(Outcome::NoLanguage) };
    if img.is_empty() {
        return Ok(Outcome::Text(OcrText::default()));
    }
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(4096);
    let s = prep_scale(img.width, img.height, max_dim);
    let flat = img.flatten(Color::WHITE);
    let src = if (s - 1.0).abs() > f32::EPSILON {
        let tw = ((img.width as f32 * s).round() as u32).clamp(1, max_dim.max(1));
        let th = ((img.height as f32 * s).round() as u32).clamp(1, max_dim.max(1));
        flat.resize_box(tw, th)
    } else {
        flat
    };
    // Kirie pixels are 0xAARRGGBB words, i.e. B, G, R, A bytes in memory: exactly `Bgra8`.
    // The image is opaque after flattening, so premultiplied and straight alpha are identical.
    let bytes: Vec<u8> = src.pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
    let writer = DataWriter::new()?;
    writer.WriteBytes(&bytes)?;
    let buffer = writer.DetachBuffer()?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        src.width as i32,
        src.height as i32,
        BitmapAlphaMode::Premultiplied,
    )?;
    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    // Map boxes back to the original image's pixels.
    let (kx, ky) = (img.width as f32 / src.width as f32, img.height as f32 / src.height as f32);
    let mut lines = Vec::new();
    let ocr_lines = result.Lines()?;
    for li in 0..ocr_lines.Size()? {
        let line = ocr_lines.GetAt(li)?;
        let words = line.Words()?;
        let mut out = Vec::new();
        for wi in 0..words.Size()? {
            let w = words.GetAt(wi)?;
            let r = w.BoundingRect()?;
            let rect = RectF::new(r.X * kx, r.Y * ky, r.Width * kx, r.Height * ky);
            out.push((w.Text()?.to_string_lossy(), rect));
        }
        lines.push(out);
    }
    let _ = bitmap.Close();
    Ok(Outcome::Text(OcrText::from_lines(lines)))
}

/// Puts Unicode text on the clipboard (`CF_UNICODETEXT`, CRLF line breaks).
pub fn copy_text(owner: HWND, text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let mut w: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().collect();
    w.push(0);
    unsafe {
        let mut opened = false;
        for _ in 0..20 {
            if OpenClipboard(owner) != 0 {
                opened = true;
                break;
            }
            Sleep(15);
        }
        if !opened {
            return false;
        }
        EmptyClipboard();
        let bytes = w.len() * 2;
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        let mut ok = false;
        if !h.is_null() {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                GlobalUnlock(h);
                ok = !SetClipboardData(CF_UNICODETEXT, h).is_null();
            }
            if !ok {
                windows_sys::Win32::Foundation::GlobalFree(h);
            }
        }
        CloseClipboard();
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prep_scale_limits() {
        assert_eq!(prep_scale(800, 600, 10000), 2.0);
        assert_eq!(prep_scale(1920, 1080, 10000), 1.0);
        assert!((prep_scale(20000, 1000, 10000) - 0.5).abs() < 1e-6);
        assert_eq!(prep_scale(0, 0, 0), 1.0);
    }
}
