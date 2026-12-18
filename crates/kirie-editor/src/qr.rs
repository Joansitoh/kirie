//! QR codes in text captures: decoded with `rqrr` (pure Rust) from a greyscale copy of the snip.
//!
//! Runs on the text capture's worker thread before OCR: when a code is found its content goes
//! to the clipboard instead of the recognized text.

use std::ptr::{null, null_mut};

use kirie_core::win::wide;
use kirie_core::Image;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Snips up to this size (longest side) are also scanned at 2× when nothing is found at 1×:
/// small on-screen codes can have modules only one or two pixels wide.
const UPSCALE_MAX: usize = 1200;

/// Decodes every QR code of `img`, top to bottom and left to right, without duplicates.
pub fn decode(img: &Image) -> Vec<String> {
    if img.is_empty() {
        return Vec::new();
    }
    let (w, h) = (img.width as usize, img.height as usize);
    let grey = luma(img);
    let mut out = scan(&grey, w, h, 1, false);
    if out.is_empty() {
        // Light modules on a dark background (dark themes).
        out = scan(&grey, w, h, 1, true);
    }
    if out.is_empty() && w.max(h) <= UPSCALE_MAX {
        out = scan(&grey, w, h, 2, false);
    }
    out
}

/// Luminance of every pixel, composited over white (transparent areas of freeform snips).
fn luma(img: &Image) -> Vec<u8> {
    img.pixels
        .iter()
        .map(|&p| {
            let a = p >> 24;
            let white = 255 - a;
            let (r, g, b) = (((p >> 16) & 0xFF) + white, ((p >> 8) & 0xFF) + white, (p & 0xFF) + white);
            ((r.min(255) * 77 + g.min(255) * 150 + b.min(255) * 29) >> 8) as u8
        })
        .collect()
}

/// One detection pass, the image scaled by `k` (nearest neighbour) and optionally inverted.
fn scan(grey: &[u8], w: usize, h: usize, k: usize, invert: bool) -> Vec<String> {
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(w * k, h * k, |x, y| {
        let v = grey[(y / k) * w + x / k];
        if invert {
            255 - v
        } else {
            v
        }
    });
    let mut found: Vec<((i32, i32), String)> = Vec::new();
    for grid in prepared.detect_grids() {
        let mut bytes = Vec::new();
        if grid.decode_to(&mut bytes).is_err() {
            continue;
        }
        // Codes are meant to be UTF-8; anything else is shown as best we can.
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if text.trim().is_empty() || found.iter().any(|(_, t)| *t == text) {
            continue;
        }
        let tl = grid.bounds[0];
        found.push(((tl.y, tl.x), text));
    }
    found.sort_by_key(|(pos, _)| *pos);
    found.into_iter().map(|(_, t)| t).collect()
}

/// `true` for a single `http://` or `https://` address with a host (no spaces or control
/// characters), the only kind of QR content Kirie offers to open.
pub fn is_web_url(s: &str) -> bool {
    let s = s.trim();
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    let rest = match lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")) {
        Some(r) => r,
        None => return false,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    !host.is_empty() && !host.starts_with('.') && !host.ends_with('.')
}

/// Opens a web address with the default browser. Anything that is not an http(s) URL is
/// ignored, so a QR code can never launch a program or a file.
pub fn open_url(url: &str) -> bool {
    let url = url.trim();
    if !is_web_url(url) {
        return false;
    }
    let (op, target) = (wide("open"), wide(url));
    let r = unsafe { ShellExecuteW(null_mut(), op.as_ptr(), target.as_ptr(), null(), null(), SW_SHOWNORMAL) };
    // ShellExecute reports success with a value above 32.
    r as usize > 32
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirie_core::Color;

    #[test]
    fn web_urls() {
        assert!(is_web_url("https://example.com"));
        assert!(is_web_url("http://example.com/path?q=1#frag"));
        assert!(is_web_url("  HTTPS://Example.org/a  "));
        assert!(is_web_url("https://user@example.com:8080/x"));
        assert!(is_web_url("http://192.168.0.10:8000"));
    }

    #[test]
    fn not_web_urls() {
        assert!(!is_web_url(""));
        assert!(!is_web_url("example.com"));
        assert!(!is_web_url("ftp://example.com"));
        assert!(!is_web_url("https://"));
        assert!(!is_web_url("https:///path"));
        assert!(!is_web_url("https://example.com/a b"));
        assert!(!is_web_url("https://example.com\nhttps://example.net"));
        assert!(!is_web_url("WIFI:S:example;T:WPA;P:secret;;"));
        assert!(!is_web_url("file:///C:/Windows/notepad.exe"));
        assert!(!is_web_url("javascript:alert(1)"));
    }

    #[test]
    fn luma_over_white() {
        let img = Image { width: 3, height: 1, pixels: vec![0, Color::BLACK.premul(), Color::WHITE.premul()] };
        assert_eq!(luma(&img), vec![255, 0, 255]);
    }

    #[test]
    fn blank_image_has_no_codes() {
        assert!(decode(&Image::filled(64, 64, Color::WHITE)).is_empty());
        assert!(decode(&Image::default()).is_empty());
    }
}
