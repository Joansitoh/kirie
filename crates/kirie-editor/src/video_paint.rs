//! Drawing of the video player and editor. Everything here runs once per frame while a video
//! plays, so the filmstrip is composed once and copied, and large areas are plain fills.

use std::f32::consts::PI;

use kirie_core::icons::{self, Icon};
use kirie_core::raster::{polygon_mask, Canvas, Color, Mask, Rect};
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::Palette;
use kirie_core::ui::{accent_button, button_bg, standard_button};
use kirie_core::win::{dp, dpf};
use kirie_record::export::Target;

use super::strings::{speed_label, vs};
use super::timeline::{compose_strip, cut_strip, handle_width};
use super::{clock, out_time, Act, Drag, Mode, Part, VideoView};

impl VideoView {
    pub fn paint(&mut self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, dpi: u32) {
        self.refresh_strip(pal);
        let d = dpi;
        if self.status.failed {
            text.draw(c, vs().cant_play, self.l.video, dp(14.0, d), NORMAL, pal.text_secondary, Align::Center);
        } else {
            self.paint_frame(c, pal, d);
            match self.mode {
                Mode::Normal => {}
                Mode::Crop(r) => self.paint_crop(c, r, d),
                Mode::Hide => self.paint_areas(c, pal, d),
            }
        }
        let p = self.l.panel;
        c.set_rect(p, pal.window.premul());
        c.fill_rect(Rect::new(p.x, p.y, p.w, 1), pal.divider);
        self.paint_buttons(c, text, pal, d);
        if self.ready {
            self.paint_timeline(c, pal, d);
            self.paint_bubble(c, text, pal, d);
        }
        self.paint_tip(c, text, pal, d);
        self.paint_job(c, text, pal, d);
    }

    // --- Frame ---------------------------------------------------------------------------------

    fn paint_frame(&self, c: &mut Canvas, pal: &Palette, d: u32) {
        let Some(f) = &self.frame else { return };
        let v = self.l.video;
        let (fw, fh) = (f.width as i32, f.height as i32);
        let (x, y) = (v.x + (v.w - fw) / 2, v.y + (v.h - fh) / 2);
        c.copy_from(&f.pixels, fw, fh, x, y);
        frame_rect(c, Rect::new(x, y, fw, fh).inflate(1), 1, pal.divider);
        // Big play button over a paused video.
        if !self.status.playing && self.mode == Mode::Normal && matches!(self.drag, Drag::None) {
            let (cx, cy) = (x as f32 + fw as f32 / 2.0, y as f32 + fh as f32 / 2.0);
            let r = dpf(28.0, d).min(fh as f32 / 2.5);
            let hover = self.hover == Part::Frame;
            c.fill_circle(cx, cy, r, Color::argb(if hover { 0xC0 } else { 0x99 }, 0, 0, 0));
            play_triangle(c, cx + r / 14.0, cy, r * 0.4, Color::WHITE);
        }
    }

    /// The crop rectangle over the whole frame, the rest darkened.
    fn paint_crop(&self, c: &mut Canvas, crop: Rect, d: u32) {
        let Some(map) = self.frame_map() else { return };
        let (all, r) = (map.dst, map.to_screen(crop));
        let shade = Color::argb(0x99, 0, 0, 0);
        c.fill_rect(Rect::from_ltrb(all.x, all.y, all.right(), r.y), shade);
        c.fill_rect(Rect::from_ltrb(all.x, r.bottom(), all.right(), all.bottom()), shade);
        c.fill_rect(Rect::from_ltrb(all.x, r.y, r.x, r.bottom()), shade);
        c.fill_rect(Rect::from_ltrb(r.right(), r.y, all.right(), r.bottom()), shade);
        if matches!(self.drag, Drag::Crop { .. }) {
            // Thirds, to compose the picture.
            let line = Color::argb(0x70, 0xFF, 0xFF, 0xFF);
            for i in 1..3 {
                c.fill_rect(Rect::new(r.x + r.w * i / 3, r.y, 1, r.h), line);
                c.fill_rect(Rect::new(r.x, r.y + r.h * i / 3, r.w, 1), line);
            }
        }
        frame_rect(c, r, 1, Color::WHITE);
        // Corner brackets and side bars.
        let t = dp(3.0, d);
        let len = dp(18.0, d).min(r.w / 3).min(r.h / 3).max(t);
        let (mx, my) = (r.x + (r.w - len) / 2, r.y + (r.h - len) / 2);
        let (x1, y1) = (r.right(), r.bottom());
        let bars = [
            Rect::new(r.x - t, r.y - t, len, t),
            Rect::new(r.x - t, r.y - t, t, len),
            Rect::new(x1 + t - len, r.y - t, len, t),
            Rect::new(x1, r.y - t, t, len),
            Rect::new(r.x - t, y1, len, t),
            Rect::new(r.x - t, y1 + t - len, t, len),
            Rect::new(x1 + t - len, y1, len, t),
            Rect::new(x1, y1 + t - len, t, len),
            Rect::new(mx, r.y - t, len, t),
            Rect::new(mx, y1, len, t),
            Rect::new(r.x - t, my, t, len),
            Rect::new(x1, my, t, len),
        ];
        for b in bars {
            c.fill_rect(b.inflate(1), Color::argb(0x60, 0, 0, 0));
        }
        for b in bars {
            c.fill_rect(b, Color::WHITE);
        }
    }

