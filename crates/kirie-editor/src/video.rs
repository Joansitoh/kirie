//! Screen recordings and animated GIFs in the editor: a player with a small non-destructive
//! editor under it (trim, split, delete parts, crop, hide areas, speed), and copy / save /
//! export of the result in several formats.
//!
//! "Copy" puts an animated GIF on the clipboard by default (Settings can switch it to the MP4),
//! as a file the way Explorer copies files, so it pastes as an animation in chats, mail,
//! documents and browsers. The arrow next to it offers the other formats.
//!
//! Edits live in an [`EditList`] and are only applied when exporting: the original file is
//! never written to. Positions are kept in *source* time; the clock shows *output* time.

use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kirie_core::icons::Icon;
use kirie_core::raster::Rect;
use kirie_core::settings::{self, VideoCopy};
use kirie_core::theme::current_palette;
use kirie_core::ui::{popup_recently_closed, show_menu, MenuItem};
use kirie_core::win::{defer, dp, dpi_of, from_wide, wide};
use kirie_core::{clipboard, paths, Image};
use kirie_record::edit::EditList;
use kirie_record::export::{self, ExportError, Job, Target};
use kirie_record::playback::{Playback, Status};
use kirie_record::scale::fit_size;
use kirie_record::strip::Strip;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, InvalidateRect};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_EXPLORER, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer, WM_APP};

use crate::window::{flash_message, with_video};

#[path = "video_paint.rs"]
mod paint;
#[path = "video_strings.rs"]
mod strings;
#[path = "video_timeline.rs"]
mod timeline;

pub use strings::{copy_label, quality_label, vs};

use strings::speed_label;
use timeline::{drag_box, even, grip_at, handle_at, FrameMap, Grip, Scale};

/// A new frame, thumbnail or player status is ready.
pub const WM_APP_VIDEO: u32 = WM_APP + 25;
/// An export finished.
pub const WM_APP_EXPORT: u32 = WM_APP + 26;
/// Repaints the export progress.
pub const TIMER_EXPORT: usize = 4;
/// Shows the tooltip of a button; handled by [`tip_timer`], not by the window.
const TIMER_TIP: usize = 40;

/// Nominal length of a frame, in 100 ns units.
const FRAME: i64 = 333_333;
/// How far the arrow keys jump.
const JUMP: i64 = 50_000_000;
/// Smallest crop side; [`even`] may take up to two pixels off.
const MIN_CROP: i32 = 18;
/// Smallest hidden area.
const MIN_AREA: i32 = 8;
/// Thumbnails read for the timeline.
const THUMBS: u32 = 24;
/// Playback speeds on offer, in percent.
const SPEEDS: [u32; 8] = [25, 50, 75, 100, 125, 150, 200, 400];

/// File extensions the editor opens as videos: MP4, and GIFs with more than one frame.
pub fn is_video(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    ext.eq_ignore_ascii_case("mp4") || (ext.eq_ignore_ascii_case("gif") && kirie_record::decoder::is_animated_gif(path))
}

// --- Formats -----------------------------------------------------------------------------------

/// What a finished export is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    Copy,
    Save,
    Share,
    OpenWith,
}

/// Every way to copy the recording (the "Copy" arrow menu).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyAs {
    Gif,
    Mp4,
    Small,
    Frame,
}

/// A running export and the edits it was started with.
struct Export {
    job: Job,
    after: After,
    edits: EditList,
}

/// `m:ss.t` (or `h:mm:ss.t`) of a 100 ns time, tenths rounded down.
fn clock(t: i64) -> String {
    let tenths = t.max(0) / 1_000_000;
    let (h, m, s, f) = (tenths / 36_000, tenths / 600 % 60, tenths / 10 % 60, tenths % 10);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{f}")
    } else {
        format!("{m}:{s:02}.{f}")
    }
}

/// Output time of source time `t`; inside a cut, that of the next kept moment.
fn out_time(edits: &EditList, t: i64) -> i64 {
    match edits.next_kept(t) {
        Some(k) => edits.to_out(k).unwrap_or(0),
        None => edits.out_duration(),
    }
}

// --- View --------------------------------------------------------------------------------------

/// Pointer shape over the player, mapped to a system cursor by the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCursor {
    Arrow,
    Hand,
    Cross,
    Move,
    SizeWE,
    SizeNS,
    SizeNWSE,
    SizeNESW,
}

/// Everything a button, a key or a menu entry can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Play,
    Split,
    Delete,
    SetStart,
    SetEnd,
    Crop,
    Hide,
    Speed,
    Undo,
    Redo,
    Reset,
    /// Removes the selected hidden area.
    RemoveArea,
    /// Leaves the crop or hide mode, keeping the result.
    Apply,
    /// Leaves the crop mode without cropping.
    Cancel,
}

/// The right-click menu, in order; `None` is a separator.
const MENU: [Option<Act>; 15] = [
    Some(Act::Play),
    None,
    Some(Act::SetStart),
    Some(Act::SetEnd),
    Some(Act::Split),
    Some(Act::Delete),
    None,
    Some(Act::Crop),
    Some(Act::Hide),
    Some(Act::Speed),
    None,
    Some(Act::Undo),
    Some(Act::Redo),
    None,
    Some(Act::Reset),
];

/// What the pointer does over the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Click plays and pauses.
    Normal,
    /// Choosing the visible area (source pixels), shown over the whole frame.
    Crop(Rect),
    /// Drawing and editing the hidden areas.
    Hide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    None,
    Button(Act),
    /// The filmstrip and the scrubbing line above it.
    Strip,
    Frame,
    /// "Cancel" on the export pill.
    CancelJob,
}

enum Drag {
    None,
    /// Moving the playhead; whether to resume playing afterwards.
    Scrub {
        resume: bool,
    },
    /// Trimming one side of a part. `grab` is the distance from the edge to the pointer.
    Edge {
        part: usize,
        start: bool,
        grab: i32,
        before: EditList,
    },
    /// Changing the crop rectangle, `rect` when the drag started.
    Crop {
        grip: Grip,
        from: (i32, i32),
        rect: Rect,
    },
    /// Drawing a new hidden area from this point (source pixels).
    NewArea {
        from: (i32, i32),
    },
    /// Moving or resizing a hidden area.
    Area {
        index: usize,
        grip: Grip,
        from: (i32, i32),
        rect: Rect,
        before: EditList,
    },
}

