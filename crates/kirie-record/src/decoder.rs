//! Decoding of recordings: MP4 (H.264) through the Media Foundation source reader, and animated
//! GIFs with the `gif` crate. [`Decoder`] hides the difference.
//!
//! Frames come out as opaque top-down [`Image`]s, cropped to the size stored in the container (the
//! decoder may pad sides to a multiple of 16). They are converted from NV12 here, and only when
//! somebody wants them: the ones decoded on the way to another cost much less. A video that
//! cannot be had in NV12 goes through the source reader's own converter to 32-bit RGB.
//!
//! For an MP4, COM (MTA) and Media Foundation must be started on the calling thread: see
//! [`MfThread`]. GIFs need neither.

use std::fs::File;
use std::io::{Cursor, Read};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

use gif::DisposalMethod;
use kirie_core::Image;
use windows::core::{Error, Interface, Result, GUID, PCWSTR};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMF2DBuffer2, IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSourceReader,
    MF2DBuffer_LockFlags_Read, MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Video,
    MFNominalRange_0_255, MFShutdown, MFStartup, MFVideoFormat_NV12, MFVideoFormat_RGB32, MFVideoTransferMatrix_BT601,
    MFVideoTransferMatrix_BT709, MFSTARTUP_LITE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX, MF_PD_DURATION,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE,
    MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VT_I8;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::yuv::{from_nv12, Matrix, Nv12};

/// Starts COM (multithreaded) and Media Foundation for the current thread, and stops both
/// when dropped.
pub struct MfThread {
    com: bool,
    mf: bool,
}

impl MfThread {
    pub fn start() -> MfThread {
        let com = unsafe { CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32) } >= 0;
        let mf = unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.is_ok();
        MfThread { com, mf }
    }
}

impl Drop for MfThread {
    fn drop(&mut self) {
        unsafe {
            if self.mf {
                let _ = MFShutdown();
            }
            if self.com {
                CoUninitialize();
            }
        }
    }
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// One decoded frame.
pub struct Frame {
    /// Presentation time in 100 ns units.
    pub time: i64,
    pub image: Image,
}

/// A frame that may not have been converted yet.
enum Raw {
    Sample(i64, IMFSample),
    Ready(Frame),
}

impl Raw {
    fn time(&self) -> i64 {
        match self {
            Raw::Sample(time, _) => *time,
            Raw::Ready(f) => f.time,
        }
    }
}

pub struct Decoder {
    source: Source,
    /// A frame read too far ahead, to be returned next.
    ahead: Option<Raw>,
    /// Visible size (from the container).
    pub width: u32,
    pub height: u32,
    /// Length in 100 ns units (0 when unknown).
    pub duration: i64,
    /// The file is an animated GIF.
    pub gif: bool,
    /// The file asks to be repeated (GIFs only).
    pub looping: bool,
}

enum Source {
    Mf(MfReader),
    Gif(GifReader),
}

/// How much later than the wanted time a frame may start and still count as "on screen" (1 ms,
/// for times rounded by a container).
const TOLERANCE: i64 = 10_000;

impl Decoder {
    pub fn open(path: &Path) -> Result<Decoder> {
        if is_gif(path) {
            let data = std::fs::read(path).map_err(|e| failed(&e))?;
            return Decoder::from_gif(data);
        }
        let (reader, duration) = MfReader::open(path)?;
        let (width, height) = (reader.width, reader.height);
        Ok(Decoder { source: Source::Mf(reader), ahead: None, width, height, duration, gif: false, looping: false })
    }

    fn from_gif(data: Vec<u8>) -> Result<Decoder> {
        let reader = GifReader::new(Arc::from(data))?;
        let looping = reader.dec.repeat() != gif::Repeat::Finite(0);
        let (width, height, duration) = (reader.width as u32, reader.height as u32, reader.duration);
        Ok(Decoder { source: Source::Gif(reader), ahead: None, width, height, duration, gif: true, looping })
    }

    /// Next frame, or `None` at the end of the video.
    pub fn next_frame(&mut self) -> Result<Option<Frame>> {
        match self.next_raw()? {
            Some(raw) => self.convert(raw).map(Some),
            None => Ok(None),
        }
    }

