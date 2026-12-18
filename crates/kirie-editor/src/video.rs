//! Screen recordings in the editor: a player (frame, play/pause, timeline) on the canvas, and
//! copy / save / export of the video in several formats.
//!
//! "Copy" puts an animated GIF on the clipboard by default (Settings can switch it to the MP4),
//! as a file the way Explorer copies files, so it pastes as an animation in chats, mail,
//! documents and browsers. The arrow next to it offers the other formats.

use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};

use kirie_core::i18n::{lang, Lang};
use kirie_core::raster::{polygon_mask, Canvas, Color, Rect};
use kirie_core::settings::{self, GifQuality, VideoCopy};
use kirie_core::text::{Align, TextRenderer, NORMAL, SEMIBOLD};
use kirie_core::theme::Palette;
use kirie_core::win::{dp, dpf, from_wide, wide};
use kirie_core::{clipboard, paths};
use kirie_record::export::{self, ExportError, Job, Target};
use kirie_record::playback::{Playback, Status};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_EXPLORER, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::WM_APP;

/// A new frame or player status is ready.
pub const WM_APP_VIDEO: u32 = WM_APP + 25;
/// An export finished.
pub const WM_APP_EXPORT: u32 = WM_APP + 26;
/// Repaints the export progress.
pub const TIMER_EXPORT: usize = 4;

/// File extensions the editor opens as videos.
pub fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("mp4")).unwrap_or(false)
}

// --- Strings -----------------------------------------------------------------------------------

pub struct VStrings {
    pub copy_gif: &'static str,
    pub copy_mp4: &'static str,
    pub copy_small: &'static str,
    pub copy_frame: &'static str,
    pub save_gif: &'static str,
    pub save_small: &'static str,
    pub more_formats: &'static str,
    pub making_gif: &'static str,
    pub making_small: &'static str,
    pub cancel: &'static str,
    pub gif_copied: &'static str,
    pub mp4_copied: &'static str,
    pub frame_copied: &'static str,
    pub saved: &'static str,
    pub export_failed: &'static str,
    pub cant_play: &'static str,
    pub mp4_files: &'static str,
    pub gif_files: &'static str,
    pub small_files: &'static str,
    /// Settings page.
    pub copy_setting: &'static str,
    pub copy_setting_desc: &'static str,
    pub copy_as_gif: &'static str,
    pub copy_as_mp4: &'static str,
    pub quality_setting: &'static str,
    pub quality_setting_desc: &'static str,
    pub quality_small: &'static str,
    pub quality_balanced: &'static str,
    pub quality_high: &'static str,
}

static ES: VStrings = VStrings {
    copy_gif: "Copiar como GIF",
    copy_mp4: "Copiar como vídeo MP4",
    copy_small: "Copiar como MP4 ligero (720p)",
    copy_frame: "Copiar fotograma actual",
    save_gif: "Guardar como GIF…",
    save_small: "Guardar como MP4 ligero…",
    more_formats: "Más formatos",
    making_gif: "Creando GIF…",
    making_small: "Comprimiendo vídeo…",
    cancel: "Cancelar",
    gif_copied: "GIF copiado en el portapapeles",
    mp4_copied: "Vídeo copiado en el portapapeles",
    frame_copied: "Fotograma copiado en el portapapeles",
    saved: "Guardado",
    export_failed: "No se pudo convertir el vídeo",
    cant_play: "No se puede reproducir este vídeo",
    mp4_files: "Vídeo MP4",
    gif_files: "GIF animado",
    small_files: "MP4 ligero, 720p",
    copy_setting: "Al copiar una grabación",
    copy_setting_desc: "Lo que se pega después de pulsar Copiar o Ctrl+C",
    copy_as_gif: "GIF animado",
    copy_as_mp4: "Vídeo MP4",
    quality_setting: "Calidad de los GIF",
    quality_setting_desc: "Más fluidez y nitidez, o archivos más ligeros para chats",
    quality_small: "Ligera (10 fps, 480 px)",
    quality_balanced: "Equilibrada (15 fps, 800 px)",
    quality_high: "Alta (24 fps, 1280 px)",
};