    /// Outlines of the hidden areas; the player already shows their mosaic.
    fn paint_areas(&self, c: &mut Canvas, pal: &Palette, d: u32) {
        let Some(map) = self.frame_map() else { return };
        let t = dp(2.0, d).max(1);
        for (i, r) in self.edits.covers.iter().enumerate() {
            let r = map.to_screen(*r);
            let sel = self.area_sel == Some(i);
            frame_rect(c, r.inflate(1), t + 1, Color::argb(0x80, 0, 0, 0));
            frame_rect(c, r, t, if sel { pal.accent } else { Color::WHITE });
            if sel {
                let k = dpf(5.0, d);
                for (x, y) in [(r.x, r.y), (r.right(), r.y), (r.x, r.bottom()), (r.right(), r.bottom())] {
                    c.fill_circle(x as f32, y as f32, k, Color::WHITE);
                    c.fill_circle(x as f32, y as f32, k - dpf(1.5, d), pal.accent);
                }
            }
        }
        if let Some(r) = self.area_draft {
            let r = map.to_screen(r);
            c.fill_rect(r, pal.accent.with_alpha(0x50));
            frame_rect(c, r, t, pal.accent);
        }
    }

    // --- Panel ---------------------------------------------------------------------------------

    fn paint_buttons(&self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, d: u32) {
        let fs = dp(13.0, d);
        let total = if self.ready { self.edits.out_duration() } else { self.status.duration };
        let now = if self.ready { out_time(&self.edits, self.pos).min(total) } else { self.pos };
        let time = format!("{} / {}", clock(now), clock(total));
        text.draw(c, &time, self.l.time, fs, NORMAL, pal.text, Align::Left);
        let hint = match self.mode {
            Mode::Normal => None,
            Mode::Crop(r) => Some(format!("{} \u{d7} {}", r.w, r.h)),
            Mode::Hide => Some(vs().hide_hint.to_string()),
        };
        if let Some(h) = hint.filter(|_| self.l.hint.w > dp(40.0, d)) {
            text.draw(c, &h, self.l.hint, fs, NORMAL, pal.text_secondary, Align::Center);
        }
        for s in &self.l.seps {
            c.fill_rect(*s, pal.divider);
        }
        for &(a, r) in &self.l.buttons {
            let enabled = self.enabled(a);
            let hover = enabled && self.hover == Part::Button(a);
            let pressed = hover && self.pressed == Some(a);
            match a {
                Act::Apply => accent_button(c, text, r, self.label(a).0, pal, hover, d),
                Act::Cancel => standard_button(c, text, r, self.label(a).0, pal, hover, d),
                _ => {
                    button_bg(c, r, pal, hover, pressed, false, dpf(4.0, d));
                    let fg = if enabled { pal.text } else { pal.text_disabled };
                    self.paint_glyph(c, text, a, r, fg, pal, d);
                }
            }
        }
    }

