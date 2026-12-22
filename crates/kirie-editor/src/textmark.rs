//! Text and numbered steps drawn on the image, and the text being typed.
//!
//! Glyphs are rasterized once, at image resolution, into a coverage mask that the document then
//! blends like any other mark, so zooming, undo and export need no font.

use std::ops::Range;

use kirie_core::raster::{Canvas, Mask};
use kirie_core::text::{Align, TextRenderer, SEMIBOLD};
use kirie_core::{Color, Rect};

use crate::doc::{InkKind, Layer};

const WEIGHT: i32 = SEMIBOLD;
/// Largest side of a text block, in pixels.
const MAX_SIDE: i32 = 16_384;
/// Longest text, in bytes.
const MAX_TEXT: usize = 8_000;

/// Black or white, whichever reads better next to `c`.
pub fn contrast(c: Color) -> Color {
    if c.luma() > 0.55 {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

fn line_height(tr: &mut TextRenderer, size: i32) -> i32 {
    tr.measure("Ág", size, WEIGHT).1.max(1)
}

/// Horizontal advance of `s` (trailing spaces included).
fn advance(tr: &mut TextRenderer, s: &str, size: i32) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let bar = tr.measure("|", size, WEIGHT).0;
    tr.measure(&format!("{s}|"), size, WEIGHT).0 - bar
}

/// Width and height of a block of lines.
fn block_size(tr: &mut TextRenderer, text: &str, size: i32) -> (i32, i32) {
    let mut w = 0;
    let mut lines = 0;
    for l in text.split('\n') {
        w = w.max(advance(tr, l, size));
        lines += 1;
    }
    (w.min(MAX_SIDE), (lines * line_height(tr, size)).min(MAX_SIDE))
}

/// Coverage of `text` with its top-left corner at `pos`. `color` only matters for how strongly
/// thin strokes are covered (dark text gets a little more).
fn glyph_mask(tr: &mut TextRenderer, text: &str, size: i32, color: Color, pos: (i32, i32)) -> Mask {
    let lh = line_height(tr, size);
    let (tw, h) = block_size(tr, text, size);
    // Room for glyphs that reach past their advance.
    let w = tw + size / 4 + 2;
    let mut px = vec![0u32; (w * h) as usize];
    {
        let mut c = Canvas::new(&mut px, w, h);
        for (i, l) in text.split('\n').enumerate() {
            let r = Rect::new(0, i as i32 * lh, w, lh);
            tr.draw(&mut c, l, r, size, WEIGHT, color.with_alpha(255), Align::Left);
        }
    }
    Mask { rect: Rect::new(pos.0, pos.1, w, h), data: px.iter().map(|p| (p >> 24) as u8).collect() }
}

/// The part of `m` inside `limit`.
fn clip_mask(m: &Mask, limit: Rect) -> Mask {
    let r = m.rect.intersect(&limit);
    let mut out = Mask::new(r);
    let w = r.w.max(0) as usize;
    for y in 0..r.h.max(0) {
        let from = ((r.y + y - m.rect.y) * m.rect.w + (r.x - m.rect.x)) as usize;
        let to = y as usize * w;
        out.data[to..to + w].copy_from_slice(&m.data[from..from + w]);
    }
    out
}

/// Distance from a point to a rectangle (0 inside).
pub fn rect_distance(r: Rect, x: f32, y: f32) -> f32 {
    let dx = (r.x as f32 - x).max(x - r.right() as f32).max(0.0);
    let dy = (r.y as f32 - y).max(y - r.bottom() as f32).max(0.0);
    dx.hypot(dy)
}

// --- Text --------------------------------------------------------------------------------------

/// A block of text on the image.
#[derive(Clone, Debug)]
pub struct TextMark {
    pub text: String,
    pub color: Color,
    /// Fill a box behind the text with the contrasting colour.
    pub background: bool,
    /// Font size in image pixels.
    pub size: i32,
    /// Top-left corner of the first line, in image pixels.
    pub pos: (i32, i32),
    /// Text width (the mask is a little wider).
    width: i32,
    mask: Mask,
}

impl PartialEq for TextMark {
    /// The mask follows from the other fields.
    fn eq(&self, o: &Self) -> bool {
        self.text == o.text
            && self.color == o.color
            && self.background == o.background
            && self.size == o.size
            && self.pos == o.pos
    }
}

impl TextMark {
    pub fn new(
        tr: &mut TextRenderer,
        text: String,
        color: Color,
        background: bool,
        size: i32,
        pos: (i32, i32),
    ) -> TextMark {
        let (width, _) = block_size(tr, &text, size);
        let mask = glyph_mask(tr, &text, size, color, pos);
        TextMark { text, color, background, size, pos, width, mask }
    }

    /// Box around the text, with the margin its background takes.
    pub fn frame(&self) -> Rect {
        let (px, py) = (self.size / 3 + 1, self.size / 8 + 1);
        Rect::new(self.pos.0 - px, self.pos.1 - py, self.width + 2 * px, self.mask.rect.h + 2 * py)
    }

    /// Everything the mark may paint.
    pub fn bounds(&self) -> Rect {
        self.frame().union(&self.mask.rect)
    }

    pub fn distance(&self, x: f32, y: f32) -> f32 {
        rect_distance(self.frame(), x, y)
    }

    pub fn layers(&self, limit: Rect) -> Vec<Layer> {
        let mut v = Vec::with_capacity(2);
        if self.background {
            let r = self.frame();
            let mut m = Mask::new(r.intersect(&limit));
            m.fill_round_rect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, self.size as f32 / 5.0);
            v.push((m, InkKind::Pen, contrast(self.color)));
        }
        v.push((clip_mask(&self.mask, limit), InkKind::Pen, self.color));
        v
    }
}