    fn next_raw(&mut self) -> Result<Option<Raw>> {
        if let Some(raw) = self.ahead.take() {
            return Ok(Some(raw));
        }
        match &mut self.source {
            Source::Mf(r) => r.next_sample(),
            Source::Gif(r) => Ok(r.next_frame()?.map(Raw::Ready)),
        }
    }

    fn convert(&self, raw: Raw) -> Result<Frame> {
        match (raw, &self.source) {
            (Raw::Ready(f), _) => Ok(f),
            (Raw::Sample(time, sample), Source::Mf(r)) => Ok(Frame { time, image: unsafe { r.convert(&sample)? } }),
            (Raw::Sample(..), Source::Gif(_)) => Err(Error::from_hresult(E_FAIL)),
        }
    }

    /// Gives back the frame just read: [`Decoder::next_frame`] returns it again.
    pub fn unread(&mut self, frame: Frame) {
        self.ahead = Some(Raw::Ready(frame));
    }

    /// Moves to a point at or before `time` (100 ns units) from which the frame shown at `time`
    /// can be decoded. Decode forward with [`Decoder::advance_to`], or use
    /// [`Decoder::frame_at`].
    pub fn seek(&mut self, time: i64) -> Result<()> {
        self.ahead = None;
        // Past the last frame there would be nothing to read.
        let latest = if self.duration > 0 { self.duration - 1_000_000 } else { i64::MAX };
        let time = time.min(latest).max(0);
        match &mut self.source {
            Source::Mf(r) => r.seek(time),
            Source::Gif(r) => r.seek(time),
        }
    }

    /// Decodes forward to the last frame that starts at or before `time`. `None` when the next
    /// frame starts later (it stays unread) or there are no more.
    pub fn advance_to(&mut self, time: i64) -> Result<Option<Frame>> {
        let mut last = None;
        while let Some(raw) = self.next_raw()? {
            if raw.time() > time + TOLERANCE {
                self.ahead = Some(raw);
                break;
            }
            last = Some(raw);
        }
        last.map(|raw| self.convert(raw)).transpose()
    }

    /// The frame on screen at `time`: seeks, then decodes forward to it. Falls back to the first
    /// frame before the start and to the last one past the end. [`Decoder::next_frame`] goes on
    /// with the frame after it.
    pub fn frame_at(&mut self, time: i64) -> Result<Option<Frame>> {
        self.seek(time)?;
        match self.advance_to(time)? {
            Some(f) => Ok(Some(f)),
            None => self.next_frame(),
        }
    }
}

fn failed(e: &dyn std::fmt::Display) -> Error {
    Error::new(E_FAIL, e.to_string())
}

// --- MP4 ---------------------------------------------------------------------------------------

/// How the decoded buffers keep their pixels.
#[derive(Clone, Copy)]
enum Pixels {
    Nv12 { matrix: Matrix, full_range: bool },
    Rgb32,
}

/// Layout of the decoded buffers, padding included.
#[derive(Clone, Copy)]
struct Layout {
    pixels: Pixels,
    width: u32,
    height: u32,
    /// Bytes from one row to the next (negative when bottom-up).
    stride: i32,
}

impl Layout {
    /// The layout in use for a video `height` pixels high.
    unsafe fn of(reader: &IMFSourceReader, height: u32) -> Result<Layout> {
        let cur = reader.GetCurrentMediaType(VIDEO)?;
        let (width, buf_h) = unpack(cur.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let is = |key: &GUID, value: i32| cur.GetUINT32(key).is_ok_and(|v| v == value as u32);
        let (pixels, row) = if cur.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
            let matrix = if is(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0) {
                Matrix::Bt709
            } else if is(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0) {
                Matrix::Bt601
            } else {
                Matrix::for_height(height)
            };
            (Pixels::Nv12 { matrix, full_range: is(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_0_255.0) }, width)
        } else {
            (Pixels::Rgb32, width * 4)
        };
        let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or(row as i32);
        Ok(Layout { pixels, width, height: buf_h, stride })
    }
}

struct MfReader {
    reader: IMFSourceReader,
    layout: Layout,
    width: u32,
    height: u32,
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

impl MfReader {
    /// Opens the file; returns the reader and the duration (0 when unknown).
    fn open(path: &Path) -> Result<(MfReader, i64)> {
        unsafe {
            let url: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.ok_or_else(|| Error::from_hresult(E_FAIL))?;
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), &attrs)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO, true)?;

