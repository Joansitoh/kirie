//! Line glyphs for the snip / recording switch, drawn on a 16-unit grid like Kirie's icon set.

use kirie_core::raster::Mask;
use kirie_core::{Canvas, Color, Rect};

/// Top-left corner, scale and stroke width for a glyph of `size` pixels centred in `r`.
fn frame(r: Rect, size: f32) -> (f32, f32, f32, f32) {
    let s = size / 16.0;
    let ox = (r.x as f32 + (r.w as f32 - size) / 2.0).round();
    let oy = (r.y as f32 + (r.h as f32 - size) / 2.0).round();
    (ox, oy, s, (s * 1.1).max(1.0))
}

/// Still camera: body, viewfinder hump and lens.
pub fn camera(c: &mut Canvas, r: Rect, size: f32, color: Color) {
    let (ox, oy, s, t) = frame(r, size);
    let p = |x: f32, y: f32| (ox + x * s, oy + y * s);
    let mut m = Mask::new(r);
    m.ring_round_rect(ox + 1.5 * s, oy + 4.0 * s, 13.0 * s, 9.5 * s, 2.0 * s, t);
    m.polyline(&[p(5.5, 4.0), p(6.5, 2.5), p(9.5, 2.5), p(10.5, 4.0)], t / 2.0, false);
    m.ring(ox + 8.0 * s, oy + 8.75 * s, 2.5 * s, t);
    c.blend_mask(&m, color);
}

/// Video camera: body with the lens cone on the right.
pub fn video(c: &mut Canvas, r: Rect, size: f32, color: Color) {
    let (ox, oy, s, t) = frame(r, size);
    let p = |x: f32, y: f32| (ox + x * s, oy + y * s);
    let mut m = Mask::new(r);
    m.ring_round_rect(ox + 1.0 * s, oy + 3.75 * s, 10.0 * s, 8.5 * s, 2.0 * s, t);
    m.polyline(&[p(11.0, 7.0), p(15.0, 5.0), p(15.0, 11.0), p(11.0, 9.0)], t / 2.0, false);
    c.blend_mask(&m, color);
}
