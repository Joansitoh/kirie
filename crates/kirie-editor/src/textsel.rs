//! Recognized text (words with boxes in image coordinates) and word-range selection.
//!
//! Everything here is plain data and pure logic; the OCR engine lives in `ocr.rs` and the image
//! preparation in `ocr_prep.rs`.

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

/// A line as the engine returns it: words with their boxes.
pub type Line = Vec<(String, RectF)>;

fn line_box(line: &Line) -> Option<RectF> {
    line.iter().map(|(_, r)| *r).reduce(|a, b| a.union(&b))
}

/// `true` when two boxes are on the same line of text: each one's middle is at the height of the
/// other.
fn same_row(a: &RectF, b: &RectF) -> bool {
    let (ca, cb) = (a.center().1, b.center().1);
    ca > b.y && ca < b.bottom() && cb > a.y && cb < a.bottom()
}

fn sort_by_x(line: &mut Line) {
    line.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
}

/// Adds a line found later: to the line it is part of, or before the first one below it.
pub fn insert_line(lines: &mut Vec<Line>, words: Line) {
    let Some(b) = line_box(&words) else { return };
    let part_of = lines.iter().position(|l| {
        line_box(l).is_some_and(|a| {
            let gap = (b.x - a.right()).max(a.x - b.right());
            same_row(&a, &b) && gap < a.h.max(b.h) * 2.0
        })
    });
    if let Some(i) = part_of {
        lines[i].extend(words);
        sort_by_x(&mut lines[i]);
        return;
    }
    // Lines in another column do not count.
    let below = lines
        .iter()
        .position(|l| line_box(l).is_some_and(|a| a.center().1 > b.center().1 && a.x < b.right() && b.x < a.right()));
    lines.insert(below.unwrap_or(lines.len()), words);
}

/// The engine splits a line at wide spaces ("Subtotal: 87,45    Shipping: 4,99"): puts the parts
/// that follow each other closely back together. Far apart ones are columns and stay split.
pub fn join_split_lines(lines: &mut Vec<Line>) {
    let mut i = 0;
    while i < lines.len() {
        let next = line_box(&lines[i]).and_then(|a| {
            (0..lines.len()).filter(|&j| j != i).find(|&j| {
                line_box(&lines[j]).is_some_and(|b| {
                    let gap = b.x - a.right();
                    same_row(&a, &b) && gap > -a.h * 0.5 && gap < a.h.max(b.h) * 1.5
                })
            })
        });
        let Some(j) = next else {
            i += 1;
            continue;
        };
        let more = lines.remove(j);
        if j < i {
            i -= 1;
        }
        lines[i].extend(more);
        sort_by_x(&mut lines[i]);
    }
}

/// OCR output in reading order: lines as the engine returned them, words left to right.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcrText {
    pub words: Vec<Word>,
    /// Word index range of each line.
    pub lines: Vec<Range<usize>>,
    /// Character width when the text is in a fixed-width font (code, a terminal): spaces and
    /// indentation are then kept.
    pub mono: Option<f32>,
}