#[derive(Default)]
struct Layout {
    /// Where the frame is centred.
    video: Rect,
    /// The editing panel along the bottom.
    panel: Rect,
    time: Rect,
    /// Free room between the clock and the buttons: size of the crop, or a hint.
    hint: Rect,
    buttons: Vec<(Act, Rect)>,
    seps: Vec<Rect>,
    /// Scrubbing line above the filmstrip (the playhead's knob runs along it).
    ruler: Rect,
    strip: Rect,
    /// Export progress.
    pill: Rect,
    cancel: Rect,
}

pub struct VideoView {
    pub path: PathBuf,
    hwnd: HWND,
    playback: Playback,
    status: Status,
    frame: Option<Image>,
    dpi: u32,
    area: Rect,
    l: Layout,
    view: (u32, u32),
    hover: Part,
    /// Pointer position over the timeline, for the time bubble.
    hover_x: Option<i32>,
    pressed: Option<Act>,
    tip: Option<Act>,
    wheel: f32,
    /// The length is known, so the recording can be edited.
    ready: bool,
    /// Playhead, in source time.
    pos: i64,
    edits: EditList,
    undo: Vec<EditList>,
    redo: Vec<EditList>,
    /// Edits of the last finished export: nothing is lost by closing while they match.
    exported: Option<EditList>,
    /// Selected part.
    sel: Option<usize>,
    /// Selected hidden area.
    area_sel: Option<usize>,
    /// Hidden area being drawn.
    area_draft: Option<Rect>,
    mode: Mode,
    drag: Drag,
    strip: Strip,
    thumbs: Vec<(i64, Arc<Image>)>,
    /// Composed filmstrip, normal and as shown for cut parts, and what it was made for.
    strip_img: Image,
    strip_cut: Image,
    strip_key: Option<(i32, i32, usize, i64, bool)>,
    export: Option<Export>,
    /// Finished temporary exports of the current edits, reused while they do not change.
    made: Vec<(Target, PathBuf)>,
}

fn strip_height(dpi: u32) -> i32 {
    dp(44.0, dpi)
}

impl VideoView {
    pub fn open(hwnd: HWND, path: PathBuf, area: Rect, dpi: u32) -> VideoView {
        let strip = Strip::open(path.clone(), THUMBS, strip_height(dpi).max(1) as u32, hwnd, WM_APP_VIDEO);
        let mut v = VideoView {
            path: path.clone(),
            hwnd,
            playback: Playback::open(path, (1, 1), hwnd, WM_APP_VIDEO),
            status: Status::default(),
            frame: None,
            dpi,
            area,
            l: Layout::default(),
            view: (0, 0),
            hover: Part::None,
            hover_x: None,
            pressed: None,
            tip: None,
            wheel: 0.0,
            ready: false,
            pos: 0,
            edits: EditList::whole(0),
            undo: Vec::new(),
            redo: Vec::new(),
            exported: None,
            sel: None,
            area_sel: None,
            area_draft: None,
            mode: Mode::Normal,
            drag: Drag::None,
            strip,
            thumbs: Vec::new(),
            strip_img: Image::default(),
            strip_cut: Image::default(),
            strip_key: None,
            export: None,
            made: Vec::new(),
        };
        v.layout(area, dpi);
        v
    }

    pub fn layout(&mut self, area: Rect, dpi: u32) {
        self.area = area;
        self.dpi = dpi;
        let d = dpi;
        let m = dp(16.0, d);
        let (row, ruler_h, strip_h) = (dp(36.0, d), dp(14.0, d), strip_height(d));
        let panel_h = dp(6.0, d) + row + dp(4.0, d) + ruler_h + strip_h + dp(12.0, d);
        let panel = Rect::new(area.x, area.bottom() - panel_h, area.w, panel_h);
        let video = Rect::from_ltrb(area.x + m, area.y + m, area.right() - m, (panel.y - m).max(area.y + m + 1));
        let inner = Rect::new(panel.x + m, panel.y + dp(6.0, d), (panel.w - 2 * m).max(1), row);
        let ruler = Rect::new(inner.x, inner.bottom() + dp(4.0, d), inner.w, ruler_h);
        let strip = Rect::new(inner.x, ruler.bottom(), inner.w, strip_h);
        let pw = dp(360.0, d).min(area.w - 2 * m);
        let pill = Rect::new(area.x + (area.w - pw) / 2, area.y + dp(12.0, d), pw, dp(48.0, d));
        let cw = dp(84.0, d);
        let cancel = Rect::new(pill.right() - dp(8.0, d) - cw, pill.y + dp(8.0, d), cw, dp(32.0, d));
        let mut l = Layout { video, panel, ruler, strip, pill, cancel, ..Layout::default() };
        self.place_buttons(&mut l, inner);
        self.l = l;
        let view = (video.w.max(1) as u32, video.h.max(1) as u32);
        if view != self.view {
            self.view = view;
            self.playback.set_view(view.0, view.1);
        }
    }