            let native: IMFMediaType = reader.GetNativeMediaType(VIDEO, 0)?;
            let (width, height) = unpack(native.GetUINT64(&MF_MT_FRAME_SIZE)?);

            let set = |subtype: &GUID| -> Result<()> {
                let want = MFCreateMediaType()?;
                want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                want.SetGUID(&MF_MT_SUBTYPE, subtype)?;
                reader.SetCurrentMediaType(VIDEO, None, &want)
            };
            if set(&MFVideoFormat_NV12).is_err() {
                set(&MFVideoFormat_RGB32)?;
            }
            let layout = Layout::of(&reader, height)?;

            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .map(|pv| pv.Anonymous.Anonymous.Anonymous.hVal)
                .unwrap_or(0)
                .max(0);
            let (width, height) = (width.min(layout.width).max(1), height.min(layout.height).max(1));
            Ok((MfReader { reader, layout, width, height }, duration))
        }
    }

    fn next_sample(&mut self) -> Result<Option<Raw>> {
        loop {
            let mut flags = 0u32;
            let mut time = 0i64;
            let mut sample: Option<IMFSample> = None;
            unsafe {
                self.reader.ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
            // The decoder only knows its padding once it has seen the first frame.
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                self.layout = unsafe { Layout::of(&self.reader, self.height)? };
            }
            // Gaps and stream ticks come without a sample: read on.
            let Some(sample) = sample else { continue };
            return Ok(Some(Raw::Sample(time, sample)));
        }
    }

    /// Moves to the last key frame at or before `time`.
    fn seek(&mut self, time: i64) -> Result<()> {
        unsafe {
            let mut pv = PROPVARIANT::default();
            (*pv.Anonymous.Anonymous).vt = VT_I8;
            (*pv.Anonymous.Anonymous).Anonymous.hVal = time;
            let null = GUID::zeroed();
            self.reader.SetCurrentPosition(&null, &pv)
        }
    }

    unsafe fn convert(&self, sample: &IMFSample) -> Result<Image> {
        let buffer = sample.ConvertToContiguousBuffer()?;
        if let Pixels::Nv12 { matrix, full_range } = self.layout.pixels {
            return self.convert_nv12(&buffer, matrix, full_range);
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let mut img = Image::new(self.width, self.height);
        // A 2D buffer knows its real pitch and first row; plain buffers follow the media type.
        if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
            let mut row0: *mut u8 = std::ptr::null_mut();
            let mut pitch = 0i32;
            if b2.Lock2D(&mut row0, &mut pitch).is_ok() {
                if !row0.is_null() {
                    copy_rows(&mut img, row0, pitch as isize, w, h);
                }
                let _ = b2.Unlock2D();
                return Ok(img);
            }
        }
        let mut base: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&mut base, None, Some(&mut len))?;
        let stride = self.layout.stride as isize;
        let needed = stride.unsigned_abs() * self.layout.height as usize;
        if !base.is_null() && len as usize >= needed {
            let row0 = if stride < 0 { base.offset(-stride * (self.layout.height as isize - 1)) } else { base };
            copy_rows(&mut img, row0, stride, w, h);
        }
        buffer.Unlock()?;
        Ok(img)
    }

    unsafe fn convert_nv12(&self, buffer: &IMFMediaBuffer, matrix: Matrix, full_range: bool) -> Result<Image> {
        let mut img = Image::new(self.width, self.height);
        // Both planes, given the first byte and the distance between rows.
        let mut fill = |base: *const u8, pitch: usize, len: usize| {
            let (w, h) = (self.width.div_ceil(2) as usize * 2, self.height as usize);
            let luma = pitch * self.layout.height as usize;
            let needed = luma + pitch * (h.div_ceil(2) - 1) + w;
            if base.is_null() || pitch < w || len < needed {
                return false;
            }
            let all = std::slice::from_raw_parts(base, needed);
            let frame = Nv12 { luma: &all[..luma], chroma: &all[luma..], pitch };
            from_nv12(&frame, self.width, matrix, full_range, &mut img.pixels);
            true
        };
        let mut done = false;
        // A 2D buffer knows its real pitch; plain buffers follow the media type.
        if let Ok(b2) = buffer.cast::<IMF2DBuffer2>() {
            let (mut row0, mut start): (*mut u8, *mut u8) = (std::ptr::null_mut(), std::ptr::null_mut());
            let (mut pitch, mut len) = (0i32, 0u32);
            if b2.Lock2DSize(MF2DBuffer_LockFlags_Read, &mut row0, &mut pitch, &mut start, &mut len).is_ok() {
                if pitch > 0 && !row0.is_null() && row0 >= start {
                    let skipped = row0.offset_from(start) as usize;
                    done = fill(row0, pitch as usize, (len as usize).saturating_sub(skipped));
                }
                let _ = b2.Unlock2D();
            }
        }
        if !done {
            let mut base: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            buffer.Lock(&mut base, None, Some(&mut len))?;
            done = fill(base, self.layout.stride.unsigned_abs() as usize, len as usize);
            buffer.Unlock()?;
        }
        if done {
            Ok(img)
        } else {
            Err(Error::from_hresult(E_FAIL))
        }
    }
}

