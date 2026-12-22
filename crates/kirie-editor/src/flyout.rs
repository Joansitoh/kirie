//! Colour (+ size) flyout for the pen, the highlighter, the shape outline and fill, text and
//! numbered steps.

use kirie_core::i18n::t;
use kirie_core::raster::{Canvas, Color, Mask, Rect};
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::Palette;
use kirie_core::ui::{slider, slider_value, PopupAction, PopupContent};
use kirie_core::win::{dp, dpf};

use crate::glyphs::{self, Glyph};
use crate::strings;
use crate::textmark::contrast;

/// Pen and shape palette: six columns, from neutrals to saturated hues to pastels.
pub const PEN_COLORS: [Color; 30] = [
    Color::hex(0x000000),
    Color::hex(0xFFFFFF),
    Color::hex(0xD1D1D1),
    Color::hex(0xA6A6A6),
    Color::hex(0x7F7F7F),
    Color::hex(0x5B5B5B),
    Color::hex(0xB3156E),
    Color::hex(0xE81224),
    Color::hex(0xFF5C00),
    Color::hex(0xFFA900),
    Color::hex(0xFFC900),
    Color::hex(0xFFE500),
    Color::hex(0xA4E01F),
    Color::hex(0x22E400),
    Color::hex(0x00845A),
    Color::hex(0x00AACC),
    Color::hex(0x0050E6),
    Color::hex(0x4600B5),
    Color::hex(0x6E00D0),
    Color::hex(0x62007E),
    Color::hex(0xF8D8C5),
    Color::hex(0xC09265),
    Color::hex(0x8C5530),
    Color::hex(0x5E3D30),
    Color::hex(0xFF80F2),
    Color::hex(0xFFC985),
    Color::hex(0xFFFB85),
    Color::hex(0x80FFA0),
    Color::hex(0x85D8FF),
    Color::hex(0xC0B6FF),
];

pub const HIGHLIGHTER_COLORS: [Color; 6] = [
    Color::hex(0xFFE600),
    Color::hex(0x6BE84C),
    Color::hex(0x4CD6FF),
    Color::hex(0xFF66C7),
    Color::hex(0xFF9933),
    Color::hex(0xB18CFF),
];

/// What the size preview shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    Line,
    Text,
    Step,
}

pub struct InkFlyout {
    pub colors: &'static [Color],
    /// Chosen colour; `None` means "no fill" (only offered by [`InkFlyout::fill`]).
    pub color: Option<Color>,
    pub size: u32,
    pub min: u32,
    pub max: u32,
    /// "Pick from the image" was chosen: the caller lets the user click a pixel.
    pub pick: bool,
    sample: Sample,
    show_size: bool,
    allow_none: bool,
    swatches: Vec<Rect>,
    colors_label: Rect,
    dropper: Rect,
    dropper_hover: bool,
    size_label: Rect,
    preview: Rect,
    slider: Rect,
    hover: Option<usize>,
    dragging: bool,
}

const COLS: usize = 6;

impl InkFlyout {
    /// Colour grid plus a size slider.
    pub fn new(colors: &'static [Color], color: Color, size: u32, min: u32, max: u32) -> Self {
        InkFlyout {
            colors,
            color: Some(color),
            size: size.clamp(min, max),
            min,
            max,
            pick: false,
            sample: Sample::Line,
            show_size: true,
            allow_none: false,
            swatches: Vec::new(),
            colors_label: Rect::default(),
            dropper: Rect::default(),
            dropper_hover: false,
            size_label: Rect::default(),
            preview: Rect::default(),
            slider: Rect::default(),
            hover: None,
            dragging: false,
        }
    }

    /// Changes what the size preview shows.
    pub fn sample(mut self, s: Sample) -> Self {
        self.sample = s;
        self
    }

    /// Colour grid with a leading "no fill" entry and no size slider.
    pub fn fill(colors: &'static [Color], color: Option<Color>) -> Self {
        let mut f = InkFlyout::new(colors, color.unwrap_or(Color::BLACK), 1, 1, 1);
        f.color = color;
        f.show_size = false;
        f.allow_none = true;
        f
    }