    /// Play and the clock on the left; the commands of the current mode on the right. Commands
    /// that do not fit are left out, least useful first (keys and the menu still have them).
    fn place_buttons(&self, l: &mut Layout, row: Rect) {
        let d = self.dpi;
        let b = row.h;
        let play = Rect::new(row.x - dp(6.0, d), row.y, b, b);
        l.time = Rect::new(play.right() + dp(6.0, d), row.y, dp(124.0, d), b);
        l.buttons.push((Act::Play, play));
        // (command, width, starts a group).
        let mut items: Vec<(Act, i32, bool)> = match self.mode {
            Mode::Normal => vec![
                (Act::Split, b, false),
                (Act::Delete, b, false),
                (Act::Crop, b, true),
                (Act::Hide, b, false),
                (Act::Speed, dp(64.0, d), false),
                (Act::Undo, b, true),
                (Act::Redo, b, false),
                (Act::Reset, b, false),
            ],
            Mode::Crop(_) => vec![(Act::Cancel, dp(92.0, d), false), (Act::Apply, dp(92.0, d), false)],
            Mode::Hide => vec![
                (Act::RemoveArea, b, false),
                (Act::Undo, b, false),
                (Act::Redo, b, false),
                (Act::Apply, dp(92.0, d), false),
            ],
        };
        let (gap, sep) = (dp(4.0, d), dp(17.0, d));
        let width = |v: &[(Act, i32, bool)]| -> i32 {
            v.iter()
                .enumerate()
                .map(|(i, it)| {
                    it.1 + if i == 0 {
                        0
                    } else if it.2 {
                        sep
                    } else {
                        gap
                    }
                })
                .sum()
        };
        let room = row.right() - l.time.right() - dp(8.0, d);
        for act in [Act::Reset, Act::Redo, Act::Hide, Act::RemoveArea] {
            if width(&items) > room {
                items.retain(|it| it.0 != act);
            }
        }
        let mut x = row.right() - width(&items);
        l.hint = Rect::from_ltrb(l.time.right() + dp(8.0, d), row.y, x - dp(8.0, d), row.bottom());
        for (i, (act, w, group)) in items.into_iter().enumerate() {
            if i > 0 {
                if group {
                    l.seps.push(Rect::new(x + sep / 2, row.y + dp(8.0, d), 1, b - dp(16.0, d)));
                }
                x += if group { sep } else { gap };
            }
            let h = if w == b { b } else { dp(32.0, d) };
            l.buttons.push((act, Rect::new(x, row.y + (b - h) / 2, w, h)));
            x += w;
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.playback.show_uncropped(matches!(mode, Mode::Crop(_)));
        self.area_sel = None;
        self.area_draft = None;
        self.hide_tip();
        self.layout(self.area, self.dpi);
    }

    /// A frame, a thumbnail or the player's status arrived from a worker thread.
    pub fn on_player(&mut self) {
        self.status = self.playback.status();
        if matches!(self.drag, Drag::None) {
            self.pos = self.status.position;
        }
        if !self.ready && self.status.duration > 0 {
            self.ready = true;
            self.edits = EditList::whole(self.status.duration);
            if self.status.gif {
                // GIFs behave as they do everywhere else: they move, over and over.
                self.playback.set_looping(true);
                self.playback.play();
                self.status.playing = true;
            }
        }
        if let Some(f) = self.playback.take_frame() {
            self.frame = Some(f);
        }
        if (self.thumbs.len() as u32) < self.strip.count() {
            self.thumbs = self.strip.thumbs();
        }
    }

    // --- Playback ------------------------------------------------------------------------------

    fn pause(&mut self) {
        if self.status.playing {
            self.playback.pause();
            self.status.playing = false;
        }
    }

    fn play(&mut self) {
        self.playback.play();
        self.status.playing = true;
    }

    fn toggle_play(&mut self) {
        if self.status.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    fn seek_to(&mut self, t: i64) {
        self.pos = t.clamp(0, self.status.duration.max(0));
        self.playback.seek(self.pos);
    }

    /// Jumps in output time, so cut parts are passed over.
    fn seek_by(&mut self, delta: i64) {
        let last = self.edits.out_duration();
        let out = (out_time(&self.edits, self.pos) + delta).clamp(0, last);
        let t = self.edits.to_src(out).min(self.last_frame());
        self.seek_to(t);
    }

    /// Start of the last frame that is kept.
    fn last_frame(&self) -> i64 {
        (self.edits.end() - FRAME).max(self.edits.start())
    }

    fn step(&mut self, dir: i32) {
        self.pause();
        self.playback.step(dir);
    }

    // --- Edits ---------------------------------------------------------------------------------

    fn identity(&self) -> bool {
        !self.ready || self.edits.is_identity(self.status.duration)
    }

    /// `true` when there are edits that were not exported since they changed.
    pub fn dirty(&self) -> bool {
        !self.identity() && self.exported.as_ref() != Some(&self.edits)
    }

    /// Records a finished change (one undo step) made since `before`.
    fn commit(&mut self, before: EditList) {
        if before != self.edits {
            self.undo.push(before);
            self.redo.clear();
            self.edits_changed();
        }
    }

    fn edits_changed(&mut self) {
        // The files stay on disk: the clipboard may still point at them.
        self.made.clear();
        self.sel = self.sel.filter(|&i| i < self.edits.segments.len());
        self.area_sel = self.area_sel.filter(|&i| i < self.edits.covers.len());
        self.playback.set_edits(self.edits.clone());
    }

    /// The part a trim command applies to: the one under the playhead, else the selected one,
    /// else the nearest.
    fn part_to_trim(&self) -> usize {
        let away = |i: usize| {
            let s = self.edits.segments[i];
            (s.start - self.pos).max(self.pos - s.end)
        };
        self.edits
            .segment_at(self.pos)
            .or(self.sel)
            .or_else(|| (0..self.edits.segments.len()).min_by_key(|&i| away(i)))
            .unwrap_or(0)
    }

    fn enabled(&self, a: Act) -> bool {
        match a {
            Act::Play => !self.status.failed,
            Act::Delete => self.ready && self.edits.segments.len() > 1,
            Act::Undo => !self.undo.is_empty(),
            Act::Redo => !self.redo.is_empty(),
            Act::Reset => self.ready && self.edits != EditList::whole(self.status.duration),
            Act::RemoveArea => self.area_sel.is_some(),
            Act::Apply | Act::Cancel => true,
            _ => self.ready,
        }
    }

    fn act(&mut self, hwnd: HWND, a: Act) {
        let needs_length = !matches!(a, Act::Play | Act::Apply | Act::Cancel);
        if needs_length && !self.ready {
            return;
        }
        let before = self.edits.clone();
        match a {
            Act::Play => self.toggle_play(),
            Act::Split => {
                if self.edits.split(self.pos) {
                    // The part that just ended: split twice and Delete drops what is between.
                    self.sel = self.edits.segment_at(self.pos).map(|i| i.saturating_sub(1));
                    self.commit(before);
                } else {
                    notice(hwnd, vs().cant_split);
                }
            }
            Act::Delete => {
                let Some(i) = self.sel.or_else(|| self.edits.segment_at(self.pos)) else { return };
                if self.edits.remove(i) {
                    self.sel = None;
                    self.commit(before);
                    let t = self.edits.next_kept(self.pos).unwrap_or(self.last_frame());
                    if t != self.pos {
                        self.seek_to(t);
                    }
                } else {
                    notice(hwnd, vs().cant_delete);
                }
            }
            Act::SetStart => {
                let i = self.part_to_trim();
                self.edits.set_start(i, self.pos);
                self.commit(before);
            }
            Act::SetEnd => {
                let i = self.part_to_trim();
                // The frame on screen is the last one kept.
                self.edits.set_end(i, self.pos + FRAME, self.status.duration);
                self.commit(before);
            }
            Act::Crop => {
                if self.status.width > 0 && self.status.height > 0 {
                    self.pause();
                    let r = self.edits.visible(self.status.width, self.status.height);
                    self.set_mode(Mode::Crop(r));
                }
            }
            Act::Hide => self.set_mode(Mode::Hide),
            Act::Speed => {
                if !popup_recently_closed() {
                    let r = self.button(Act::Speed).unwrap_or(self.l.time);
                    let anchor = to_screen(hwnd, r);
                    defer(move || speed_menu(hwnd, anchor));
                }
            }
            Act::Undo => {
                if let Some(e) = self.undo.pop() {
                    self.redo.push(std::mem::replace(&mut self.edits, e));
                    self.edits_changed();
                }
            }
            Act::Redo => {
                if let Some(e) = self.redo.pop() {
                    self.undo.push(std::mem::replace(&mut self.edits, e));
                    self.edits_changed();
                }
            }
            Act::Reset => {
                self.edits = EditList::whole(self.status.duration);
                self.sel = None;
                self.commit(before);
            }
            Act::RemoveArea => {
                if let Some(i) = self.area_sel.take().filter(|&i| i < self.edits.covers.len()) {
                    self.edits.covers.remove(i);
                    self.commit(before);
                }
            }
            Act::Apply => {
                if let Mode::Crop(r) = self.mode {
                    let full = Rect::new(0, 0, self.status.width as i32, self.status.height as i32);
                    self.edits.crop = (r != full).then_some(r);
                    self.commit(before);
                }
                self.set_mode(Mode::Normal);
            }
            Act::Cancel => self.set_mode(Mode::Normal),
        }
    }

    fn set_speed(&mut self, percent: u32) {
        if self.ready {
            let before = self.edits.clone();
            self.edits.set_speed(percent);
            self.commit(before);
        }
    }

    // --- Geometry ------------------------------------------------------------------------------

    fn scale(&self) -> Scale {
        Scale { x: self.l.strip.x, w: self.l.strip.w, duration: self.status.duration }
    }

    /// Left and right pixel of every part on the timeline.
    fn part_edges(&self) -> Vec<(i32, i32)> {
        let s = self.scale();
        self.edits.segments.iter().map(|p| (s.x_of(p.start), s.x_of(p.end))).collect()
    }

    fn handle_full(&self) -> i32 {
        dp(10.0, self.dpi)
    }

    /// Trim handle under a point.
    fn handle_under(&self, x: i32, y: i32) -> Option<(usize, bool)> {
        if !self.ready || y < self.l.strip.y {
            return None;
        }
        handle_at(&self.part_edges(), x, self.handle_full(), dp(6.0, self.dpi))
    }

    /// Where the video is on screen. `None` until its size is known.
    fn frame_map(&self) -> Option<FrameMap> {
        let (w, h) = (self.status.width, self.status.height);
        if w == 0 || h == 0 {
            return None;
        }
        let src = match self.mode {
            Mode::Crop(_) => Rect::new(0, 0, w as i32, h as i32),
            _ => self.edits.visible(w, h),
        };
        let v = self.l.video;
        let (fw, fh) = fit_size(src.w as u32, src.h as u32, v.w.max(1) as u32, v.h.max(1) as u32, false);
        let (fw, fh) = (fw as i32, fh as i32);
        Some(FrameMap { src, dst: Rect::new(v.x + (v.w - fw) / 2, v.y + (v.h - fh) / 2, fw, fh) })
    }

    /// Hidden area under a point and what a drag from there would do. The selected one is on
    /// top and can be resized.
    fn area_under(&self, x: i32, y: i32) -> Option<(usize, Grip)> {
        let map = self.frame_map()?;
        if let Some((i, r)) = self.area_sel.and_then(|i| self.edits.covers.get(i).map(|r| (i, *r))) {
            if let Some(g) = grip_at(map.to_screen(r), x, y, dp(8.0, self.dpi)) {
                return Some((i, g));
            }
        }
        let hit = |r: &Rect| map.to_screen(*r).contains(x, y);
        self.edits.covers.iter().rposition(hit).map(|i| (i, Grip::MOVE))
    }

    fn button(&self, a: Act) -> Option<Rect> {
        self.l.buttons.iter().find(|b| b.0 == a).map(|b| b.1)
    }

    fn part_at(&self, x: i32, y: i32) -> Part {
        if self.export.is_some() && self.l.cancel.contains(x, y) {
            return Part::CancelJob;
        }
        if let Some((a, _)) = self.l.buttons.iter().find(|b| b.1.contains(x, y)) {
            return Part::Button(*a);
        }
        if self.l.panel.contains(x, y) {
            let slop = dp(8.0, self.dpi);
            let s = self.l.strip;
            let near = x >= s.x - slop && x < s.right() + slop;
            return if near && y >= self.l.ruler.y && y < s.bottom() + slop { Part::Strip } else { Part::None };
        }
        let over = match self.mode {
            // Handles on the edge of the frame can be grabbed from outside.
            Mode::Crop(_) | Mode::Hide => self.area.contains(x, y),
            Mode::Normal => self.frame_map().map(|m| m.dst.contains(x, y)).unwrap_or(false),
        };
        if over {
            Part::Frame
        } else {
            Part::None
        }
    }

    // --- Input ---------------------------------------------------------------------------------

    fn hide_tip(&mut self) {
        self.tip = None;
        unsafe {
            KillTimer(self.hwnd, TIMER_TIP);
        }
    }

    /// Returns `true` when the view must be repainted.
    pub fn mouse_down(&mut self, hwnd: HWND, x: i32, y: i32) -> bool {
        self.hide_tip();
        match self.part_at(x, y) {
            Part::Button(a) => {
                self.pressed = self.enabled(a).then_some(a);
            }
            Part::CancelJob => self.cancel_export(hwnd),
            Part::Strip => self.press_strip(x, y),
            Part::Frame => self.press_frame(x, y),
            Part::None => return false,
        }
        true
    }

    fn press_strip(&mut self, x: i32, y: i32) {
        if !self.ready {
            return;
        }
        let resume = self.status.playing;
        self.pause();
        if let Some((part, start)) = self.handle_under(x, y) {
            let (a, b) = self.part_edges()[part];
            let grab = x - if start { a } else { b };
            self.sel = Some(part);
            self.drag = Drag::Edge { part, start, grab, before: self.edits.clone() };
            self.show_edge(part, start);
            return;
        }
        self.drag = Drag::Scrub { resume };
        let t = self.scale().t_of(x);
        self.sel = self.edits.segment_at(t);
        self.seek_to(t);
    }

    fn press_frame(&mut self, x: i32, y: i32) {
        match self.mode {
            Mode::Normal => self.toggle_play(),
            Mode::Crop(rect) => {
                let Some(map) = self.frame_map() else { return };
                if let Some(grip) = grip_at(map.to_screen(rect), x, y, dp(12.0, self.dpi)) {
                    self.drag = Drag::Crop { grip, from: map.to_src(x, y), rect };
                }
            }
            Mode::Hide => {
                let Some(map) = self.frame_map() else { return };
                let from = map.to_src(x, y);
                if let Some((index, grip)) = self.area_under(x, y) {
                    let rect = self.edits.covers[index];
                    self.area_sel = Some(index);
                    self.drag = Drag::Area { index, grip, from, rect, before: self.edits.clone() };
                } else {
                    self.area_sel = None;
                    if self.ready && map.dst.contains(x, y) {
                        self.drag = Drag::NewArea { from };
                    }
                }
            }
        }
    }

    /// Moves the edge of a part to `t`, showing the frame there.
    fn drag_edge(&mut self, part: usize, start: bool, t: i64) {
        if start {
            self.edits.set_start(part, t);
        } else {
            self.edits.set_end(part, t, self.status.duration);
        }
        self.playback.set_edits(self.edits.clone());
        self.show_edge(part, start);
    }

    /// Shows the first or the last frame of a part.
    fn show_edge(&mut self, part: usize, start: bool) {
        let Some(s) = self.edits.segments.get(part).copied() else { return };
        self.seek_to(if start { s.start } else { (s.end - FRAME).max(s.start) });
    }

    pub fn mouse_move(&mut self, x: i32, y: i32) -> bool {
        match &self.drag {
            Drag::None => {}
            Drag::Scrub { .. } => {
                self.hover_x = Some(x);
                let t = self.scale().t_of(x);
                self.seek_to(t);
                return true;
            }
            Drag::Edge { part, start, grab, before } => {
                let (part, start, x) = (*part, *start, x - *grab);
                let home = before.segments.get(part).map(|s| if start { s.start } else { s.end }).unwrap_or(0);
                // A pixel is many frames: a click without moving must not shift the edge.
                let scale = self.scale();
                let t = if x == scale.x_of(home) { home } else { scale.t_of(x) };
                self.drag_edge(part, start, t);
                return true;
            }
            Drag::Crop { grip, from, rect } => {
                let (grip, from, rect) = (*grip, *from, *rect);
                if let Some(map) = self.frame_map() {
                    let p = map.to_src(x, y);
                    let r = drag_box(rect, grip, p.0 - from.0, p.1 - from.1, map.src, MIN_CROP);
                    // Moving keeps the size; both ways the result has even numbers only.
                    let r = if grip.is_move() { Rect::new(r.x & !1, r.y & !1, r.w, r.h) } else { even(r) };
                    self.mode = Mode::Crop(r);
                }
                return true;
            }
            Drag::NewArea { from } => {
                let from = *from;
                if let Some(map) = self.frame_map() {
                    let p = map.to_src(x, y);
                    self.area_draft = Some(Rect::from_points(from.0, from.1, p.0, p.1).intersect(&map.src));
                }
                return true;
            }
            Drag::Area { index, grip, from, rect, .. } => {
                let (index, grip, from, rect) = (*index, *grip, *from, *rect);
                if let Some(map) = self.frame_map() {
                    let p = map.to_src(x, y);
                    let r = drag_box(rect, grip, p.0 - from.0, p.1 - from.1, map.src, MIN_AREA);
                    if let Some(c) = self.edits.covers.get_mut(index) {
                        *c = r;
                    }
                }
                return true;
            }
        }
        let h = self.part_at(x, y);
        let hx = (h == Part::Strip).then_some(x);
        if h == self.hover && hx == self.hover_x {
            return false;
        }
        if h != self.hover {
            self.hide_tip();
            if let Part::Button(_) = h {
                unsafe {
                    SetTimer(self.hwnd, TIMER_TIP, 600, Some(tip_timer));
                }
            }
        }
        self.hover = h;
        self.hover_x = hx;
        true
    }

    pub fn mouse_up(&mut self, hwnd: HWND, x: i32, y: i32) -> bool {
        if let Some(a) = self.pressed.take() {
            if self.part_at(x, y) == Part::Button(a) && self.enabled(a) {
                self.act(hwnd, a);
            }
            return true;
        }
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::None => return false,
            Drag::Scrub { resume } => {
                if resume {
                    self.play();
                }
            }
            Drag::Edge { before, .. } | Drag::Area { before, .. } => self.commit(before),
            Drag::Crop { .. } => {}
            Drag::NewArea { .. } => {
                if let Some(r) = self.area_draft.take().filter(|r| r.w >= MIN_AREA && r.h >= MIN_AREA) {
                    let before = self.edits.clone();
                    self.edits.covers.push(r);
                    self.area_sel = Some(self.edits.covers.len() - 1);
                    self.commit(before);
                }
            }
        }
        true
    }

    /// Esc during a drag: everything goes back to where it was.
    fn cancel_drag(&mut self) {
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Edge { before, .. } | Drag::Area { before, .. } => {
                self.edits = before;
                self.playback.set_edits(self.edits.clone());
            }
            Drag::Crop { rect, .. } => self.mode = Mode::Crop(rect),
            Drag::NewArea { .. } => self.area_draft = None,
            Drag::None | Drag::Scrub { .. } => {}
        }
    }