/// Copies `h` rows of `w` XRGB pixels, forcing them opaque.
unsafe fn copy_rows(img: &mut Image, row0: *const u8, pitch: isize, w: usize, h: usize) {
    for y in 0..h {
        let src = row0.offset(pitch * y as isize) as *const u32;
        let dst = &mut img.pixels[y * w..(y + 1) * w];
        for (x, d) in dst.iter_mut().enumerate() {
            *d = std::ptr::read_unaligned(src.add(x)) | 0xFF00_0000;
        }
    }
}

// --- GIF ---------------------------------------------------------------------------------------

/// Largest canvas accepted, in pixels (keeps a corrupt header from asking for gigabytes).
const MAX_GIF_PIXELS: usize = 50_000_000;

fn is_gif(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && magic == *b"GIF8"
}

/// `true` for a GIF with more than one frame. Reads the file only up to its second frame.
pub fn is_animated_gif(path: &Path) -> bool {
    if !is_gif(path) {
        return false;
    }
    let Ok(file) = File::open(path) else { return false };
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    let Ok(mut dec) = options.read_info(file) else { return false };
    (0..2).all(|_| matches!(dec.next_frame_info(), Ok(Some(_))))
}

/// Time a frame stays, in 100 ns units. Delays under 2 hundredths mean "unset": they last 0.1 s,
/// like in browsers.
fn gif_delay(hundredths: u16) -> i64 {
    (if hundredths < 2 { 10 } else { hundredths as i64 }) * 100_000
}

type GifData = Cursor<Arc<[u8]>>;

/// What to do with the canvas before drawing the next frame.
enum Undo {
    Nothing,
    /// Clear a rectangle: `(x, y, width, height)`.
    Clear(usize, usize, usize, usize),
    Restore(Vec<u32>),
}

/// Composes the frames of a GIF one after the other. The file is kept in memory, so it is not
/// locked and going back is cheap.
struct GifReader {
    data: Arc<[u8]>,
    dec: gif::Decoder<GifData>,
    width: usize,
    height: usize,
    /// Start time of every frame.
    starts: Vec<i64>,
    duration: i64,
    /// Index of the frame to compose next.
    next: usize,
    /// Composed frame; 0 where nothing was drawn yet.
    canvas: Vec<u32>,
    undo: Undo,
    indices: Vec<u8>,
}

impl GifReader {
    fn new(data: Arc<[u8]>) -> Result<GifReader> {
        // First pass: only the timing.
        let mut options = gif::DecodeOptions::new();
        options.skip_frame_decoding(true);
        let mut scan = options.read_info(Cursor::new(data.clone())).map_err(|e| failed(&e))?;
        let (mut starts, mut duration) = (Vec::new(), 0i64);
        while let Ok(Some(f)) = scan.next_frame_info() {
            starts.push(duration);
            duration += gif_delay(f.delay);
        }
        let dec = Self::start(&data)?;
        let (width, height) = (dec.width() as usize, dec.height() as usize);
        if starts.is_empty() || width == 0 || height == 0 || width * height > MAX_GIF_PIXELS {
            return Err(failed(&"unsupported GIF"));
        }
        Ok(GifReader {
            data,
            dec,
            width,
            height,
            starts,
            duration,
            next: 0,
            canvas: vec![0; width * height],
            undo: Undo::Nothing,
            indices: Vec::new(),
        })
    }