    /// Colour of swatch `i` (`None` for the "no fill" swatch).
    fn swatch_color(&self, i: usize) -> Option<Color> {
        if self.allow_none {
            if i == 0 {
                None
            } else {
                self.colors.get(i - 1).copied()
            }
        } else {
            self.colors.get(i).copied()
        }
    }

    fn set_size_from(&mut self, x: i32, dpi: u32) {
        let v = slider_value(self.slider, x, dpi);
        self.size = (self.min as f32 + v * (self.max - self.min) as f32).round() as u32;
    }

    fn draw_preview(&self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, dpi: u32) {
        let r = self.preview;
        let color = self.color.unwrap_or(pal.text);
        match self.sample {
            Sample::Text => {
                text.draw(c, "Abc", r, dp(self.size as f32, dpi).min(r.h - 2), SEMIBOLD, color, Align::Center);
                return;
            }
            Sample::Step => {
                let rad = (dpf(self.size as f32, dpi) / 2.0).min(r.h as f32 / 2.0);
                c.fill_circle(r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0, rad, color);
                text.draw(c, "1", r, (rad * 1.25) as i32, SEMIBOLD, contrast(color), Align::Center);
                return;
            }
            Sample::Line => {}
        }
        let (x0, x1) = (r.x as f32 + dpf(8.0, dpi), r.right() as f32 - dpf(8.0, dpi));
        let cy = r.y as f32 + r.h as f32 / 2.0;
        let amp = r.h as f32 * 0.28;
        let n = 48;
        let pts: Vec<(f32, f32)> = (0..=n)
            .map(|i| {
                let t = i as f32 / n as f32;
                (x0 + (x1 - x0) * t, cy - amp * (t * std::f32::consts::TAU).sin())
            })
            .collect();
        let mut m = Mask::new(r);
        m.polyline(&pts, (dpf(self.size as f32, dpi) / 2.0).max(0.5), false);
        c.blend_mask(&m, color);
    }
}

impl PopupContent for InkFlyout {
    fn measure(&mut self, text: &mut TextRenderer, dpi: u32) -> (i32, i32) {
        let pad = dp(12.0, dpi);
        let cell = dp(52.0, dpi);
        let dia = dp(36.0, dpi);
        let n = self.colors.len() + usize::from(self.allow_none);
        let rows = n.div_ceil(COLS) as i32;
        let w = pad * 2 + cell * COLS as i32 - (cell - dia);
        self.colors_label = Rect::new(pad, pad, w - 2 * pad, dp(20.0, dpi));
        // "Pick from the image", at the right end of the first row.
        let bw = text.measure(strings::s().pick_color, dp(12.0, dpi), NORMAL).0 + dp(34.0, dpi);
        self.dropper = Rect::new(w - pad + dp(6.0, dpi) - bw, pad - dp(4.0, dpi), bw, dp(28.0, dpi));
        let top = self.colors_label.bottom() + dp(10.0, dpi);
        self.swatches.clear();
        for i in 0..n {
            let (cx, cy) = ((i % COLS) as i32, (i / COLS) as i32);
            self.swatches.push(Rect::new(pad + cx * cell, top + cy * cell, dia, dia));
        }
        let mut y = top + rows * cell - (cell - dia);
        if self.show_size {
            self.size_label = Rect::new(pad, y + dp(16.0, dpi), w - 2 * pad, dp(20.0, dpi));
            self.preview = Rect::new(pad, self.size_label.bottom() + dp(4.0, dpi), w - 2 * pad, dp(44.0, dpi));
            self.slider = Rect::new(pad, self.preview.bottom() + dp(4.0, dpi), w - 2 * pad, dp(32.0, dpi));
            y = self.slider.bottom();
        }
        (w, y + pad)
    }