    pub fn mouse_leave(&mut self) {
        self.hover = Part::None;
        self.hover_x = None;
        self.hide_tip();
    }

    pub fn cursor(&self, x: i32, y: i32) -> VideoCursor {
        let shape = |g: Grip| match (g.is_move(), g.left || g.right, g.top || g.bottom) {
            (true, _, _) => VideoCursor::Move,
            (_, true, true) if g.left == g.top => VideoCursor::SizeNWSE,
            (_, true, true) => VideoCursor::SizeNESW,
            (_, true, false) => VideoCursor::SizeWE,
            _ => VideoCursor::SizeNS,
        };
        match &self.drag {
            Drag::Scrub { .. } => return VideoCursor::Hand,
            Drag::Edge { .. } => return VideoCursor::SizeWE,
            Drag::Crop { grip, .. } | Drag::Area { grip, .. } => return shape(*grip),
            Drag::NewArea { .. } => return VideoCursor::Cross,
            Drag::None => {}
        }
        match (self.part_at(x, y), self.mode) {
            (Part::Strip, _) if self.handle_under(x, y).is_some() => VideoCursor::SizeWE,
            (Part::Strip, _) => VideoCursor::Hand,
            (Part::Frame, Mode::Crop(r)) => self
                .frame_map()
                .and_then(|m| grip_at(m.to_screen(r), x, y, dp(12.0, self.dpi)))
                .map(shape)
                .unwrap_or(VideoCursor::Arrow),
            (Part::Frame, Mode::Hide) => match self.area_under(x, y) {
                Some((_, g)) => shape(g),
                None if self.frame_map().map(|m| m.dst.contains(x, y)).unwrap_or(false) => VideoCursor::Cross,
                None => VideoCursor::Arrow,
            },
            _ => VideoCursor::Arrow,
        }
    }