    fn start(data: &Arc<[u8]>) -> Result<gif::Decoder<GifData>> {
        gif::DecodeOptions::new().read_info(Cursor::new(data.clone())).map_err(|e| failed(&e))
    }

    fn next_frame(&mut self) -> Result<Option<Frame>> {
        let Some(&time) = self.starts.get(self.next) else { return Ok(None) };
        match self.compose() {
            Ok(true) => {}
            Ok(false) => return Ok(None),
            // A damaged file plays up to the damage.
            Err(_) if self.next > 0 => return Ok(None),
            Err(e) => return Err(e),
        }
        let pixels = self.canvas.iter().map(|&p| if p == 0 { 0xFFFF_FFFF } else { p }).collect();
        Ok(Some(Frame { time, image: Image { width: self.width as u32, height: self.height as u32, pixels } }))
    }

    /// Makes the frame shown at `time` the next one.
    fn seek(&mut self, time: i64) -> Result<()> {
        let index = self.starts.partition_point(|&s| s <= time).saturating_sub(1);
        if index < self.next {
            self.dec = Self::start(&self.data)?;
            self.canvas.fill(0);
            self.undo = Undo::Nothing;
            self.next = 0;
        }
        while self.next < index {
            if !self.compose()? {
                break;
            }
        }
        Ok(())
    }

    /// Draws the next frame on the canvas. `false` at the end.
    fn compose(&mut self) -> Result<bool> {
        let cw = self.width;
        match std::mem::replace(&mut self.undo, Undo::Nothing) {
            Undo::Nothing => {}
            Undo::Clear(x, y, w, h) => {
                for row in y..y + h {
                    self.canvas[row * cw + x..row * cw + x + w].fill(0);
                }
            }
            Undo::Restore(old) => self.canvas = old,
        }
        let Some(f) = self.dec.next_frame_info().map_err(|e| failed(&e))? else { return Ok(false) };
        let (left, top) = (f.left as usize, f.top as usize);
        let (fw, fh) = (f.width as usize, f.height as usize);
        let (dispose, transparent) = (f.dispose, f.transparent);
        // Part of the frame that falls on the canvas.
        let (w, h) = (fw.min(cw.saturating_sub(left)), fh.min(self.height.saturating_sub(top)));
        if fw * fh > MAX_GIF_PIXELS {
            return Err(failed(&"unsupported GIF"));
        }
        if w > 0 && h > 0 {
            self.undo = match dispose {
                DisposalMethod::Background => Undo::Clear(left, top, w, h),
                DisposalMethod::Previous => Undo::Restore(self.canvas.clone()),
                DisposalMethod::Any | DisposalMethod::Keep => Undo::Nothing,
            };
            self.indices.clear();
            self.indices.resize(fw * fh, 0);
            self.dec.read_into_buffer(&mut self.indices).map_err(|e| failed(&e))?;
            let colors: Vec<u32> = self
                .dec
                .palette()
                .map_err(|e| failed(&e))?
                .chunks_exact(3)
                .map(|c| 0xFF00_0000 | ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32)
                .collect();
            for y in 0..h {
                let src = &self.indices[y * fw..y * fw + w];
                let at = (top + y) * cw + left;
                for (d, &i) in self.canvas[at..at + w].iter_mut().zip(src) {
                    if Some(i) == transparent {
                        continue;
                    }
                    if let Some(&c) = colors.get(i as usize) {
                        *d = c;
                    }
                }
            }
        }
        self.next += 1;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    const RED: u32 = 0xFFFF_0000;
    const GREEN: u32 = 0xFF00_FF00;
    const WHITE: u32 = 0xFFFF_FFFF;

    fn gif_frame(x: u16, w: u16, delay: u16, dispose: DisposalMethod, indices: &[u8]) -> gif::Frame<'static> {
        gif::Frame {
            left: x,
            width: w,
            height: 1,
            delay,
            dispose,
            transparent: Some(2),
            palette: Some(vec![255, 0, 0, 0, 255, 0, 9, 9, 9]),
            buffer: Cow::Owned(indices.to_vec()),
            ..gif::Frame::default()
        }
    }

