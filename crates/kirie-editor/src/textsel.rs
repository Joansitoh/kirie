//! Recognized text (words with boxes in image coordinates) and word-range selection.
//!
//! Everything here is plain data and pure logic; the OCR engine lives in `ocr.rs`.

use std::ops::{Range, RangeInclusive};

use kirie_core::Rect;

/// Floating-point rectangle in image pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        RectF { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn union(&self, o: &RectF) -> RectF {
        let (l, t) = (self.x.min(o.x), self.y.min(o.y));
        let (r, b) = (self.right().max(o.right()), self.bottom().max(o.bottom()));
        RectF::new(l, t, r - l, b - t)
    }

    pub fn contains(&self, x: f32, y: f32, slop: f32) -> bool {
        x >= self.x - slop && x <= self.right() + slop && y >= self.y - slop && y <= self.bottom() + slop
    }

    /// Smallest integer rectangle covering this one, grown by `pad` on every side.
    pub fn outer(&self, pad: f32) -> Rect {
        Rect::from_ltrb(
            (self.x - pad).floor() as i32,
            (self.y - pad).floor() as i32,
            (self.right() + pad).ceil() as i32,
            (self.bottom() + pad).ceil() as i32,
        )
    }

    fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// Distance from `v` to the interval `[a, b]` (0 inside).
fn interval_dist(v: f32, a: f32, b: f32) -> f32 {
    if v < a {
        a - v
    } else if v > b {
        v - b
    } else {
        0.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    pub rect: RectF,
    /// Index of the line this word belongs to.
    pub line: usize,
}

/// OCR output in reading order: lines as the engine returned them, words left to right.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcrText {
    pub words: Vec<Word>,
    /// Word index range of each line.
    pub lines: Vec<Range<usize>>,
}

