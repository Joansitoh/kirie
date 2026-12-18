//! MP4 (H.264) decoding through the Media Foundation source reader.
//!
//! The reader's built-in video processor converts the decoder output to 32-bit RGB. Frames come
//! out as opaque top-down [`Image`]s, cropped to the size stored in the container (the decoder
//! may pad heights to a multiple of 16).
//!
//! COM (MTA) and Media Foundation must be started on the calling thread: see [`MfThread`].

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use kirie_core::Image;
use windows::core::{Error, Interface, Result, GUID, PCWSTR};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFAttributes, IMFMediaType, IMFSample, IMFSourceReader, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_RGB32, MFSTARTUP_LITE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READER_MEDIASOURCE, MF_VERSION,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Variant::VT_I8;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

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

pub struct Decoder {
    reader: IMFSourceReader,
    /// Size of the decoded buffers.
    buf_w: u32,
    buf_h: u32,
    /// Default stride of the output type (bytes; negative when bottom-up).
    stride: i32,
    /// Visible size (from the container).
    pub width: u32,
    pub height: u32,
    /// Length in 100 ns units (0 when unknown).
    pub duration: i64,
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

impl Decoder {
    pub fn open(path: &Path) -> Result<Decoder> {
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

            let want = MFCreateMediaType()?;
            want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(VIDEO, None, &want)?;
            let cur = reader.GetCurrentMediaType(VIDEO)?;
            let (buf_w, buf_h) = unpack(cur.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or((buf_w * 4) as i32);

            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .map(|pv| pv.Anonymous.Anonymous.Anonymous.hVal)
                .unwrap_or(0)
                .max(0);
            Ok(Decoder {
                reader,
                buf_w,
                buf_h,
                stride,
                width: width.min(buf_w).max(1),
                height: height.min(buf_h).max(1),
                duration,
            })
        }
    }

    /// Next frame, or `None` at the end of the video.
    pub fn next_frame(&mut self) -> Result<Option<Frame>> {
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
            // Gaps and stream ticks come without a sample: read on.
            let Some(sample) = sample else { continue };
            let image = unsafe { self.convert(&sample)? };
            return Ok(Some(Frame { time, image }));
        }
    }

    /// Moves to the last key frame at or before `time` (100 ns units). Decode forward with
    /// [`Decoder::next_frame`] to reach an exact frame, or use [`Decoder::frame_at`].
    pub fn seek(&mut self, time: i64) -> Result<()> {
        unsafe {
            let mut pv = PROPVARIANT::default();
            (*pv.Anonymous.Anonymous).vt = VT_I8;
            (*pv.Anonymous.Anonymous).Anonymous.hVal = time.max(0);
            let null = GUID::zeroed();
            self.reader.SetCurrentPosition(&null, &pv)
        }
    }

    /// The frame shown at `time`: seeks, then decodes forward to it. Falls back to the last
    /// frame when `time` is past the end.
    pub fn frame_at(&mut self, time: i64) -> Result<Option<Frame>> {
        self.seek(time)?;
        // Half a frame (at 30 fps) of tolerance.
        let target = time - 166_666;
        let mut last = None;
        while let Some(f) = self.next_frame()? {
            if f.time >= target {
                return Ok(Some(f));
            }
            last = Some(f);
        }
        Ok(last)
    }

    unsafe fn convert(&self, sample: &IMFSample) -> Result<Image> {
        let buffer = sample.ConvertToContiguousBuffer()?;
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
        let stride = self.stride as isize;
        let needed = stride.unsigned_abs() * self.buf_h as usize;
        if !base.is_null() && len as usize >= needed {
            let row0 = if stride < 0 { base.offset(-stride * (self.buf_h as isize - 1)) } else { base };
            copy_rows(&mut img, row0, stride, w, h);
        }
        buffer.Unlock()?;
        Ok(img)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpack_splits_size() {
        assert_eq!(unpack((1280u64 << 32) | 720), (1280, 720));
    }
}