    /// Player and editor keys. Returns `true` when handled.
    pub fn key(&mut self, hwnd: HWND, vk: u32, ctrl: bool, shift: bool) -> bool {
        const RETURN: u32 = 0x0D;
        const ESCAPE: u32 = 0x1B;
        const SPACE: u32 = 0x20;
        const END: u32 = 0x23;
        const HOME: u32 = 0x24;
        const LEFT: u32 = 0x25;
        const RIGHT: u32 = 0x27;
        const DELETE: u32 = 0x2E;
        const COMMA: u32 = 0xBC;
        const PERIOD: u32 = 0xBE;
        if !matches!(self.drag, Drag::None) {
            if vk == ESCAPE {
                self.cancel_drag();
                return true;
            }
            return false;
        }
        if ctrl {
            let a = match vk {
                0x5A if shift => Act::Redo,
                0x5A => Act::Undo,
                0x59 => Act::Redo,
                _ => return false,
            };
            // Nothing to undo while the crop rectangle is not applied yet.
            if !matches!(self.mode, Mode::Crop(_)) {
                self.act(hwnd, a);
            }
            return true;
        }
        match vk {
            ESCAPE | RETURN if self.mode == Mode::Normal => return false,
            ESCAPE => self.act(hwnd, Act::Cancel),
            RETURN => self.act(hwnd, Act::Apply),
            SPACE => self.toggle_play(),
            LEFT if shift => self.step(-1),
            RIGHT if shift => self.step(1),
            COMMA => self.step(-1),
            PERIOD => self.step(1),
            LEFT => self.seek_by(-JUMP),
            RIGHT => self.seek_by(JUMP),
            HOME => self.seek_to(self.edits.start()),
            END => self.seek_to(self.last_frame()),
            DELETE if self.mode == Mode::Hide => self.act(hwnd, Act::RemoveArea),
            DELETE => self.act(hwnd, Act::Delete),
            0x53 => self.act(hwnd, Act::Split),
            0x49 => self.act(hwnd, Act::SetStart),
            0x4F => self.act(hwnd, Act::SetEnd),
            _ => return false,
        }
        true
    }