static EN: VStrings = VStrings {
    copy_gif: "Copy as GIF",
    copy_mp4: "Copy as MP4 video",
    copy_small: "Copy as light MP4 (720p)",
    copy_frame: "Copy current frame",
    save_gif: "Save as GIF…",
    save_small: "Save as light MP4…",
    more_formats: "More formats",
    making_gif: "Making GIF…",
    making_small: "Compressing video…",
    cancel: "Cancel",
    gif_copied: "GIF copied to the clipboard",
    mp4_copied: "Video copied to the clipboard",
    frame_copied: "Frame copied to the clipboard",
    saved: "Saved",
    export_failed: "Couldn't convert the video",
    cant_play: "This video can't be played",
    mp4_files: "MP4 video",
    gif_files: "Animated GIF",
    small_files: "Light MP4, 720p",
    copy_setting: "When copying a recording",
    copy_setting_desc: "What pastes after Copy or Ctrl+C",
    copy_as_gif: "Animated GIF",
    copy_as_mp4: "MP4 video",
    quality_setting: "GIF quality",
    quality_setting_desc: "Smoother and sharper, or lighter files for chats",
    quality_small: "Light (10 fps, 480 px)",
    quality_balanced: "Balanced (15 fps, 800 px)",
    quality_high: "High (24 fps, 1280 px)",
};

pub fn vs() -> &'static VStrings {
    match lang() {
        Lang::Es => &ES,
        Lang::En => &EN,
    }
}

pub fn quality_label(q: GifQuality) -> &'static str {
    let s = vs();
    match q {
        GifQuality::Small => s.quality_small,
        GifQuality::Balanced => s.quality_balanced,
        GifQuality::High => s.quality_high,
    }
}

pub fn copy_label(c: VideoCopy) -> &'static str {
    match c {
        VideoCopy::Gif => vs().copy_as_gif,
        VideoCopy::Mp4 => vs().copy_as_mp4,
    }
}

// --- Formats -----------------------------------------------------------------------------------

/// What a finished export is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    Copy,
    Save,
}

/// Every way to copy the recording (the "Copy" arrow menu).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyAs {
    Gif,
    Mp4,
    Small,
    Frame,
}

/// `m:ss` (or `h:mm:ss`) of a 100 ns time.
pub fn clock(t: i64) -> String {
    let secs = (t.max(0) + 5_000_000) / 10_000_000;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    None,
    Play,
    Track,
    Frame,
    Cancel,
}

struct Layout {
    video: Rect,
    bar: Rect,
    play: Rect,
    left_time: Rect,
    track: Rect,
    right_time: Rect,
    pill: Rect,
    cancel: Rect,
}

pub struct VideoView {
    pub path: PathBuf,
    playback: Playback,
    status: Status,
    frame: Option<kirie_core::Image>,
    l: Layout,
    view: (u32, u32),
    hover: Part,
    /// Dragging the timeline; whether to resume playing afterwards.
    seeking: Option<bool>,
    job: Option<(Job, After)>,
    /// Finished temporary exports, reused while the window shows this video.
    made: Vec<(Target, PathBuf)>,
}

fn empty_layout() -> Layout {
    let z = Rect::default();
    Layout { video: z, bar: z, play: z, left_time: z, track: z, right_time: z, pill: z, cancel: z }
}

impl VideoView {
    pub fn open(hwnd: HWND, path: PathBuf, area: Rect, dpi: u32) -> VideoView {
        let mut v = VideoView {
            path: path.clone(),
            playback: Playback::open(path, (1, 1), hwnd, WM_APP_VIDEO),
            status: Status::default(),
            frame: None,
            l: empty_layout(),
            view: (0, 0),
            hover: Part::None,
            seeking: None,
            job: None,
            made: Vec::new(),
        };
        v.layout(area, dpi);
        v
    }