    fn paint(&mut self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, dpi: u32) {
        let es = strings::s();
        text.draw(c, es.colors, self.colors_label, dp(14.0, dpi), SEMIBOLD, pal.text, Align::Left);
        let b = self.dropper;
        if self.dropper_hover {
            c.fill_round_rect(b.x as f32, b.y as f32, b.w as f32, b.h as f32, dpf(4.0, dpi), pal.hover);
        }
        let icon = Rect::new(b.x + dp(6.0, dpi), b.y, dp(16.0, dpi), b.h);
        glyphs::draw_centered(c, Glyph::Dropper, icon, dpf(14.0, dpi), pal.text);
        let label = Rect::from_ltrb(icon.right() + dp(6.0, dpi), b.y, b.right(), b.bottom());
        text.draw(c, es.pick_color, label, dp(12.0, dpi), NORMAL, pal.text, Align::Left);
        for (i, r) in self.swatches.iter().enumerate() {
            let (cx, cy) = (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0);
            let rad = r.w as f32 / 2.0;
            let col = self.swatch_color(i);
            let inner = if self.hover == Some(i) { rad - dpf(1.0, dpi) } else { rad };
            match col {
                Some(col) => {
                    c.fill_circle(cx, cy, inner, col);
                    c.stroke_circle(cx, cy, inner, 1.0, pal.control_border);
                }
                None => {
                    // "No fill": an empty circle crossed by a slash.
                    let k = inner * 0.62;
                    c.stroke_circle(cx, cy, inner * 0.8, dpf(1.5, dpi), pal.text);
                    c.line(cx - k, cy + k, cx + k, cy - k, dpf(1.5, dpi), pal.text);
                }
            }
            if col == self.color {
                c.stroke_circle(cx, cy, rad + dpf(4.0, dpi), dpf(2.0, dpi), pal.text);
            }
        }
        if self.show_size {
            let s = t();
            text.draw(c, s.size, self.size_label, dp(14.0, dpi), SEMIBOLD, pal.text, Align::Left);
            let label = format!("{} px", self.size);
            text.draw(c, &label, self.size_label, dp(12.0, dpi), NORMAL, pal.text_secondary, Align::Right);
            self.draw_preview(c, text, pal, dpi);
            let tv = (self.size - self.min) as f32 / (self.max - self.min).max(1) as f32;
            slider(c, self.slider, tv, pal, dpi);
        }
    }

    fn mouse_move(&mut self, x: i32, y: i32, down: bool, dpi: u32) -> PopupAction {
        if self.dragging && down {
            self.set_size_from(x, dpi);
            return PopupAction::Redraw;
        }
        let h = self.swatches.iter().position(|r| r.contains(x, y));
        let d = self.dropper.contains(x, y);
        if h != self.hover || d != self.dropper_hover {
            self.hover = h;
            self.dropper_hover = d;
            return PopupAction::Redraw;
        }
        PopupAction::None
    }

    fn mouse_down(&mut self, x: i32, y: i32, dpi: u32) -> PopupAction {
        if let Some(i) = self.swatches.iter().position(|r| r.contains(x, y)) {
            self.color = self.swatch_color(i);
            return PopupAction::Redraw;
        }
        if self.show_size && self.slider.inflate(dp(4.0, dpi)).contains(x, y) {
            self.dragging = true;
            self.set_size_from(x, dpi);
            return PopupAction::Redraw;
        }
        PopupAction::None
    }

    fn mouse_up(&mut self, x: i32, y: i32, _dpi: u32) -> PopupAction {
        if !std::mem::take(&mut self.dragging) && self.dropper.contains(x, y) {
            self.pick = true;
            return PopupAction::Close;
        }
        PopupAction::None
    }

    fn mouse_leave(&mut self) -> PopupAction {
        let d = std::mem::take(&mut self.dropper_hover);
        if self.hover.take().is_some() || d {
            PopupAction::Redraw
        } else {
            PopupAction::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_flyout_offers_no_fill_first() {
        let f = InkFlyout::fill(&PEN_COLORS, None);
        assert_eq!(f.swatch_color(0), None);
        assert_eq!(f.swatch_color(1), Some(PEN_COLORS[0]));
        assert_eq!(f.swatch_color(30), Some(PEN_COLORS[29]));
        let p = InkFlyout::new(&PEN_COLORS, PEN_COLORS[7], 4, 1, 24);
        assert_eq!(p.swatch_color(7), Some(PEN_COLORS[7]));
    }
}