    /// The wheel moves the playhead: one second per notch, or one frame with Ctrl.
    pub fn wheel(&mut self, x: i32, y: i32, notches: f32, ctrl: bool) -> bool {
        if !self.ready || !matches!(self.drag, Drag::None) || !self.area.contains(x, y) {
            return false;
        }
        // Precision touchpads send fractions of a notch.
        self.wheel += notches;
        let whole = self.wheel.trunc();
        if whole == 0.0 {
            return false;
        }
        self.wheel -= whole;
        // Rolling down goes forward, as when scrolling a page.
        if ctrl {
            self.step(-(whole as i32));
        } else {
            self.seek_by(-(whole as i64) * 10_000_000);
        }
        true
    }

    pub fn right_click(&mut self, hwnd: HWND, x: i32, y: i32) {
        if self.mode != Mode::Normal || !matches!(self.drag, Drag::None) || self.status.failed {
            return;
        }
        match self.part_at(x, y) {
            Part::Strip if self.ready => {
                self.pause();
                let t = self.scale().t_of(x);
                self.sel = self.edits.segment_at(t);
                self.seek_to(t);
            }
            Part::Frame => {}
            _ => return,
        }
        self.hide_tip();
        let anchor = to_screen(hwnd, Rect::new(x, y, 1, 1));
        defer(move || context_menu(hwnd, anchor));
    }

    fn menu_items(&self) -> Vec<MenuItem> {
        MENU.iter()
            .enumerate()
            .map(|(i, a)| match a {
                None => MenuItem::separator(),
                Some(a) => {
                    let (label, key) = self.label(*a);
                    let item = MenuItem::new(i as u32 + 1, label).shortcut(key).enabled(self.enabled(*a));
                    match a {
                        Act::Split => item.icon(Icon::Scissors),
                        Act::Delete => item.icon(Icon::Trash),
                        Act::Crop => item.icon(Icon::Crop),
                        Act::Undo => item.icon(Icon::Undo),
                        Act::Redo => item.icon(Icon::Redo),
                        _ => item,
                    }
                }
            })
            .collect()
    }

