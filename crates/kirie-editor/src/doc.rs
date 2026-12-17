//! Editable document: a base bitmap plus vector ink strokes, with undo/redo.

use kirie_core::raster::{multiply, over, scale, Mask};
use kirie_core::{Color, Image, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InkKind {
    Pen,
    Highlighter,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub kind: InkKind,
    pub color: Color,
    /// Width in image pixels.
    pub width: f32,
    /// Points in image coordinates.
    pub points: Vec<(f32, f32)>,
}

impl Stroke {
    pub fn bounds(&self) -> Rect {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in &self.points {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        if self.points.is_empty() {
            return Rect::default();
        }
        let pad = (self.width / 2.0).ceil() as i32 + 2;
        Rect::from_ltrb(x0.floor() as i32, y0.floor() as i32, x1.ceil() as i32, y1.ceil() as i32).inflate(pad)
    }

    /// Adds the segment `a -> b` of this stroke to a mask.
    pub fn segment_into(&self, m: &mut Mask, a: (f32, f32), b: (f32, f32)) -> Rect {
        match self.kind {
            InkKind::Pen => m.capsule(a.0, a.1, b.0, b.1, self.width / 2.0),
            InkKind::Highlighter => m.chisel(a.0, a.1, b.0, b.1, self.width / 6.0, self.width / 2.0),
        }
    }

    /// Rasterizes the full stroke into a mask covering its bounds (clamped to `limit`).
    pub fn mask(&self, limit: Rect) -> Mask {
        let r = self.bounds().intersect(&limit);
        let mut m = Mask::new(r);
        if r.is_empty() {
            return m;
        }
        if self.points.len() == 1 {
            let p = self.points[0];
            self.segment_into(&mut m, p, p);
        }
        for w in self.points.windows(2) {
            self.segment_into(&mut m, w[0], w[1]);
        }
        m
    }

    /// Minimum distance from a point to the stroke centre line.
    pub fn distance(&self, x: f32, y: f32) -> f32 {
        if self.points.len() == 1 {
            let p = self.points[0];
            return ((p.0 - x).powi(2) + (p.1 - y).powi(2)).sqrt();
        }
        self.points
            .windows(2)
            .map(|w| kirie_core::raster::seg_dist(x, y, w[0].0, w[0].1, w[1].0, w[1].1))
            .fold(f32::MAX, f32::min)
    }
}

/// Blends ink through a mask into `px` (an image-sized buffer), restricted to `area`.
pub fn blend_ink(px: &mut [u32], width: u32, base: &[u32], m: &Mask, area: Rect, kind: InkKind, color: Color) {
    let r = area.intersect(&m.rect);
    if r.is_empty() {
        return;
    }
    let src = color.with_alpha(255).premul();
    for y in r.y..r.bottom() {
        let row = (y as u32 * width) as usize;
        let mrow = ((y - m.rect.y) * m.rect.w) as usize;
        for x in r.x..r.right() {
            let i = row + x as usize;
            let c = m.data[mrow + (x - m.rect.x) as usize] as u32;
            if c == 0 {
                px[i] = base[i];
                continue;
            }
            px[i] = match kind {
                InkKind::Pen => over(base[i], if c == 255 { src } else { scale(src, c) }),
                InkKind::Highlighter => {
                    let b = base[i];
                    // Multiply onto an opaque backdrop; keep transparent areas transparent.
                    if b >> 24 == 0 {
                        b
                    } else {
                        multiply(b | 0xFF00_0000, color, c) & (b | 0x00FF_FFFF)
                    }
                }
            };
        }
    }
}

/// One reversible change. Applying an edit returns its inverse.
#[derive(Clone, Debug)]
pub enum Edit {
    PushStroke(Stroke),
    PopStroke,
    RemoveStrokes(Vec<usize>),
    InsertStrokes(Vec<(usize, Stroke)>),
    SetState { base: Option<Image>, strokes: Vec<Stroke> },
}

pub struct Document {
    pub base: Image,
    pub strokes: Vec<Stroke>,
    /// `base` with every stroke applied.
    pub committed: Vec<u32>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    pub version: u64,
    pub saved_version: u64,
}

impl Document {
    pub fn new(base: Image) -> Self {
        let committed = base.pixels.clone();
        Document {
            base,
            strokes: Vec::new(),
            committed,
            undo: Vec::new(),
            redo: Vec::new(),
            version: 0,
            saved_version: 0,
        }
    }

    pub fn width(&self) -> u32 {
        self.base.width
    }

    pub fn height(&self) -> u32 {
        self.base.height
    }

    pub fn rect(&self) -> Rect {
        self.base.rect()
    }

    pub fn dirty(&self) -> bool {
        self.version != self.saved_version
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Flattened result (base + ink).
    pub fn flatten(&self) -> Image {
        Image { width: self.base.width, height: self.base.height, pixels: self.committed.clone() }
    }

    /// Re-renders `committed` from scratch.
    pub fn rebuild(&mut self) {
        self.committed.clear();
        self.committed.extend_from_slice(&self.base.pixels);
        let limit = self.rect();
        let w = self.base.width;
        let mut scratch = self.committed.clone();
        for s in &self.strokes {
            let m = s.mask(limit);
            blend_ink(&mut scratch, w, &self.committed, &m, m.rect, s.kind, s.color);
            // Copy the touched area back so the next stroke blends over this one.
            let r = m.rect;
            for y in r.y..r.bottom() {
                let a = (y as u32 * w) as usize + r.x as usize;
                self.committed[a..a + r.w as usize].copy_from_slice(&scratch[a..a + r.w as usize]);
            }
        }
    }

    /// Bakes one stroke into `committed` (fast path after drawing).
    fn bake(&mut self, s: &Stroke) {
        let m = s.mask(self.rect());
        let r = m.rect;
        if r.is_empty() {
            return;
        }
        let w = self.base.width;
        let base = self.committed.clone();
        blend_ink(&mut self.committed, w, &base, &m, r, s.kind, s.color);
    }

    fn apply(&mut self, e: Edit) -> Edit {
        self.version += 1;
        match e {
            Edit::PushStroke(s) => {
                self.bake(&s);
                self.strokes.push(s);
                Edit::PopStroke
            }
            Edit::PopStroke => {
                let s = self.strokes.pop();
                self.rebuild();
                match s {
                    Some(s) => Edit::PushStroke(s),
                    None => Edit::PopStroke,
                }
            }
            Edit::RemoveStrokes(mut idx) => {
                idx.sort_unstable();
                idx.dedup();
                let mut removed = Vec::new();
                for &i in idx.iter().rev() {
                    if i < self.strokes.len() {
                        removed.push((i, self.strokes.remove(i)));
                    }
                }
                removed.reverse();
                self.rebuild();
                Edit::InsertStrokes(removed)
            }
            Edit::InsertStrokes(items) => {
                let mut idx = Vec::new();
                for (i, s) in items {
                    let i = i.min(self.strokes.len());
                    self.strokes.insert(i, s);
                    idx.push(i);
                }
                self.rebuild();
                Edit::RemoveStrokes(idx)
            }
            Edit::SetState { base, strokes } => {
                let old_strokes = std::mem::replace(&mut self.strokes, strokes);
                let old_base = base.map(|b| std::mem::replace(&mut self.base, b));
                self.rebuild();
                Edit::SetState { base: old_base, strokes: old_strokes }
            }
        }
    }

    /// Applies a user edit (clears redo).
    pub fn edit(&mut self, e: Edit) {
        let inv = self.apply(e);
        self.undo.push(inv);
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(e) => {
                let inv = self.apply(e);
                self.redo.push(inv);
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some(e) => {
                let inv = self.apply(e);
                self.undo.push(inv);
                true
            }
            None => false,
        }
    }

    /// Strokes within `radius` image pixels of a point.
    pub fn strokes_near(&self, x: f32, y: f32, radius: f32) -> Vec<usize> {
        self.strokes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.distance(x, y) <= radius + s.width / 2.0)
            .map(|(i, _)| i)
            .collect()
    }

    /// Crops to `r` (image coordinates), baking the ink into the new base.
    pub fn crop(&mut self, r: Rect) {
        let r = r.intersect(&self.rect());
        if r.is_empty() || r == self.rect() {
            return;
        }
        let cropped = self.flatten().crop(r);
        self.edit(Edit::SetState { base: Some(cropped), strokes: Vec::new() });
    }

    pub fn clear_ink(&mut self) {
        if !self.strokes.is_empty() {
            self.edit(Edit::SetState { base: None, strokes: Vec::new() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        Document::new(Image::filled(40, 30, Color::WHITE))
    }

    fn stroke() -> Stroke {
        Stroke { kind: InkKind::Pen, color: Color::BLACK, width: 4.0, points: vec![(5.0, 5.0), (30.0, 20.0)] }
    }

    #[test]
    fn draw_undo_redo() {
        let mut d = doc();
        d.edit(Edit::PushStroke(stroke()));
        assert_ne!(d.committed, d.base.pixels);
        assert!(d.undo());
        assert_eq!(d.committed, d.base.pixels);
        assert!(d.redo());
        assert_eq!(d.strokes.len(), 1);
    }

    #[test]
    fn erase_and_restore() {
        let mut d = doc();
        d.edit(Edit::PushStroke(stroke()));
        let near = d.strokes_near(17.0, 12.0, 2.0);
        assert_eq!(near, vec![0]);
        d.edit(Edit::RemoveStrokes(near));
        assert!(d.strokes.is_empty());
        d.undo();
        assert_eq!(d.strokes.len(), 1);
    }

    #[test]
    fn crop_bakes_ink() {
        let mut d = doc();
        d.edit(Edit::PushStroke(stroke()));
        d.crop(Rect::new(0, 0, 20, 10));
        assert_eq!((d.width(), d.height()), (20, 10));
        assert!(d.strokes.is_empty());
        d.undo();
        assert_eq!((d.width(), d.height()), (40, 30));
        assert_eq!(d.strokes.len(), 1);
    }
}