    fn paint_glyph(
        &self,
        c: &mut Canvas,
        text: &mut TextRenderer,
        a: Act,
        r: Rect,
        fg: Color,
        pal: &Palette,
        d: u32,
    ) {
        let size = dpf(16.0, d);
        let icon = match a {
            Act::Play => {
                let (cx, cy) = (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0);
                if self.status.playing {
                    let (bw, bh, gap) = (dpf(3.5, d), dpf(14.0, d), dpf(3.5, d));
                    c.fill_round_rect(cx - gap / 2.0 - bw, cy - bh / 2.0, bw, bh, dpf(1.0, d), fg);
                    c.fill_round_rect(cx + gap / 2.0, cy - bh / 2.0, bw, bh, dpf(1.0, d), fg);
                } else {
                    play_triangle(c, cx + dpf(1.0, d), cy, dpf(7.0, d), fg);
                }
                return;
            }
            Act::Speed => {
                let tr = Rect::new(r.x + dp(6.0, d), r.y, r.w - dp(24.0, d), r.h);
                // A changed speed stands out.
                let col = if self.edits.speed == 100 { fg } else { pal.accent };
                text.draw(c, &speed_label(self.edits.speed), tr, dp(13.0, d), SEMIBOLD, col, Align::Center);
                let cr = Rect::new(r.right() - dp(18.0, d), r.y, dp(10.0, d), r.h);
                icons::draw_centered(c, Icon::ChevronDown, cr, dpf(8.0, d), pal.text_secondary);
                return;
            }
            Act::Split | Act::Hide | Act::Reset => {
                draw_glyph(c, a, r, size, fg);
                return;
            }
            Act::Delete | Act::RemoveArea => Icon::Trash,
            Act::Crop => Icon::Crop,
            Act::Undo => Icon::Undo,
            Act::Redo => Icon::Redo,
            // Never on the bar as an icon.
            Act::SetStart | Act::SetEnd | Act::Apply | Act::Cancel => return,
        };
        icons::draw_centered(c, icon, r, size, fg);
    }

    /// Composes the filmstrip again when its size, its thumbnails or the theme changed.
    fn refresh_strip(&mut self, pal: &Palette) {
        let s = self.l.strip;
        let key = (s.w, s.h, self.thumbs.len(), self.status.duration, pal.dark);
        if !self.ready || self.strip_key == Some(key) {
            return;
        }
        self.strip_key = Some(key);
        self.strip_img = compose_strip(&self.thumbs, self.status.duration, s.w, s.h, pal.control.with_alpha(255));
        self.strip_cut = cut_strip(&self.strip_img, pal.window, pal.text, dp(8.0, self.dpi));
    }

    fn paint_timeline(&self, c: &mut Canvas, pal: &Palette, d: u32) {
        let s = self.l.strip;
        let clip = c.clip();
        c.copy_from(&self.strip_cut.pixels, s.w, s.h, s.x, s.y);
        let edges = self.part_edges();
        for &(a, b) in &edges {
            c.set_clip(Rect::from_ltrb(a, s.y, b, s.bottom()).intersect(&clip));
            c.copy_from(&self.strip_img.pixels, s.w, s.h, s.x, s.y);
        }
        c.set_clip(clip);
        // The only part there is needs no click to be the selected one.
        let sel = self.sel.or(if edges.len() == 1 { Some(0) } else { None });
        let t = dp(2.0, d).max(1);
        for (i, &(a, b)) in edges.iter().enumerate() {
            let on = sel == Some(i);
            let col = if on { pal.accent } else { pal.text_secondary.mix(pal.window, 0.25).with_alpha(255) };
            let r = Rect::from_ltrb(a, s.y, b, s.bottom());
            if on {
                c.fill_rect(Rect::new(r.x, r.y - t, r.w, t), col);
                c.fill_rect(Rect::new(r.x, r.bottom(), r.w, t), col);
            }
            let hw = handle_width(r.w, self.handle_full());
            let (y, h) = if on { (r.y - t, r.h + 2 * t) } else { (r.y, r.h) };
            let rad = dpf(3.0, d).min(hw as f32 / 2.0);
            let grip = if on { pal.on_accent } else { pal.window };
            for x in [r.x, r.right() - hw] {
                c.fill_round_rect(x as f32, y as f32, hw as f32, h as f32, rad, col);
                if hw > dp(5.0, d) {
                    let (gw, gh) = (dp(2.0, d).max(1), r.h / 3);
                    c.fill_rect(Rect::new(x + (hw - gw) / 2, r.y + (r.h - gh) / 2, gw, gh), grip.with_alpha(255));
                }
            }
        }
        // Playhead, with a thin halo so it shows over any picture.
        let x = self.scale().x_of(self.pos);
        let ky = self.l.ruler.y as f32 + dpf(5.0, d);
        let line = Rect::new(x - t / 2, ky as i32, t, s.bottom() + dp(4.0, d) - ky as i32);
        c.fill_rect(Rect::new(line.x - 1, line.y, line.w + 2, line.h), pal.window.with_alpha(0xA0));
        c.fill_rect(line, pal.text.with_alpha(255));
        let cx = line.x as f32 + line.w as f32 / 2.0;
        let k = if matches!(self.drag, Drag::Scrub { .. }) { dpf(6.0, d) } else { dpf(5.0, d) };
        c.fill_circle(cx, ky, k + 1.0, pal.window.with_alpha(255));
        c.fill_circle(cx, ky, k, pal.text.with_alpha(255));
    }