    pub fn layout(&mut self, area: Rect, dpi: u32) {
        let d = dpi;
        let m = dp(24.0, d);
        let bar_h = dp(48.0, d);
        let bw = (area.w - 2 * m).clamp(dp(200.0, d).min(area.w), dp(720.0, d));
        let bar = Rect::new(area.x + (area.w - bw) / 2, area.bottom() - dp(16.0, d) - bar_h, bw, bar_h);
        let video = Rect::from_ltrb(area.x + m, area.y + m, area.right() - m, bar.y - dp(16.0, d));
        let b = dp(36.0, d);
        let play = Rect::new(bar.x + dp(6.0, d), bar.y + (bar_h - b) / 2, b, b);
        let tw = dp(56.0, d);
        let left_time = Rect::new(play.right() + dp(4.0, d), bar.y, tw, bar_h);
        let right_time = Rect::new(bar.right() - dp(12.0, d) - tw, bar.y, tw, bar_h);
        let track = Rect::from_ltrb(left_time.right() + dp(4.0, d), bar.y, right_time.x - dp(8.0, d), bar.bottom());
        let pw = dp(360.0, d).min(area.w - 2 * m);
        let pill = Rect::new(area.x + (area.w - pw) / 2, area.y + dp(12.0, d), pw, dp(48.0, d));
        let cw = dp(84.0, d);
        let cancel = Rect::new(pill.right() - dp(8.0, d) - cw, pill.y + dp(8.0, d), cw, dp(32.0, d));
        self.l = Layout { video, bar, play, left_time, track, right_time, pill, cancel };
        let view = (video.w.max(1) as u32, video.h.max(1) as u32);
        if view != self.view {
            self.view = view;
            self.playback.set_view(view.0, view.1);
        }
    }

    /// A frame or status arrived from the player thread.
    pub fn on_player(&mut self) {
        self.status = self.playback.status();
        if let Some(f) = self.playback.take_frame() {
            self.frame = Some(f);
        }
    }

    pub fn toggle_play(&mut self) {
        if self.status.playing {
            self.playback.pause();
            self.status.playing = false;
        } else {
            self.playback.play();
            self.status.playing = true;
        }
    }

    pub fn seek_by(&mut self, delta: i64) {
        let t = (self.status.position + delta).clamp(0, self.status.duration.max(0));
        self.status.position = t;
        self.playback.seek(t);
    }

    pub fn seek_to(&mut self, t: i64) {
        let t = t.clamp(0, self.status.duration.max(0));
        self.status.position = t;
        self.playback.seek(t);
    }

    fn track_time(&self, x: i32) -> i64 {
        let r = self.l.track;
        if r.w <= 0 {
            return 0;
        }
        let k = ((x - r.x) as f64 / r.w as f64).clamp(0.0, 1.0);
        (k * self.status.duration as f64) as i64
    }

    fn part_at(&self, x: i32, y: i32) -> Part {
        if self.job.is_some() && self.l.cancel.contains(x, y) {
            Part::Cancel
        } else if self.l.play.contains(x, y) {
            Part::Play
        } else if self.l.track.contains(x, y) {
            Part::Track
        } else if self.l.video.contains(x, y) {
            Part::Frame
        } else {
            Part::None
        }
    }

    /// Returns `true` when the view must be repainted.
    pub fn mouse_down(&mut self, x: i32, y: i32) -> bool {
        match self.part_at(x, y) {
            Part::Play | Part::Frame => {
                self.toggle_play();
                true
            }
            Part::Track => {
                let was = self.status.playing;
                if was {
                    self.playback.pause();
                }
                self.seeking = Some(was);
                let t = self.track_time(x);
                self.seek_to(t);
                true
            }
            Part::Cancel => {
                if let Some((job, _)) = self.job.take() {
                    job.cancel();
                }
                true
            }
            Part::None => false,
        }
    }

    pub fn mouse_move(&mut self, x: i32, y: i32) -> bool {
        if self.seeking.is_some() {
            let t = self.track_time(x);
            self.seek_to(t);
            return true;
        }
        let h = self.part_at(x, y);
        if h != self.hover {
            self.hover = h;
            return true;
        }
        false
    }

    pub fn mouse_up(&mut self) -> bool {
        match self.seeking.take() {
            Some(resume) => {
                if resume {
                    self.playback.play();
                    self.status.playing = true;
                }
                true
            }
            None => false,
        }
    }

    pub fn mouse_leave(&mut self) {
        self.hover = Part::None;
    }

    /// Player keys. Returns `true` when handled.
    pub fn key(&mut self, vk: u32) -> bool {
        const SPACE: u32 = 0x20;
        const END: u32 = 0x23;
        const HOME: u32 = 0x24;
        const LEFT: u32 = 0x25;
        const RIGHT: u32 = 0x27;
        match vk {
            SPACE => self.toggle_play(),
            LEFT => self.seek_by(-50_000_000),
            RIGHT => self.seek_by(50_000_000),
            HOME => self.seek_to(0),
            END => self.seek_to(self.status.duration),
            _ => return false,
        }
        true
    }

    /// The frame on screen at full size (for "copy frame").
    pub fn current_frame(&self) -> Option<kirie_core::Image> {
        self.playback.current_frame()
    }