    /// Name and key of a command, for tooltips and menus.
    fn label(&self, a: Act) -> (&'static str, &'static str) {
        let s = vs();
        match a {
            Act::Play if self.status.playing => (s.pause, space_key()),
            Act::Play => (s.play, space_key()),
            Act::Split => (s.split, "S"),
            Act::Delete => (s.delete_part, delete_key()),
            Act::SetStart => (s.set_start, "I"),
            Act::SetEnd => (s.set_end, "O"),
            Act::Crop => (s.crop, ""),
            Act::Hide => (s.hide_area, ""),
            Act::Speed => (s.speed, ""),
            Act::Undo => (s.undo, "Ctrl+Z"),
            Act::Redo => (s.redo, "Ctrl+Y"),
            Act::Reset => (s.reset, ""),
            Act::RemoveArea => (s.remove_area, delete_key()),
            Act::Apply if self.mode == Mode::Hide => (s.done, "Enter"),
            Act::Apply => (s.apply, "Enter"),
            Act::Cancel => (s.cancel, "Esc"),
        }
    }

    // --- Copy / save / export -----------------------------------------------------------------

    /// The frame on screen at full size, as edited (for "copy frame").
    fn current_frame(&self) -> Option<Image> {
        self.playback.current_frame()
    }

    /// Name for the files made from this video, without extension.
    pub fn stem(&self) -> String {
        let stem = self.path.file_stem().and_then(|s| s.to_str()).unwrap_or("Kirie");
        if self.identity() {
            stem.to_string()
        } else {
            format!("{stem} ({})", vs().edited)
        }
    }

    fn cancel_export(&mut self, hwnd: HWND) {
        if let Some(e) = self.export.take() {
            e.job.cancel();
            unsafe {
                KillTimer(hwnd, TIMER_EXPORT);
            }
        }
    }

    /// Starts making `target` into `dest` (cancelling a running export).
    fn start(&mut self, hwnd: HWND, target: Target, dest: PathBuf, after: After) {
        self.cancel_export(hwnd);
        // Before the length is known there are no edits: keep everything.
        let edits = if self.ready { self.edits.clone() } else { EditList::whole(i64::MAX / 4) };
        let job = export::start(self.path.clone(), dest, target, edits.clone(), hwnd, WM_APP_EXPORT);
        self.export = Some(Export { job, after, edits });
        unsafe {
            SetTimer(hwnd, TIMER_EXPORT, 100, None);
        }
    }

    /// The open file already is what `target` would make.
    fn original_is(&self, target: Target) -> bool {
        self.identity()
            && match target {
                Target::Gif(_) => self.is_gif(),
                Target::Mp4 => !self.is_gif(),
                Target::Mp4Small => false,
            }
    }

    fn is_gif(&self) -> bool {
        self.path.extension().map(|e| e.eq_ignore_ascii_case("gif")).unwrap_or(false)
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
        let target = match how {
            CopyAs::Frame => {
                let img = self.current_frame()?;
                return clipboard::copy_image(hwnd, &img).then(|| vs().frame_copied.to_string());
            }
            CopyAs::Mp4 => Target::Mp4,
            CopyAs::Gif => Target::Gif(settings::current().gif_quality),
            CopyAs::Small => Target::Mp4Small,
        };
        if self.original_is(target) {
            return copy_made(hwnd, target, &self.path);
        }
        if let Some((_, p)) = self.made.iter().find(|(t, p)| *t == target && p.exists()) {
            return copy_made(hwnd, target, p);
        }
        let name = match target {
            Target::Mp4Small => format!("{} (720p).mp4", self.stem()),
            _ => format!("{}.{}", self.stem(), target.extension()),
        };
        self.start(hwnd, target, temp_export(&name), After::Copy);
        None
    }

    /// Shares the video, or opens it with another program (`open_with`): the original file when
    /// nothing was edited, else an export. What was cut out or hidden never leaves in the original.
    pub fn hand_over(&mut self, hwnd: HWND, open_with: bool) {
        let after = if open_with { After::OpenWith } else { After::Share };
        if self.identity() {
            hand_over(hwnd, self.path.clone(), after);
            return;
        }
        let target = if self.is_gif() { Target::Gif(settings::current().gif_quality) } else { Target::Mp4 };
        if let Some((_, p)) = self.made.iter().find(|(t, p)| *t == target && p.exists()) {
            hand_over(hwnd, p.clone(), after);
            return;
        }
        let name = format!("{}.{}", self.stem(), target.extension());
        self.start(hwnd, target, temp_export(&name), after);
    }

    /// Saves to `dest` as chosen in [`ask_save`] (`kind`: 1 MP4, 2 GIF, 3 light MP4). Returns the
    /// message to flash when already done.
    pub fn save_to(&mut self, hwnd: HWND, dest: PathBuf, kind: u32) -> Option<String> {
        let target = match kind {
            2 => Target::Gif(settings::current().gif_quality),
            3 => Target::Mp4Small,
            _ => Target::Mp4,
        };
        let same = same_file(&dest, &self.path);
        if self.original_is(target) {
            let ok = same || std::fs::copy(&self.path, &dest).is_ok();
            return Some(if ok { vs().saved.to_string() } else { kirie_core::i18n::t().save_failed.to_string() });
        }
        if same {
            return Some(vs().same_file.to_string());
        }
        self.start(hwnd, target, dest, After::Save);
        None
    }

    /// An export ended: copy or report it. Returns the message to flash.
    pub fn export_done(&mut self, hwnd: HWND) -> Option<String> {
        let result = self.export.as_ref()?.job.take_result()?;
        let Export { job, after, edits } = self.export.take()?;
        unsafe {
            KillTimer(hwnd, TIMER_EXPORT);
        }
        match result {
            Ok(path) => {
                let current = edits == self.edits;
                self.exported = Some(edits);
                match after {
                    After::Copy => {
                        let msg = copy_made(hwnd, job.target, &path);
                        // Edits made meanwhile are not in this file: use it only this once.
                        if current {
                            self.made.retain(|(t, _)| *t != job.target);
                            self.made.push((job.target, path));
                        }
                        msg
                    }
                    After::Save => Some(vs().saved.to_string()),
                    After::Share | After::OpenWith => {
                        hand_over(hwnd, path, after);
                        None
                    }
                }
            }
            Err(ExportError::Cancelled) => None,
            Err(ExportError::Failed(_)) => Some(vs().export_failed.to_string()),
        }
    }
}

