//! Colour + size flyout for the pen and highlighter.

use kirie_core::i18n::t;
use kirie_core::raster::{Canvas, Color, Rect};
use kirie_core::text::{Align, TextRenderer, NORMAL};
use kirie_core::theme::Palette;
use kirie_core::ui::{slider, slider_value, PopupAction, PopupContent};
use kirie_core::win::{dp, dpf};

pub const PEN_COLORS: [Color; 18] = [
    Color::hex(0x000000),
    Color::hex(0xFFFFFF),
    Color::hex(0x8A8A8A),
    Color::hex(0xE81224),
    Color::hex(0xF7630C),
    Color::hex(0xFFD400),
    Color::hex(0x16C60C),
    Color::hex(0x00B7C3),
    Color::hex(0x0078D7),
    Color::hex(0x4F46E5),
    Color::hex(0x886CE4),
    Color::hex(0xE3008C),
    Color::hex(0x8E562E),
    Color::hex(0xA80000),
    Color::hex(0x0B6A0B),
    Color::hex(0x002050),
    Color::hex(0x63ADE5),
    Color::hex(0xF4A7C9),
];

pub const HIGHLIGHTER_COLORS: [Color; 6] = [
    Color::hex(0xFFE600),
    Color::hex(0x6BE84C),
    Color::hex(0x4CD6FF),
    Color::hex(0xFF66C7),
    Color::hex(0xFF9933),
    Color::hex(0xB18CFF),
];

pub struct InkFlyout {
    pub colors: &'static [Color],
    pub color: Color,
    pub size: u32,
    pub min: u32,
    pub max: u32,
    swatches: Vec<Rect>,
    slider: Rect,
    label: Rect,
    hover: Option<usize>,
    dragging: bool,
}

const COLS: usize = 6;

impl InkFlyout {
    pub fn new(colors: &'static [Color], color: Color, size: u32, min: u32, max: u32) -> Self {
        InkFlyout {
            colors,
            color,
            size: size.clamp(min, max),
            min,
            max,
            swatches: Vec::new(),
            slider: Rect::default(),
            label: Rect::default(),
            hover: None,
            dragging: false,
        }
    }

    fn set_size_from(&mut self, x: i32, dpi: u32) {
        let v = slider_value(self.slider, x, dpi);
        self.size = (self.min as f32 + v * (self.max - self.min) as f32).round() as u32;
    }
}

impl PopupContent for InkFlyout {
    fn measure(&mut self, _text: &mut TextRenderer, dpi: u32) -> (i32, i32) {
        let pad = dp(12.0, dpi);
        let cell = dp(40.0, dpi);
        let rows = self.colors.len().div_ceil(COLS);
        self.swatches.clear();
        for i in 0..self.colors.len() {
            let (cx, cy) = ((i % COLS) as i32, (i / COLS) as i32);
            self.swatches.push(Rect::new(pad + cx * cell, pad + cy * cell, cell, cell));
        }
        let w = pad * 2 + cell * COLS as i32;
        let y = pad + cell * rows as i32 + dp(8.0, dpi);
        self.label = Rect::new(pad + dp(4.0, dpi), y, w - 2 * pad - dp(8.0, dpi), dp(20.0, dpi));
        self.slider = Rect::new(pad, y + dp(22.0, dpi), w - 2 * pad, dp(32.0, dpi));
        (w, self.slider.bottom() + pad)
    }

    fn paint(&mut self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, dpi: u32) {
        for (i, r) in self.swatches.iter().enumerate() {
            let (cx, cy) = (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0);
            if self.hover == Some(i) {
                c.fill_round_rect(
                    r.x as f32 + 2.0,
                    r.y as f32 + 2.0,
                    r.w as f32 - 4.0,
                    r.h as f32 - 4.0,
                    dpf(4.0, dpi),
                    pal.hover,
                );
            }
            let col = self.colors[i];
            c.fill_circle(cx, cy, dpf(12.0, dpi), col);
            c.stroke_circle(cx, cy, dpf(12.0, dpi), 1.0, pal.control_border);
            if col == self.color {
                c.stroke_circle(cx, cy, dpf(16.0, dpi), dpf(2.0, dpi), pal.accent);
            }
        }
        let s = t();
        text.draw(c, s.size, self.label, dp(12.0, dpi), NORMAL, pal.text_secondary, Align::Left);
        text.draw(c, &format!("{} px", self.size), self.label, dp(12.0, dpi), NORMAL, pal.text_secondary, Align::Right);
        let tv = (self.size - self.min) as f32 / (self.max - self.min).max(1) as f32;
        slider(c, self.slider, tv, pal, dpi);
    }

    fn mouse_move(&mut self, x: i32, y: i32, down: bool, dpi: u32) -> PopupAction {
        if self.dragging && down {
            self.set_size_from(x, dpi);
            return PopupAction::Redraw;
        }
        let h = self.swatches.iter().position(|r| r.contains(x, y));
        if h != self.hover {
            self.hover = h;
            return PopupAction::Redraw;
        }
        PopupAction::None
    }

    fn mouse_down(&mut self, x: i32, y: i32, dpi: u32) -> PopupAction {
        if let Some(i) = self.swatches.iter().position(|r| r.contains(x, y)) {
            self.color = self.colors[i];
            return PopupAction::Redraw;
        }
        if self.slider.inflate(dp(4.0, dpi)).contains(x, y) {
            self.dragging = true;
            self.set_size_from(x, dpi);
            return PopupAction::Redraw;
        }
        PopupAction::None
    }

    fn mouse_up(&mut self, _x: i32, _y: i32, _dpi: u32) -> PopupAction {
        self.dragging = false;
        PopupAction::None
    }

    fn mouse_leave(&mut self) -> PopupAction {
        if self.hover.take().is_some() {
            PopupAction::Redraw
        } else {
            PopupAction::None
        }
    }
}