// --- Numbered steps ----------------------------------------------------------------------------

/// A numbered circle.
#[derive(Clone, Debug)]
pub struct Step {
    pub n: u32,
    pub color: Color,
    pub center: (f32, f32),
    /// Radius of the coloured disc, in image pixels.
    pub radius: f32,
    digits: Mask,
}

impl PartialEq for Step {
    fn eq(&self, o: &Self) -> bool {
        self.n == o.n && self.color == o.color && self.center == o.center && self.radius == o.radius
    }
}

impl Step {
    pub fn new(tr: &mut TextRenderer, n: u32, color: Color, center: (f32, f32), radius: f32) -> Step {
        let label = n.to_string();
        let k = match label.len() {
            1 => 1.25,
            2 => 1.05,
            _ => 0.8,
        };
        let size = ((radius * k).round() as i32).max(5);
        let (w, h) = block_size(tr, &label, size);
        let pos = ((center.0 - w as f32 / 2.0).round() as i32, (center.1 - h as f32 / 2.0).round() as i32);
        let digits = glyph_mask(tr, &label, size, contrast(color), pos);
        Step { n, color, center, radius, digits }
    }

    /// Radius with the thin contrasting rim.
    fn outer(&self) -> f32 {
        self.radius + (self.radius / 9.0).max(1.0)
    }

    pub fn bounds(&self) -> Rect {
        let (r, (x, y)) = (self.outer(), self.center);
        let disc = Rect::from_ltrb(
            (x - r).floor() as i32,
            (y - r).floor() as i32,
            (x + r).ceil() as i32,
            (y + r).ceil() as i32,
        );
        disc.inflate(1).union(&self.digits.rect)
    }

    pub fn distance(&self, x: f32, y: f32) -> f32 {
        ((x - self.center.0).hypot(y - self.center.1) - self.radius).max(0.0)
    }

    pub fn layers(&self, limit: Rect) -> Vec<Layer> {
        let r = self.bounds().intersect(&limit);
        let (cx, cy) = self.center;
        let mut rim = Mask::new(r);
        rim.disc(cx, cy, self.outer());
        let mut disc = Mask::new(r);
        disc.disc(cx, cy, self.radius);
        let ink = contrast(self.color);
        vec![
            (rim, InkKind::Pen, ink),
            (disc, InkKind::Pen, self.color),
            (clip_mask(&self.digits, limit), InkKind::Pen, ink),
        ]
    }
}

// --- Typing ------------------------------------------------------------------------------------

/// Text being typed on the canvas.
pub struct TextEdit {
    pub text: String,
    /// Caret position, as a byte offset into `text` (always at a character boundary).
    pub caret: usize,
    pub color: Color,
    pub background: bool,
    pub size: i32,
    pub pos: (i32, i32),
    /// Document item being edited again; `None` for new text.
    pub replaces: Option<usize>,
    /// The image without that item.
    pub base: Option<Vec<u32>>,
    /// Image area the preview occupies.
    pub shown: Rect,
    /// First half of a surrogate pair, waiting for the second.
    high: Option<u16>,
}

impl TextEdit {
    pub fn new(color: Color, background: bool, size: i32, pos: (i32, i32)) -> TextEdit {
        TextEdit {
            text: String::new(),
            caret: 0,
            color,
            background,
            size,
            pos,
            replaces: None,
            base: None,
            shown: Rect::default(),
            high: None,
        }
    }

