//! The edits of a recording: which parts are kept, how fast they play, the visible area and
//! the areas hidden under a mosaic. Plain data and pure logic, shared by the player, the
//! exporters and the editor's timeline. The original file is never modified.
//!
//! Two clocks are used: *source* time (position in the original file) and *output* time
//! (position in the edited result). Both are in 100 ns units.

use kirie_core::{Image, Rect};

/// Slowest and fastest playback, in percent.
pub const SPEED_MIN: u32 = 25;
pub const SPEED_MAX: u32 = 800;
/// No part can be shorter than this (0.1 s).
pub const MIN_SEGMENT: i64 = 1_000_000;

/// A kept part of the recording, in source time: `start` included, `end` excluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub start: i64,
    pub end: i64,
}

impl Segment {
    pub fn len(&self) -> i64 {
        (self.end - self.start).max(0)
    }

    pub fn is_empty(&self) -> bool {
        self.end <= self.start
    }

    pub fn contains(&self, t: i64) -> bool {
        t >= self.start && t < self.end
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditList {
    /// Kept parts: sorted, not overlapping, never empty (two parts may touch after a split).
    pub segments: Vec<Segment>,
    /// Visible area in source pixels; `None` shows the whole frame.
    pub crop: Option<Rect>,
    /// Playback speed in percent (100 = as recorded).
    pub speed: u32,
    /// Areas hidden under a mosaic for the whole video, in source pixels.
    pub covers: Vec<Rect>,
}

impl EditList {
    /// The untouched recording.
    pub fn whole(duration: i64) -> EditList {
        EditList {
            segments: vec![Segment { start: 0, end: duration.max(1) }],
            crop: None,
            speed: 100,
            covers: Vec::new(),
        }
    }

    /// `true` when exporting would give the original back (splits alone change nothing).
    pub fn is_identity(&self, duration: i64) -> bool {
        self.crop.is_none() && self.covers.is_empty() && self.speed == 100 && self.kept_time() >= duration.max(1)
    }

    /// Kept source time, before the speed is applied.
    pub fn kept_time(&self) -> i64 {
        self.segments.iter().map(Segment::len).sum()
    }

    fn scaled(&self, t: i64) -> i64 {
        (t as i128 * 100 / self.speed.max(1) as i128) as i64
    }

    /// Length of the result.
    pub fn out_duration(&self) -> i64 {
        self.scaled(self.kept_time())
    }

    /// The kept parts with the ones that touch (a split without a cut) joined together.
    pub fn spans(&self) -> Vec<Segment> {
        let mut out: Vec<Segment> = Vec::with_capacity(self.segments.len());
        for s in &self.segments {
            match out.last_mut() {
                Some(l) if l.end == s.start => l.end = s.end,
                _ => out.push(*s),
            }
        }
        out
    }

    /// Index of the part that contains source time `t`.
    pub fn segment_at(&self, t: i64) -> Option<usize> {
        self.segments.iter().position(|s| s.contains(t))
    }

    /// Output time of source time `t`, or `None` when `t` was cut out.
    pub fn to_out(&self, t: i64) -> Option<i64> {
        let mut before = 0;
        for s in &self.segments {
            if s.contains(t) {
                return Some(self.scaled(before + t - s.start));
            }
            before += s.len();
        }
        None
    }

    /// Source time shown at output time `out` (clamped to the result).
    pub fn to_src(&self, out: i64) -> i64 {
        let mut left = (out.max(0) as i128 * self.speed.max(1) as i128 / 100) as i64;
        for s in &self.segments {
            if left < s.len() {
                return s.start + left;
            }
            left -= s.len();
        }
        self.end()
    }

    /// Start of the first kept part.
    pub fn start(&self) -> i64 {
        self.segments.first().map(|s| s.start).unwrap_or(0)
    }

    /// End of the last kept part.
    pub fn end(&self) -> i64 {
        self.segments.last().map(|s| s.end).unwrap_or(0)
    }

    /// `t` itself when it is kept, else the start of the next kept part; `None` after the end.
    pub fn next_kept(&self, t: i64) -> Option<i64> {
        self.segments.iter().find(|s| t < s.end).map(|s| t.max(s.start))
    }

    /// Cuts the part under `t` in two. `false` when `t` is not inside a part, or one half would
    /// be too short.
    pub fn split(&mut self, t: i64) -> bool {
        let Some(i) = self.segment_at(t) else { return false };
        let s = self.segments[i];
        if t - s.start < MIN_SEGMENT || s.end - t < MIN_SEGMENT {
            return false;
        }
        self.segments[i].end = t;
        self.segments.insert(i + 1, Segment { start: t, end: s.end });
        true
    }

    /// Drops part `i`. The last one left stays.
    pub fn remove(&mut self, i: usize) -> bool {
        if self.segments.len() < 2 || i >= self.segments.len() {
            return false;
        }
        self.segments.remove(i);
        true
    }

    /// Moves the start of part `i`, between the previous part and its own end.
    pub fn set_start(&mut self, i: usize, t: i64) {
        let lo = if i == 0 { 0 } else { self.segments.get(i - 1).map(|s| s.end).unwrap_or(0) };
        if let Some(s) = self.segments.get_mut(i) {
            s.start = t.min(s.end - MIN_SEGMENT).max(lo);
        }
    }

    /// Moves the end of part `i`, between its own start and the next part (or `duration`).
    pub fn set_end(&mut self, i: usize, t: i64, duration: i64) {
        let hi = self.segments.get(i + 1).map(|s| s.start).unwrap_or(duration);
        if let Some(s) = self.segments.get_mut(i) {
            s.end = t.max(s.start + MIN_SEGMENT).min(hi);
        }
    }

    pub fn set_speed(&mut self, percent: u32) {
        self.speed = percent.clamp(SPEED_MIN, SPEED_MAX);
    }

    /// Visible area of a `w`×`h` video: the crop kept inside the frame, at least 2×2.
    pub fn visible(&self, w: u32, h: u32) -> Rect {
        let full = Rect::new(0, 0, w as i32, h as i32);
        match self.crop {
            Some(c) => {
                let r = c.intersect(&full);
                if r.w < 2 || r.h < 2 {
                    full
                } else {
                    r
                }
            }
            None => full,
        }
    }
}

/// Side of the mosaic tiles that hide `cover`: big enough that no text stays readable.
fn tile_size(cover: Rect) -> i32 {
    (cover.w.min(cover.h) / 4).max(12)
}

/// Average colour of a (non-empty) block of an opaque image.
fn average(img: &Image, r: Rect) -> u32 {
    let mut sum = [0u64; 3];
    for y in r.y..r.bottom() {
        let row = y as usize * img.width as usize;
        for &p in &img.pixels[row + r.x as usize..row + r.right() as usize] {
            sum[0] += (p & 0xFF) as u64;
            sum[1] += ((p >> 8) & 0xFF) as u64;
            sum[2] += ((p >> 16) & 0xFF) as u64;
        }
    }
    let n = (r.w as u64 * r.h as u64).max(1);
    let c = |v: u64| ((v + n / 2) / n) as u32;
    0xFF00_0000 | (c(sum[2]) << 16) | (c(sum[1]) << 8) | c(sum[0])
}

/// Covers `cover` (inside `img`) with a mosaic. `out` holds the part `area` of `img`.
fn mosaic(img: &Image, out: &mut Image, area: Rect, cover: Rect) {
    let tile = tile_size(cover);
    let mut y = cover.y;
    while y < cover.bottom() {
        let h = tile.min(cover.bottom() - y);
        let mut x = cover.x;
        while x < cover.right() {
            let w = tile.min(cover.right() - x);
            let block = Rect::new(x, y, w, h);
            let seen = block.intersect(&area);
            if !seen.is_empty() {
                let color = average(img, block);
                for sy in seen.y..seen.bottom() {
                    let row = (sy - area.y) as usize * out.width as usize;
                    let (a, b) = ((seen.x - area.x) as usize, (seen.right() - area.x) as usize);
                    out.pixels[row + a..row + b].fill(color);
                }
            }
            x += w;
        }
        y += h;
    }
}

/// A source frame with the edits applied: the covers become a mosaic, then the frame is cut to
/// the visible area when `cropped`.
pub fn render(img: &Image, edits: &EditList, cropped: bool) -> Image {
    let full = img.rect();
    let area = if cropped { edits.visible(img.width, img.height) } else { full };
    let mut out = if area == full { img.clone() } else { img.crop(area) };
    for c in &edits.covers {
        let c = c.intersect(&full);
        if !c.is_empty() {
            mosaic(img, &mut out, area, c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 10_000_000;

    #[test]
    fn whole_is_identity_even_after_a_split() {
        let mut e = EditList::whole(10 * S);
        assert!(e.is_identity(10 * S));
        assert!(e.split(4 * S));
        assert!(e.is_identity(10 * S));
        assert!(e.remove(0));
        assert!(!e.is_identity(10 * S));
        assert_eq!(e.out_duration(), 6 * S);
        assert!(!e.remove(0));
    }

    #[test]
    fn times_map_both_ways_across_a_cut() {
        let mut e = EditList::whole(10 * S);
        e.split(2 * S);
        e.split(5 * S);
        e.remove(1); // 2..5 s is gone
        e.set_speed(200);
        assert_eq!(e.out_duration(), 35 * S / 10);
        assert_eq!(e.to_out(3 * S), None);
        assert_eq!(e.to_out(6 * S), Some(15 * S / 10));
        assert_eq!(e.to_src(15 * S / 10), 6 * S);
        assert_eq!(e.to_src(99 * S), 10 * S);
        assert_eq!(e.next_kept(3 * S), Some(5 * S));
        assert_eq!(e.next_kept(S), Some(S));
        assert_eq!(e.next_kept(10 * S), None);
    }

    #[test]
    fn edges_stay_in_order() {
        let mut e = EditList::whole(10 * S);
        e.split(5 * S);
        e.set_start(1, 0);
        assert_eq!(e.segments[1].start, 5 * S);
        e.set_end(0, 9 * S, 10 * S);
        assert_eq!(e.segments[0].end, 5 * S);
        e.set_start(0, 9 * S);
        assert_eq!(e.segments[0].start, 5 * S - MIN_SEGMENT);
        e.set_end(1, 99 * S, 10 * S);
        assert_eq!(e.segments[1].end, 10 * S);
    }

    #[test]
    fn splits_need_room() {
        let mut e = EditList::whole(S);
        assert!(!e.split(0));
        assert!(!e.split(S - 1));
        assert!(e.split(S / 2));
    }

    #[test]
    fn visible_area_is_sane() {
        let mut e = EditList::whole(S);
        assert_eq!(e.visible(100, 50), Rect::new(0, 0, 100, 50));
        e.crop = Some(Rect::new(80, 10, 40, 20));
        assert_eq!(e.visible(100, 50), Rect::new(80, 10, 20, 20));
        e.crop = Some(Rect::new(200, 200, 10, 10));
        assert_eq!(e.visible(100, 50), Rect::new(0, 0, 100, 50));
    }
    #[test]
    fn spans_join_splits() {
        let mut e = EditList::whole(10 * S);
        e.split(2 * S);
        e.split(5 * S);
        assert_eq!(e.spans(), vec![Segment { start: 0, end: 10 * S }]);
        e.remove(1);
        assert_eq!(e.spans(), vec![Segment { start: 0, end: 2 * S }, Segment { start: 5 * S, end: 10 * S }]);
    }

    /// Columns alternate black and white.
    fn stripes(w: u32, h: u32) -> Image {
        let mut img = Image::new(w, h);
        for (i, p) in img.pixels.iter_mut().enumerate() {
            *p = if i as u32 % w % 2 == 0 { 0xFF00_0000 } else { 0xFFFF_FFFF };
        }
        img
    }

    #[test]
    fn render_crops() {
        let img = stripes(40, 30);
        let mut e = EditList::whole(S);
        assert_eq!(render(&img, &e, true), img);
        e.crop = Some(Rect::new(1, 2, 10, 6));
        let out = render(&img, &e, true);
        assert_eq!((out.width, out.height), (10, 6));
        assert_eq!(out.pixels[0], 0xFFFF_FFFF);
        assert_eq!(render(&img, &e, false), img);
    }

    #[test]
    fn covers_hide_detail_also_when_cropped() {
        let img = stripes(48, 48);
        let mut e = EditList::whole(S);
        // Partly outside the frame.
        e.covers.push(Rect::new(24, 24, 100, 100));
        let out = render(&img, &e, false);
        assert_eq!(out.get(25, 25), 0xFF80_8080);
        assert_eq!(out.get(47, 47), 0xFF80_8080);
        assert_eq!(out.get(23, 24), img.get(23, 24));
        e.crop = Some(Rect::new(20, 20, 10, 10));
        let cut = render(&img, &e, true);
        assert_eq!((cut.width, cut.height), (10, 10));
        assert_eq!(cut.get(4, 4), 0xFF80_8080);
        assert_eq!(cut.get(3, 4), img.get(23, 24));
    }
}