    /// The time under the pointer, or the length of the part being trimmed.
    fn paint_bubble(&self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, d: u32) {
        let scale = self.scale();
        let (x, label) = match (&self.drag, self.hover_x) {
            (Drag::Edge { part, start, .. }, _) => {
                let Some(s) = self.edits.segments.get(*part) else { return };
                (scale.x_of(if *start { s.start } else { s.end }), clock(s.len()))
            }
            (Drag::None | Drag::Scrub { .. }, Some(x)) => {
                let x = x.clamp(self.l.strip.x, self.l.strip.right());
                let t = scale.t_of(x);
                match self.edits.to_out(t) {
                    Some(o) => (x, clock(o)),
                    None if t >= self.status.duration => (x, clock(out_time(&self.edits, t))),
                    None => (x, vs().cut_out.to_string()),
                }
            }
            _ => return,
        };
        let fs = dp(12.0, d);
        let (tw, _) = text.measure(&label, fs, NORMAL);
        let (w, h) = (tw + dp(14.0, d), dp(22.0, d));
        let p = self.l.panel;
        let bx = (x - w / 2).min(p.right() - w - dp(4.0, d)).max(p.x + dp(4.0, d));
        bubble(c, text, Rect::new(bx, self.l.ruler.y - h + dp(2.0, d), w, h), &label, fs, pal, d);
    }

    fn paint_tip(&self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, d: u32) {
        let Some((a, r)) = self.tip.and_then(|a| self.button(a).map(|r| (a, r))) else { return };
        let (label, key) = self.label(a);
        let label = if key.is_empty() { label.to_string() } else { format!("{label} ({key})") };
        let fs = dp(12.0, d);
        let (tw, _) = text.measure(&label, fs, NORMAL);
        let (w, h) = (tw + dp(16.0, d), dp(28.0, d));
        let p = self.l.panel;
        let x = (r.x + (r.w - w) / 2).min(p.right() - w - dp(4.0, d)).max(p.x + dp(4.0, d));
        bubble(c, text, Rect::new(x, r.y - h - dp(8.0, d), w, h), &label, fs, pal, d);
    }

    // --- Export progress -----------------------------------------------------------------------

    fn paint_job(&self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, d: u32) {
        let Some(e) = &self.export else { return };
        let s = vs();
        let l = &self.l;
        let r = l.pill;
        let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
        let rad = dpf(8.0, d);
        c.shadow(x, y + 2.0, w, h, rad, dpf(8.0, d), 48);
        c.fill_round_rect(x, y, w, h, rad, pal.flyout);
        c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.flyout_border);
        let label = match e.job.target {
            Target::Gif(_) => s.making_gif,
            Target::Mp4 => s.making_mp4,
            Target::Mp4Small => s.making_small,
        };
        let progress = e.job.progress();
        let pct = (progress * 100.0).round() as i32;
        let tr = Rect::new(r.x + dp(16.0, d), r.y, l.cancel.x - r.x - dp(24.0, d), r.h - dp(4.0, d));
        text.draw(c, &format!("{label} {pct} %"), tr, dp(13.0, d), NORMAL, pal.text, Align::Left);
        standard_button(c, text, l.cancel, s.cancel, pal, self.hover == Part::CancelJob, d);
        // Progress line along the bottom edge.
        let (bx, bw, bh) = (x + rad, w - 2.0 * rad, dpf(3.0, d));
        let by = y + h - bh - dpf(3.0, d);
        c.fill_round_rect(bx, by, bw, bh, bh / 2.0, pal.control_border);
        c.fill_round_rect(bx, by, (bw * progress).max(bh), bh, bh / 2.0, pal.accent);
    }
}