    /// New text whose first line is centred on the clicked height.
    pub fn at_click(tr: &mut TextRenderer, color: Color, background: bool, size: i32, x: f32, y: f32) -> TextEdit {
        let top = y.round() as i32 - line_height(tr, size) / 2;
        TextEdit::new(color, background, size, (x.round() as i32, top))
    }

    /// Edits item `index` again; `base` is the image without it.
    pub fn again(m: &TextMark, index: usize, base: Vec<u32>) -> TextEdit {
        let mut e = TextEdit::new(m.color, m.background, m.size, m.pos);
        e.text = m.text.clone();
        e.caret = e.text.len();
        e.replaces = Some(index);
        e.base = Some(base);
        e.shown = m.bounds();
        e
    }

    pub fn mark(&self, tr: &mut TextRenderer) -> TextMark {
        TextMark::new(tr, self.text.clone(), self.color, self.background, self.size, self.pos)
    }

    /// Box around the text (or around the caret while there is none).
    pub fn frame(&self, tr: &mut TextRenderer) -> Rect {
        let (w, h) = block_size(tr, &self.text, self.size);
        let (px, py) = (self.size / 3 + 1, self.size / 8 + 1);
        Rect::new(self.pos.0 - px, self.pos.1 - py, w.max(self.size / 2) + 2 * px, h + 2 * py)
    }

    /// Inserts text at the caret. Line breaks are kept, tabs become spaces and other control
    /// characters are dropped.
    pub fn insert(&mut self, s: &str) -> bool {
        let clean: String = s
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ")
            .chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .collect();
        if clean.is_empty() || self.text.len() + clean.len() > MAX_TEXT {
            return false;
        }
        self.text.insert_str(self.caret, &clean);
        self.caret += clean.len();
        true
    }

    /// One UTF-16 unit from `WM_CHAR`. Control characters (Enter, Backspace, Ctrl+letter) come
    /// as key presses too and are handled there.
    pub fn insert_unit(&mut self, unit: u16) -> bool {
        match unit {
            0xD800..=0xDBFF => {
                self.high = Some(unit);
                false
            }
            0xDC00..=0xDFFF => {
                let Some(h) = self.high.take() else { return false };
                match char::decode_utf16([h, unit]).next() {
                    Some(Ok(c)) => self.insert(c.encode_utf8(&mut [0; 4])),
                    _ => false,
                }
            }
            _ => {
                self.high = None;
                match char::from_u32(unit as u32) {
                    Some(c) if !c.is_control() => self.insert(c.encode_utf8(&mut [0; 4])),
                    _ => false,
                }
            }
        }
    }

    fn before(&self) -> usize {
        self.text[..self.caret].char_indices().next_back().map(|(i, _)| i).unwrap_or(0)
    }

    fn after(&self) -> usize {
        self.text[self.caret..].chars().next().map(|c| self.caret + c.len_utf8()).unwrap_or(self.caret)
    }

    pub fn backspace(&mut self) {
        let p = self.before();
        self.text.replace_range(p..self.caret, "");
        self.caret = p;
    }

    pub fn delete(&mut self) {
        let n = self.after();
        self.text.replace_range(self.caret..n, "");
    }

    pub fn left(&mut self) {
        self.caret = self.before();
    }

    pub fn right(&mut self) {
        self.caret = self.after();
    }