    // --- Copy / save / export -----------------------------------------------------------------

    pub fn stem(&self) -> String {
        self.path.file_stem().and_then(|s| s.to_str()).unwrap_or("Kirie").to_string()
    }

    /// Starts making `target` into `dest` (cancelling a running export).
    fn start(&mut self, hwnd: HWND, target: Target, dest: PathBuf, after: After) {
        if let Some((job, _)) = self.job.take() {
            job.cancel();
        }
        let job = export::start(self.path.clone(), dest, target, hwnd, WM_APP_EXPORT);
        self.job = Some((job, after));
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::SetTimer(hwnd, TIMER_EXPORT, 100, None);
        }
    }

    /// Copies the recording in the format chosen in Settings. Returns a message to flash, if
    /// the copy is already done.
    pub fn copy_default(&mut self, hwnd: HWND) -> Option<String> {
        match settings::current().video_copy {
            VideoCopy::Gif => self.copy_as(hwnd, CopyAs::Gif),
            VideoCopy::Mp4 => self.copy_as(hwnd, CopyAs::Mp4),
        }
    }

    pub fn copy_as(&mut self, hwnd: HWND, how: CopyAs) -> Option<String> {
        let s = vs();
        let target = match how {
            CopyAs::Mp4 => {
                return clipboard::copy_files(hwnd, std::slice::from_ref(&self.path)).then(|| s.mp4_copied.to_string());
            }
            CopyAs::Frame => {
                let img = self.current_frame()?;
                return clipboard::copy_image(hwnd, &img).then(|| s.frame_copied.to_string());
            }
            CopyAs::Gif => Target::Gif(settings::current().gif_quality),
            CopyAs::Small => Target::Mp4Small,
        };
        if let Some((_, p)) = self.made.iter().find(|(t, p)| *t == target && p.exists()) {
            let p = p.clone();
            return copy_made(hwnd, target, &p);
        }
        let name = match target {
            Target::Gif(_) => format!("{}.gif", self.stem()),
            Target::Mp4Small => format!("{} (720p).mp4", self.stem()),
        };
        let dir = std::env::temp_dir().join("Kirie").join("export");
        let _ = std::fs::create_dir_all(&dir);
        self.start(hwnd, target, dir.join(name), After::Copy);
        None
    }

    /// Saves to `dest` as chosen in [`ask_save`] (`kind`: 1 MP4, 2 GIF, 3 light MP4). Returns the
    /// message to flash when already done.
    pub fn save_to(&mut self, hwnd: HWND, dest: PathBuf, kind: u32) -> Option<String> {
        match kind {
            2 => self.start(hwnd, Target::Gif(settings::current().gif_quality), dest, After::Save),
            3 => self.start(hwnd, Target::Mp4Small, dest, After::Save),
            _ => {
                let ok = dest == self.path || std::fs::copy(&self.path, &dest).is_ok();
                return Some(if ok { vs().saved.to_string() } else { kirie_core::i18n::t().save_failed.to_string() });
            }
        }
        None
    }

    /// An export ended: copy or report it. Returns the message to flash.
    pub fn export_done(&mut self, hwnd: HWND) -> Option<String> {
        let (job, after) = self.job.as_ref()?;
        let result = job.take_result()?;
        let (target, after) = (job.target, *after);
        self.job = None;
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, TIMER_EXPORT);
        }
        match result {
            Ok(path) => match after {
                After::Copy => {
                    self.made.retain(|(t, _)| *t != target);
                    self.made.push((target, path.clone()));
                    copy_made(hwnd, target, &path)
                }
                After::Save => Some(vs().saved.to_string()),
            },
            Err(ExportError::Cancelled) => None,
            Err(ExportError::Failed(_)) => Some(vs().export_failed.to_string()),
        }
    }

    // --- Painting ------------------------------------------------------------------------------

    pub fn paint(&mut self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, dpi: u32) {
        let d = dpi;
        let l = &self.l;
        if self.status.failed {
            text.draw(c, vs().cant_play, l.video, dp(14.0, d), NORMAL, pal.text_secondary, Align::Center);
        } else if let Some(f) = &self.frame {
            let (fw, fh) = (f.width as i32, f.height as i32);
            let x = l.video.x + (l.video.w - fw) / 2;
            let y = l.video.y + (l.video.h - fh) / 2;
            c.copy_from(&f.pixels, fw, fh, x, y);
            c.stroke_round_rect(
                x as f32 - 1.0,
                y as f32 - 1.0,
                fw as f32 + 2.0,
                fh as f32 + 2.0,
                0.0,
                1.0,
                pal.divider,
            );
            // Big play button over a paused video.
            if !self.status.playing && self.seeking.is_none() {
                let (cx, cy) = (x as f32 + fw as f32 / 2.0, y as f32 + fh as f32 / 2.0);
                let r = dpf(28.0, d);
                let hover = self.hover == Part::Frame;
                c.fill_circle(cx, cy, r, Color::argb(if hover { 0xC0 } else { 0x99 }, 0, 0, 0));
                play_triangle(c, cx + dpf(2.0, d), cy, dpf(11.0, d), Color::WHITE);
            }
        }
        self.paint_bar(c, text, pal, d);
        self.paint_job(c, text, pal, d);
    }

    fn paint_bar(&self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, d: u32) {
        let l = &self.l;
        let (x, y, w, h) = (l.bar.x as f32, l.bar.y as f32, l.bar.w as f32, l.bar.h as f32);
        let rad = dpf(8.0, d);
        c.shadow(x, y + 2.0, w, h, rad, dpf(8.0, d), 40);
        c.fill_round_rect(x, y, w, h, rad, pal.flyout);
        c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.flyout_border);
        // Play / pause.
        let p = l.play;
        if self.hover == Part::Play {
            c.fill_round_rect(p.x as f32, p.y as f32, p.w as f32, p.h as f32, dpf(4.0, d), pal.hover);
        }
        let (cx, cy) = (p.x as f32 + p.w as f32 / 2.0, p.y as f32 + p.h as f32 / 2.0);
        if self.status.playing {
            let (bw, bh, gap) = (dpf(3.5, d), dpf(14.0, d), dpf(3.5, d));
            c.fill_round_rect(cx - gap / 2.0 - bw, cy - bh / 2.0, bw, bh, dpf(1.0, d), pal.text);
            c.fill_round_rect(cx + gap / 2.0, cy - bh / 2.0, bw, bh, dpf(1.0, d), pal.text);
        } else {
            play_triangle(c, cx + dpf(1.0, d), cy, dpf(7.0, d), pal.text);
        }
        // Times.
        let fs = dp(12.0, d);
        let pos = self.status.position.min(self.status.duration.max(self.status.position));
        text.draw(c, &clock(pos), l.left_time, fs, NORMAL, pal.text, Align::Center);
        text.draw(c, &clock(self.status.duration), l.right_time, fs, NORMAL, pal.text_secondary, Align::Center);
        // Timeline.
        let t = l.track;
        let th = dpf(4.0, d);
        let ty = t.y as f32 + t.h as f32 / 2.0 - th / 2.0;
        c.fill_round_rect(t.x as f32, ty, t.w as f32, th, th / 2.0, pal.control_border);
        let k = if self.status.duration > 0 {
            (pos as f64 / self.status.duration as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let fx = t.x as f32 + t.w as f32 * k;
        c.fill_round_rect(t.x as f32, ty, (fx - t.x as f32).max(th), th, th / 2.0, pal.accent);
        let knob = if self.hover == Part::Track || self.seeking.is_some() { dpf(8.0, d) } else { dpf(6.0, d) };
        c.fill_circle(fx, ty + th / 2.0, knob + dpf(1.0, d), pal.flyout_border);
        c.fill_circle(fx, ty + th / 2.0, knob, pal.accent);
    }

    fn paint_job(&self, c: &mut Canvas, text: &mut TextRenderer, pal: &Palette, d: u32) {
        let Some((job, _)) = &self.job else { return };
        let s = vs();
        let l = &self.l;
        let r = l.pill;
        let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
        let rad = dpf(8.0, d);
        c.shadow(x, y + 2.0, w, h, rad, dpf(8.0, d), 48);
        c.fill_round_rect(x, y, w, h, rad, pal.flyout);
        c.stroke_round_rect(x, y, w, h, rad, 1.0, pal.flyout_border);
        let label = match job.target {
            Target::Gif(_) => s.making_gif,
            Target::Mp4Small => s.making_small,
        };
        let pct = (job.progress() * 100.0).round() as i32;
        let tr = Rect::new(r.x + dp(16.0, d), r.y, l.cancel.x - r.x - dp(24.0, d), r.h - dp(4.0, d));
        text.draw(c, &format!("{label} {pct} %"), tr, dp(13.0, d), NORMAL, pal.text, Align::Left);
        let cr = l.cancel;
        let hover = self.hover == Part::Cancel;
        c.fill_round_rect(
            cr.x as f32,
            cr.y as f32,
            cr.w as f32,
            cr.h as f32,
            dpf(4.0, d),
            if hover { pal.control.mix(pal.hover, 0.5) } else { pal.control },
        );
        c.stroke_round_rect(cr.x as f32, cr.y as f32, cr.w as f32, cr.h as f32, dpf(4.0, d), 1.0, pal.control_border);
        text.draw(c, s.cancel, cr, dp(13.0, d), SEMIBOLD, pal.text, Align::Center);
        // Progress line along the bottom edge.
        let (bx, bw, bh) = (x + rad, w - 2.0 * rad, dpf(3.0, d));
        let by = y + h - bh - dpf(3.0, d);
        c.fill_round_rect(bx, by, bw, bh, bh / 2.0, pal.control_border);
        c.fill_round_rect(bx, by, (bw * job.progress()).max(bh), bh, bh / 2.0, pal.accent);
    }
}