    /// 3×1 pixels, four frames with every kind of disposal.
    fn sample() -> Vec<u8> {
        let mut data = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut data, 3, 1, &[]).unwrap();
            enc.set_repeat(gif::Repeat::Infinite).unwrap();
            enc.write_frame(&gif_frame(0, 3, 0, DisposalMethod::Keep, &[0, 0, 2])).unwrap();
            enc.write_frame(&gif_frame(1, 2, 20, DisposalMethod::Previous, &[1, 1])).unwrap();
            enc.write_frame(&gif_frame(0, 1, 5, DisposalMethod::Background, &[1])).unwrap();
            enc.write_frame(&gif_frame(2, 1, 5, DisposalMethod::Keep, &[1])).unwrap();
        }
        data
    }

    #[test]
    fn gif_frames_are_composed() {
        let mut d = Decoder::from_gif(sample()).unwrap();
        assert_eq!((d.width, d.height), (3, 1));
        assert!(d.gif && d.looping);
        // 10 (unset) + 20 + 5 + 5 hundredths.
        assert_eq!(d.duration, 4_000_000);
        let want: [(i64, [u32; 3]); 4] = [
            (0, [RED, RED, WHITE]),
            (1_000_000, [RED, GREEN, GREEN]),
            (3_000_000, [GREEN, RED, WHITE]),
            (3_500_000, [WHITE, RED, GREEN]),
        ];
        for (time, px) in want {
            let f = d.next_frame().unwrap().unwrap();
            assert_eq!(f.time, time);
            assert_eq!(f.image.pixels, px.to_vec());
        }
        assert!(d.next_frame().unwrap().is_none());
    }

    #[test]
    fn gif_seeks_to_the_frame_on_screen() {
        let mut d = Decoder::from_gif(sample()).unwrap();
        assert_eq!(d.frame_at(3_200_000).unwrap().unwrap().time, 3_000_000);
        assert_eq!(d.next_frame().unwrap().unwrap().time, 3_500_000);
        // Back again: the picture is composed from the start.
        let f = d.frame_at(2_000_000).unwrap().unwrap();
        assert_eq!((f.time, f.image.pixels), (1_000_000, vec![RED, GREEN, GREEN]));
        assert_eq!(d.frame_at(99_000_000).unwrap().unwrap().time, 3_500_000);
    }

    #[test]
    fn frames_can_be_unread() {
        let mut d = Decoder::from_gif(sample()).unwrap();
        assert_eq!(d.advance_to(1_500_000).unwrap().unwrap().time, 1_000_000);
        // The next one starts later than asked: it is still there afterwards.
        assert!(d.advance_to(1_600_000).unwrap().is_none());
        assert_eq!(d.next_frame().unwrap().unwrap().time, 3_000_000);
    }

    #[test]
    fn tells_animated_gifs_apart() {
        let dir = std::env::temp_dir();
        let id = std::process::id();
        let (moving, still) = (dir.join(format!("kirie-moving-{id}.gif")), dir.join(format!("kirie-still-{id}.gif")));
        std::fs::write(&moving, sample()).unwrap();
        let mut one = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut one, 3, 1, &[]).unwrap();
            enc.write_frame(&gif_frame(0, 3, 0, DisposalMethod::Keep, &[0, 1, 0])).unwrap();
        }
        std::fs::write(&still, one).unwrap();
        assert!(is_animated_gif(&moving));
        assert!(!is_animated_gif(&still));
        assert!(!is_animated_gif(&dir.join("kirie-missing.gif")));
        assert_eq!(Decoder::open(&moving).unwrap().duration, 4_000_000);
        let _ = std::fs::remove_file(&moving);
        let _ = std::fs::remove_file(&still);
    }

    #[test]
    fn unpack_splits_size() {
        assert_eq!(unpack((1280u64 << 32) | 720), (1280, 720));
    }
}