/// Width of a character if the words come from a fixed-width font. In one, width divided by
/// length is nearly the same for every word; in the others it varies more than twice as much.
fn mono_advance(words: &[Word]) -> Option<f32> {
    let mut adv: Vec<f32> = words
        .iter()
        .filter_map(|w| {
            let n = w.text.chars().count();
            (n >= 4).then_some(w.rect.w / n as f32)
        })
        .collect();
    if adv.len() < 6 {
        return None;
    }
    let median = |v: &mut Vec<f32>| {
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    };
    let m = median(&mut adv);
    let mut dev: Vec<f32> = adv.iter().map(|a| (a - m).abs()).collect();
    (m > 0.0 && median(&mut dev) / m < 0.035).then_some(m)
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
        out.mono = mono_advance(&out.words);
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
    /// for which `skip` returns `true` (e.g. hidden under a redaction) are left out. Text in a
    /// fixed-width font keeps its indentation and alignment.
    pub fn text_of(&self, range: RangeInclusive<usize>, skip: impl Fn(&Word) -> bool) -> String {
        let words: Vec<&Word> = range.map_while(|i| self.words.get(i)).filter(|w| !skip(w)).collect();
        // Left edge the indentation is measured from.
        let left = words.iter().map(|w| w.rect.x).fold(f32::MAX, f32::min);
        let mut out = String::new();
        let mut last: Option<&Word> = None;
        for w in words {
            let same = last.filter(|l| l.line == w.line);
            if last.is_some() && same.is_none() {
                out.push('\n');
            }
            let spaces = match (same, self.mono) {
                // Boxes hug the letters, so gaps look a little wider than they are.
                (Some(l), Some(adv)) => (((w.rect.x - l.rect.right()) / adv + 0.15) as usize).clamp(1, 200),
                (Some(_), None) => 1,
                (None, Some(adv)) => (((w.rect.x - left) / adv).round() as usize).min(200),
                (None, None) => 0,
            };
            out.push_str(&" ".repeat(spaces));
            out.push_str(&w.text);
            last = Some(w);
        }
        out
    }

    /// The words of `range` as a table: cells separated by tabs, rows by newlines, ready to paste
    /// into a spreadsheet. `None` when they are not laid out in columns.
    pub fn table_of(&self, range: RangeInclusive<usize>, skip: impl Fn(&Word) -> bool) -> Option<String> {
        let mut words: Vec<&Word> = range.map_while(|i| self.words.get(i)).filter(|w| !skip(w)).collect();
        words.sort_by(|a, b| a.rect.center().1.total_cmp(&b.rect.center().1));
        // Rows, top to bottom; each one is split into cells at wide gaps.
        let mut rows: Vec<(RectF, Vec<&Word>)> = Vec::new();
        for w in words {
            match rows.last_mut() {
                Some((r, row)) if same_row(r, &w.rect) => row.push(w),
                _ => rows.push((w.rect, vec![w])),
            }
        }
        let rows: Vec<Vec<(RectF, String)>> = rows
            .into_iter()
            .map(|(_, mut row)| {
                row.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
                let mut cells: Vec<(RectF, String)> = Vec::new();
                for w in row {
                    match cells.last_mut() {
                        Some((r, text)) if w.rect.x - r.right() < r.h.max(w.rect.h) * 1.3 => {
                            *r = r.union(&w.rect);
                            text.push(' ');
                            text.push_str(&w.text);
                        }
                        _ => cells.push((w.rect, w.text.clone())),
                    }
                }
                cells
            })
            .collect();
        if rows.iter().filter(|r| r.len() >= 2).count() < 2 {
            return None;
        }
        // Columns: cells of different rows that overlap sideways. Titles across the whole table
        // (rows of one cell) would join every column, so they only take part afterwards.
        let mut cols: Vec<(f32, f32)> = Vec::new();
        for (r, _) in rows.iter().filter(|r| r.len() >= 2).flatten() {
            let mut span = (r.x, r.right());
            cols.retain(|c| {
                let apart = c.1 <= span.0 || c.0 >= span.1;
                if !apart {
                    span = (span.0.min(c.0), span.1.max(c.1));
                }
                apart
            });
            cols.push(span);
        }
        cols.sort_by(|a, b| a.0.total_cmp(&b.0));
        if cols.len() < 2 {
            return None;
        }
        let mut out = String::new();
        for (i, row) in rows.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let mut line = vec![String::new(); cols.len()];
            for (r, text) in row {
                let c = cols.iter().position(|c| r.x < c.1).unwrap_or(cols.len() - 1);
                if !line[c].is_empty() {
                    line[c].push(' ');
                }
                line[c].push_str(text);
            }
            out.push_str(line.join("\t").trim_end_matches('\t'));
        }
        Some(out)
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

    fn at(t: &str, x: f32, y: f32, w: f32) -> (String, RectF) {
        (t.to_string(), RectF::new(x, y, w, 10.0))
    }

    #[test]
    fn late_lines_go_where_they_belong() {
        let mut l = vec![vec![at("one", 0.0, 0.0, 30.0)], vec![at("three", 0.0, 40.0, 50.0)]];
        insert_line(&mut l, vec![at("two", 0.0, 20.0, 30.0)]);
        insert_line(&mut l, vec![at("zero", 0.0, 60.0, 30.0)]);
        // The start of a line that was only read in part.
        insert_line(&mut l, vec![at("is", 35.0, 1.0, 10.0)]);
        insert_line(&mut l, Vec::new());
        let t = OcrText::from_lines(l);
        assert_eq!(t.text_of(0..=9, |_| false), "one is\ntwo\nthree\nzero");
    }

    #[test]
    fn close_parts_are_joined_and_columns_are_not() {
        let mut l = vec![
            vec![at("total:", 0.0, 0.0, 40.0)],
            vec![at("left", 0.0, 20.0, 30.0)],
            vec![at("87", 52.0, 0.0, 12.0)],
            vec![at("right", 200.0, 20.0, 30.0)],
        ];
        join_split_lines(&mut l);
        assert_eq!(l.len(), 3);
        assert_eq!(OcrText::from_lines(l).text_of(0..=9, |_| false), "total: 87\nleft\nright");
    }

    #[test]
    fn code_keeps_its_indentation() {
        // 7 px per character; boxes hug the letters.
        let m = |t: &str, col: usize, y: f32| at(t, col as f32 * 7.0 + 0.5, y, t.len() as f32 * 7.0 - 1.0);
        let t = OcrText::from_lines(vec![
            vec![m("while", 0, 0.0), m("ready", 6, 0.0)],
            vec![m("first", 4, 16.0), m("second", 11, 16.0)],
            vec![m("return", 8, 32.0), m("value", 15, 32.0)],
        ]);
        assert!(t.mono.is_some());
        assert_eq!(t.text_of(0..=5, |_| false), "while ready\n    first  second\n        return value");
        // One line on its own starts at its first word.
        assert_eq!(t.text_of(4..=5, |_| false), "return value");
        assert!(sample().mono.is_none());
    }

    #[test]
    fn tables_become_tab_separated() {
        let t = OcrText::from_lines(vec![
            vec![at("Orders", 0.0, 0.0, 40.0), at("2026", 45.0, 0.0, 30.0)],
            vec![at("Item", 0.0, 20.0, 25.0)],
            vec![at("Desk", 0.0, 40.0, 25.0), at("lamp", 29.0, 40.0, 25.0)],
            vec![at("Price", 100.0, 20.0, 30.0)],
            vec![at("12,50", 102.0, 40.0, 30.0), at("€", 135.0, 40.0, 6.0)],
            vec![at("9,00", 104.0, 60.0, 25.0)],
        ]);
        let table = t.table_of(0..=99, |_| false);
        assert_eq!(table.as_deref(), Some("Orders 2026\nItem\tPrice\nDesk lamp\t12,50 €\n\t9,00"));
        assert_eq!(sample().table_of(0..=4, |_| false), None);
    }
}