impl Drop for VideoView {
    fn drop(&mut self) {
        if let Some(e) = self.export.take() {
            e.job.cancel();
        }
    }
}

fn space_key() -> &'static str {
    match kirie_core::i18n::lang() {
        kirie_core::i18n::Lang::Es => "Espacio",
        kirie_core::i18n::Lang::En => "Space",
    }
}

fn delete_key() -> &'static str {
    match kirie_core::i18n::lang() {
        kirie_core::i18n::Lang::Es => "Supr",
        kirie_core::i18n::Lang::En => "Del",
    }
}

/// Opens the share sheet or the "Open with" dialog. Deferred: both run their own message loop.
fn hand_over(hwnd: HWND, path: PathBuf, after: After) {
    defer(move || {
        if after == After::OpenWith {
            crate::actions::open_with(hwnd, &path);
        } else {
            crate::share::share_file(hwnd, &path);
        }
    });
}

fn copy_made(hwnd: HWND, target: Target, path: &Path) -> Option<String> {
    let s = vs();
    let ok = clipboard::copy_files(hwnd, &[path.to_path_buf()]);
    let msg = match target {
        Target::Gif(_) => s.gif_copied,
        Target::Mp4 | Target::Mp4Small => s.mp4_copied,
    };
    Some(if ok { msg.to_string() } else { s.export_failed.to_string() })
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Path for a temporary export called `name`, in a folder of its own: files copied earlier may
/// still be on the clipboard, so none is overwritten. Old ones are cleaned up here.
fn temp_export(name: &str) -> PathBuf {
    const KEEP: Duration = Duration::from_secs(3 * 24 * 60 * 60);
    let root = std::env::temp_dir().join("Kirie").join("export");
    for e in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|t| t > KEEP);
        if old == Some(true) {
            let p = e.path();
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
    }
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|t| t.as_millis()).unwrap_or(0);
    let dir = root.join(stamp.to_string());
    let _ = std::fs::create_dir_all(&dir);
    dir.join(name)
}

// --- Menus and messages (outside the window procedure) -------------------------------------------

fn invalidate(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}

fn to_screen(hwnd: HWND, r: Rect) -> Rect {
    let mut p = POINT { x: r.x, y: r.y };
    unsafe {
        ClientToScreen(hwnd, &mut p);
    }
    Rect::new(p.x, p.y, r.w, r.h)
}

/// Shows a short message over the video. Deferred: the caller runs inside the window procedure.
fn notice(hwnd: HWND, msg: &'static str) {
    defer(move || flash_message(hwnd, msg.to_string()));
}

/// The pointer rested on a button: show its tooltip.
unsafe extern "system" fn tip_timer(hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    KillTimer(hwnd, id);
    with_video(hwnd, |v| {
        if let (Part::Button(a), None) = (v.hover, v.pressed) {
            v.tip = Some(a);
        }
    });
    invalidate(hwnd);
}

fn context_menu(hwnd: HWND, anchor: Rect) {
    let Some(items) = with_video(hwnd, |v| v.menu_items()) else { return };
    let Some(id) = show_menu(hwnd, anchor, items, current_palette(), dpi_of(hwnd)) else { return };
    match MENU.get((id as usize).wrapping_sub(1)).copied().flatten() {
        Some(Act::Speed) => speed_menu(hwnd, anchor),
        Some(a) => {
            with_video(hwnd, |v| v.act(hwnd, a));
        }
        None => {}
    }
    invalidate(hwnd);
}

fn speed_menu(hwnd: HWND, anchor: Rect) {
    let Some(now) = with_video(hwnd, |v| v.edits.speed) else { return };
    let items = SPEEDS.iter().map(|&p| MenuItem::new(p, &speed_label(p)).checked(p == now)).collect();
    if let Some(p) = show_menu(hwnd, anchor, items, current_palette(), dpi_of(hwnd)) {
        with_video(hwnd, |v| v.set_speed(p));
        invalidate(hwnd);
    }
}

/// "Save as" for videos, with file type `index` preselected. Returns the path and the chosen
/// type (1 MP4, 2 GIF, 3 light MP4). Run it outside the window procedure (it pumps messages).
pub fn ask_save(owner: HWND, stem: &str, index: u32) -> Option<(PathBuf, u32)> {
    let s = vs();
    // Plain "Save as" of a GIF offers a GIF.
    let index = if index == 1 && with_video(owner, |v| v.is_gif()).unwrap_or(false) { 2 } else { index };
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

    const S: i64 = 10_000_000;

    #[test]
    fn clock_format() {
        assert_eq!(clock(0), "0:00.0");
        assert_eq!(clock(-5), "0:00.0");
        assert_eq!(clock(32_900_000), "0:03.2");
        assert_eq!(clock(36_610_000_000), "1:01:01.0");
    }

    #[test]
    fn mp4_is_video() {
        assert!(is_video(Path::new("C:\\clip.MP4")));
        assert!(!is_video(Path::new("C:\\shot.png")));
    }

    #[test]
    fn output_clock_skips_cuts() {
        let mut e = EditList::whole(10 * S);
        e.split(2 * S);
        e.split(5 * S);
        e.remove(1);
        assert_eq!(out_time(&e, S), S);
        assert_eq!(out_time(&e, 3 * S), 2 * S);
        assert_eq!(out_time(&e, 6 * S), 3 * S);
        assert_eq!(out_time(&e, 10 * S), 7 * S);
    }

    #[test]
    fn same_file_compares_missing_paths_literally() {
        assert!(same_file(Path::new("C:\\nope\\a.mp4"), Path::new("C:\\nope\\a.mp4")));
        assert!(!same_file(Path::new("C:\\nope\\a.mp4"), Path::new("C:\\nope\\b.mp4")));
    }
}