impl OcrText {
    /// Builds the structure from lines of `(text, box)` words; empty words and lines are dropped.
    pub fn from_lines(lines: Vec<Vec<(String, RectF)>>) -> Self {
        let mut out = OcrText::default();
        for line in lines {
            let start = out.words.len();
            let li = out.lines.len();
            for (text, rect) in line {
                let text = text.trim().to_string();
                if !text.is_empty() {
                    out.words.push(Word { text, rect, line: li });
                }
            }
            if out.words.len() > start {
                out.lines.push(start..out.words.len());
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Bounding box of a line.
    pub fn line_rect(&self, line: usize) -> Option<RectF> {
        let r = self.lines.get(line)?.clone();
        self.words[r].iter().map(|w| w.rect).reduce(|a, b| a.union(&b))
    }

    /// Word under a point (boxes grown by `slop`).
    pub fn word_at(&self, x: f32, y: f32, slop: f32) -> Option<usize> {
        self.words.iter().position(|w| w.rect.contains(x, y, slop))
    }

    /// Word closest to a point: the nearest line first (vertically, then horizontally), then
    /// the nearest word on that line. Used while drag-selecting between words.
    pub fn nearest_word(&self, x: f32, y: f32) -> Option<usize> {
        let mut best: Option<(f32, f32, usize)> = None;
        for li in 0..self.lines.len() {
            let Some(r) = self.line_rect(li) else { continue };
            let vd = interval_dist(y, r.y, r.bottom());
            let hd = interval_dist(x, r.x, r.right());
            let better = match best {
                None => true,
                Some((bv, bh, _)) => vd < bv - 0.01 || ((vd - bv).abs() <= 0.01 && hd < bh),
            };
            if better {
                best = Some((vd, hd, li));
            }
        }
        let (_, _, li) = best?;
        let range = self.lines[li].clone();
        let mut pick = range.start;
        let mut pick_d = f32::MAX;
        for i in range {
            let r = self.words[i].rect;
            let d = interval_dist(x, r.x, r.right());
            if d < pick_d {
                pick_d = d;
                pick = i;
            }
        }
        Some(pick)
    }

    /// Text of a word range in reading order: words joined by spaces, lines by newlines. Words
    /// for which `skip` returns `true` (e.g. hidden under a redaction) are left out.
    pub fn text_of(&self, range: RangeInclusive<usize>, skip: impl Fn(&Word) -> bool) -> String {
        let mut out = String::new();
        let mut last_line: Option<usize> = None;
        for i in range {
            let Some(w) = self.words.get(i) else { break };
            if skip(w) {
                continue;
            }
            match last_line {
                Some(l) if l == w.line => out.push(' '),
                Some(_) => out.push('\n'),
                None => {}
            }
            out.push_str(&w.text);
            last_line = Some(w.line);
        }
        out
    }

    /// One box per line covering the words of `range` on that line.
    pub fn range_boxes(&self, range: RangeInclusive<usize>) -> Vec<RectF> {
        let mut out: Vec<(usize, RectF)> = Vec::new();
        for i in range {
            let Some(w) = self.words.get(i) else { break };
            match out.last_mut() {
                Some((l, r)) if *l == w.line => *r = r.union(&w.rect),
                _ => out.push((w.line, w.rect)),
            }
        }
        out.into_iter().map(|(_, r)| r).collect()
    }
}

/// Inclusive word range between a selection anchor and focus, in reading order.
pub fn ordered(anchor: usize, focus: usize) -> RangeInclusive<usize> {
    anchor.min(focus)..=anchor.max(focus)
}

/// `true` if the centre of `r` lies inside any of `boxes`.
pub fn covered(r: &RectF, boxes: &[Rect]) -> bool {
    let (cx, cy) = r.center();
    boxes.iter().any(|b| cx >= b.x as f32 && cx <= b.right() as f32 && cy >= b.y as f32 && cy <= b.bottom() as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two lines: "Hello brave world" / "second line".
    fn sample() -> OcrText {
        let w = |t: &str, x: f32, y: f32| (t.to_string(), RectF::new(x, y, 30.0, 10.0));
        OcrText::from_lines(vec![
            vec![w("Hello", 0.0, 0.0), w("brave", 40.0, 0.0), w("world", 80.0, 0.0)],
            vec![],
            vec![w("second", 0.0, 20.0), w(" ", 30.0, 20.0), w("line", 40.0, 20.0)],
        ])
    }

    #[test]
    fn builds_lines_and_drops_empty_words() {
        let t = sample();
        assert_eq!(t.words.len(), 5);
        assert_eq!(t.lines, vec![0..3, 3..5]);
        assert_eq!(t.words[4].line, 1);
    }

    #[test]
    fn selection_is_ordered_both_ways() {
        assert_eq!(ordered(4, 1), 1..=4);
        assert_eq!(ordered(1, 4), 1..=4);
        assert_eq!(ordered(2, 2), 2..=2);
    }

    #[test]
    fn text_follows_reading_order() {
        let t = sample();
        assert_eq!(t.text_of(ordered(4, 1), |_| false), "brave world\nsecond line");
        assert_eq!(t.text_of(0..=4, |w| w.text == "world"), "Hello brave\nsecond line");
        assert_eq!(t.text_of(3..=9, |_| false), "second line");
    }

    #[test]
    fn hit_testing() {
        let t = sample();
        assert_eq!(t.word_at(45.0, 5.0, 0.0), Some(1));
        assert_eq!(t.word_at(35.0, 5.0, 0.0), None);
        // Between words, the nearest one on the nearest line wins.
        assert_eq!(t.nearest_word(33.0, 5.0), Some(0));
        assert_eq!(t.nearest_word(37.0, 5.0), Some(1));
        assert_eq!(t.nearest_word(200.0, 22.0), Some(4));
        assert_eq!(t.nearest_word(10.0, 14.0), Some(0));
        assert_eq!(t.nearest_word(10.0, 17.0), Some(3));
    }

    #[test]
    fn boxes_per_line() {
        let t = sample();
        let b = t.range_boxes(1..=3);
        assert_eq!(b, vec![RectF::new(40.0, 0.0, 70.0, 10.0), RectF::new(0.0, 20.0, 30.0, 10.0)]);
        assert!(covered(&t.words[1].rect, &[Rect::new(38, 0, 40, 12)]));
        assert!(!covered(&t.words[0].rect, &[Rect::new(38, 0, 40, 12)]));
    }
}