// --- Helpers -----------------------------------------------------------------------------------

/// Border of `t` pixels along the inside of `r`, as four plain fills.
fn frame_rect(c: &mut Canvas, r: Rect, t: i32, color: Color) {
    c.fill_rect(Rect::new(r.x, r.y, r.w, t), color);
    c.fill_rect(Rect::new(r.x, r.bottom() - t, r.w, t), color);
    c.fill_rect(Rect::new(r.x, r.y + t, t, r.h - 2 * t), color);
    c.fill_rect(Rect::new(r.right() - t, r.y + t, t, r.h - 2 * t), color);
}

/// Small floating label.
fn bubble(c: &mut Canvas, text: &mut TextRenderer, r: Rect, label: &str, fs: i32, pal: &Palette, d: u32) {
    let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
    let rad = dpf(4.0, d);
    c.shadow(x, y + 1.0, w, h, rad, dpf(6.0, d), 40);
    c.fill_round_rect(x, y, w, h, rad, pal.flyout);
    c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.flyout_border);
    text.draw(c, label, r, fs, NORMAL, pal.text, Align::Center);
}

fn play_triangle(c: &mut Canvas, cx: f32, cy: f32, s: f32, color: Color) {
    let pts = [(cx - s * 0.7, cy - s), (cx + s * 0.9, cy), (cx - s * 0.7, cy + s)];
    let bbox = Rect::new((cx - s * 2.0) as i32, (cy - s * 2.0) as i32, (s * 4.0) as i32 + 2, (s * 4.0) as i32 + 2);
    let mut m = polygon_mask(&pts, bbox);
    m.polyline(&pts, 0.6, true);
    c.blend_mask(&m, color);
}

/// The commands without an icon in the shared set, on the same 16×16 grid and stroke weight.
fn draw_glyph(c: &mut Canvas, a: Act, r: Rect, size: f32, color: Color) {
    let x = (r.x as f32 + (r.w as f32 - size) / 2.0).round();
    let y = (r.y as f32 + (r.h as f32 - size) / 2.0).round();
    let side = size.ceil() as i32 + 3;
    let mut m = Mask::new(Rect::new(x as i32 - 1, y as i32 - 1, side, side));
    let s = size / 16.0;
    let rad = (s * 0.55).max(0.5);
    let at = |px: f32, py: f32| (x + px * s, y + py * s);
    match a {
        Act::Split => {
            // Two halves of a film clip and the cut between them.
            m.polyline(&[at(5.0, 3.5), at(1.8, 3.5), at(1.8, 12.5), at(5.0, 12.5)], rad, false);
            m.polyline(&[at(11.0, 3.5), at(14.2, 3.5), at(14.2, 12.5), at(11.0, 12.5)], rad, false);
            m.polyline(&[at(8.0, 1.5), at(8.0, 14.5)], rad, false);
        }
        Act::Hide => {
            // A frame with a mosaic in the middle.
            let o = at(1.5, 2.5);
            m.ring_round_rect(o.0, o.1, 13.0 * s, 11.0 * s, 2.0 * s, rad * 2.0);
            for (px, py) in [(4.0, 5.0), (8.0, 5.0), (6.0, 7.0), (10.0, 7.0), (4.0, 9.0), (8.0, 9.0)] {
                let o = at(px, py);
                m.fill_round_rect(o.0, o.1, 2.0 * s, 2.0 * s, 0.0);
            }
        }
        _ => {
            // Reset: an arrow going round to where it began.
            let o = at(8.0, 8.5);
            m.arc(o.0, o.1, 5.5 * s, -0.75 * PI, 0.95 * PI, rad * 2.0);
            m.polyline(&[at(3.9, 1.2), at(3.9, 4.7), at(7.4, 4.7)], rad, false);
        }
    }
    c.blend_mask(&m, color);
}