impl Drop for VideoView {
    fn drop(&mut self) {
        if let Some((job, _)) = self.job.take() {
            job.cancel();
        }
    }
}

fn play_triangle(c: &mut Canvas, cx: f32, cy: f32, s: f32, color: Color) {
    let pts = [(cx - s * 0.7, cy - s), (cx + s * 0.9, cy), (cx - s * 0.7, cy + s)];
    let bbox = Rect::new((cx - s * 2.0) as i32, (cy - s * 2.0) as i32, (s * 4.0) as i32 + 2, (s * 4.0) as i32 + 2);
    let mut m = polygon_mask(&pts, bbox);
    m.polyline(&pts, 0.6, true);
    c.blend_mask(&m, color);
}

fn copy_made(hwnd: HWND, target: Target, path: &Path) -> Option<String> {
    let s = vs();
    let ok = clipboard::copy_files(hwnd, &[path.to_path_buf()]);
    let msg = match target {
        Target::Gif(_) => s.gif_copied,
        Target::Mp4Small => s.mp4_copied,
    };
    Some(if ok { msg.to_string() } else { s.export_failed.to_string() })
}

/// "Save as" for videos, with file type `index` preselected. Returns the path and the chosen
/// type (1 MP4, 2 GIF, 3 light MP4). Run it outside the window procedure (it pumps messages).
pub fn ask_save(owner: HWND, stem: &str, index: u32) -> Option<(PathBuf, u32)> {
    let s = vs();
    let filter =
        format!("{} (*.mp4)\0*.mp4\0{} (*.gif)\0*.gif\0{} (*.mp4)\0*.mp4\0", s.mp4_files, s.gif_files, s.small_files);
    let filter_w = wide(&filter);
    let suggested = if index == 3 { format!("{stem} (720p)") } else { stem.to_string() };
    let mut buf = vec![0u16; 4096];
    for (i, c) in suggested.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    let dir = wide(&paths::recordings_dir().display().to_string());
    let ext = wide(if index == 2 { "gif" } else { "mp4" });
    unsafe {
        let mut ofn: OPENFILENAMEW = zeroed();
        ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter_w.as_ptr();
        ofn.nFilterIndex = index;
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrInitialDir = dir.as_ptr();
        ofn.lpstrDefExt = ext.as_ptr();
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER;
        if GetSaveFileNameW(&mut ofn) == 0 {
            return None;
        }
        let kind = ofn.nFilterIndex.clamp(1, 3);
        let mut p = PathBuf::from(from_wide(&buf));
        let wanted = if kind == 2 { "gif" } else { "mp4" };
        let ok = p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case(wanted)).unwrap_or(false);
        if !ok {
            let mut name = p.file_name().map(|n| n.to_os_string()).unwrap_or_default();
            name.push(".");
            name.push(wanted);
            p.set_file_name(name);
        }
        Some((p, kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_format() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(95_000_000), "0:10");
        assert_eq!(clock(36_610_000_000), "1:01:01");
    }

    #[test]
    fn mp4_is_video() {
        assert!(is_video(Path::new("C:\\clip.MP4")));
        assert!(!is_video(Path::new("C:\\shot.png")));
    }
}