    /// Byte range of every line, without its line break.
    fn lines(&self) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut start = 0;
        for l in self.text.split('\n') {
            out.push(start..start + l.len());
            start += l.len() + 1;
        }
        out
    }

    /// Line of the caret.
    fn line(&self) -> usize {
        self.text[..self.caret].matches('\n').count()
    }

    pub fn home(&mut self) {
        let l = self.line();
        if let Some(r) = self.lines().get(l) {
            self.caret = r.start;
        }
    }

    pub fn end(&mut self) {
        let l = self.line();
        if let Some(r) = self.lines().get(l) {
            self.caret = r.end;
        }
    }

    /// Caret as `(x, top, height)` in image pixels.
    pub fn caret_box(&self, tr: &mut TextRenderer) -> (i32, i32, i32) {
        let lh = line_height(tr, self.size);
        let l = self.line();
        let start = self.lines().get(l).map(|r| r.start).unwrap_or(0);
        let x = advance(tr, &self.text[start..self.caret], self.size);
        (self.pos.0 + x, self.pos.1 + l as i32 * lh, lh)
    }

    /// Puts the caret on `line`, at the character boundary closest to `x` (image pixels).
    fn place(&mut self, tr: &mut TextRenderer, line: usize, x: i32) {
        let Some(r) = self.lines().get(line).cloned() else { return };
        let s = &self.text[r.clone()];
        let mut best = (i32::MAX, r.start);
        for i in s.char_indices().map(|(i, _)| i).chain([s.len()]) {
            let d = (self.pos.0 + advance(tr, &s[..i], self.size) - x).abs();
            if d < best.0 {
                best = (d, r.start + i);
            }
        }
        self.caret = best.1;
    }

    /// Moves the caret one line up (`-1`) or down (`1`).
    pub fn vertical(&mut self, tr: &mut TextRenderer, dir: i32) {
        let to = self.line() as i32 + dir;
        if to >= 0 && (to as usize) < self.lines().len() {
            let (x, _, _) = self.caret_box(tr);
            self.place(tr, to as usize, x);
        }
    }

    /// Puts the caret where the text was clicked (image pixels).
    pub fn click(&mut self, tr: &mut TextRenderer, x: f32, y: f32) {
        let lh = line_height(tr, self.size);
        let last = self.lines().len() as i32 - 1;
        let line = (y.floor() as i32 - self.pos.1).div_euclid(lh).clamp(0, last.max(0));
        self.place(tr, line as usize, x.round() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(s: &str) -> TextEdit {
        let mut e = TextEdit::new(Color::BLACK, false, 20, (10, 10));
        e.insert(s);
        e
    }

    #[test]
    fn typing_and_deleting() {
        let mut e = edit("ab");
        e.left();
        assert!(e.insert_unit('á' as u16));
        assert_eq!((e.text.as_str(), e.caret), ("aáb", 3));
        e.backspace();
        e.delete();
        assert_eq!((e.text.as_str(), e.caret), ("a", 1));
        e.delete();
        e.backspace();
        e.backspace();
        assert_eq!((e.text.as_str(), e.caret), ("", 0));
    }

    #[test]
    fn surrogate_pairs_join_and_controls_are_dropped() {
        let mut e = edit("");
        assert!(!e.insert_unit(0xD83D));
        assert!(e.insert_unit(0xDE00));
        assert_eq!(e.text, "\u{1F600}");
        assert!(!e.insert_unit(0xDE00));
        assert!(!e.insert_unit(8));
        assert!(!e.insert_unit(13));
        assert!(e.insert("a\r\n\tb\u{7}"));
        assert_eq!(e.text, "\u{1F600}a\n    b");
    }

    #[test]
    fn home_and_end_stay_on_the_line() {
        let mut e = edit("one\ntwo\n");
        assert_eq!(e.line(), 2);
        e.left();
        e.home();
        assert_eq!(e.caret, 4);
        e.end();
        assert_eq!(e.caret, 7);
        assert_eq!(e.lines(), vec![0..3, 4..7, 8..8]);
    }

    #[test]
    fn text_covers_its_bounds_and_is_hit() {
        let mut tr = TextRenderer::new();
        let m = edit("Hola\nmundo").mark(&mut tr);
        let b = m.bounds();
        assert!(b.contains(10, 10) && b.w > 20 && b.h > 30);
        assert_eq!(m.distance(15.0, 20.0), 0.0);
        assert!(m.distance(b.right() as f32 + 30.0, 20.0) > 20.0);
        // Layers never leave the image.
        let limit = Rect::new(0, 0, 20, 20);
        for (mask, _, _) in m.layers(limit) {
            assert_eq!(mask.rect.intersect(&limit), mask.rect);
            assert_eq!(mask.data.len(), (mask.rect.w * mask.rect.h) as usize);
        }
    }

    #[test]
    fn caret_follows_clicks() {
        let mut tr = TextRenderer::new();
        let mut e = edit("one\ntwo");
        e.click(&mut tr, 0.0, 0.0);
        assert_eq!(e.caret, 0);
        e.vertical(&mut tr, 1);
        assert_eq!(e.caret, 4);
        e.vertical(&mut tr, 1);
        assert_eq!(e.caret, 4);
        e.click(&mut tr, 9_000.0, 12.0);
        assert_eq!(e.caret, 3);
    }

    #[test]
    fn step_is_a_disc() {
        let mut tr = TextRenderer::new();
        let s = Step::new(&mut tr, 12, Color::hex(0xE81224), (50.0, 50.0), 14.0);
        assert!(s.bounds().contains(50, 50));
        assert_eq!(s.distance(52.0, 48.0), 0.0);
        assert!(s.distance(80.0, 50.0) > 10.0);
        assert_eq!(s.layers(Rect::new(0, 0, 100, 100)).len(), 3);
    }
}
