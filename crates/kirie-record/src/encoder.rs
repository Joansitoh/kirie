//! H.264 in MP4 through the Media Foundation sink writer.
//!
//! Frames are handed over as 32-bit RGB (`MFVideoFormat_RGB32`) in **bottom-up** order, the
//! native layout of a bottom-up GDI DIB section and the default orientation Media Foundation
//! assumes for uncompressed RGB. The negative default stride is also set explicitly on the
//! input type, so both interpretations agree. The sink writer inserts the colour converter in
//! front of the encoder by itself.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{Error, Result, PCWSTR};
use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFByteStream, IMFMediaType, IMFSinkWriter, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Video, MFTranscodeContainerType_MPEG4,
    MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SUBTYPE, MF_TRANSCODE_CONTAINERTYPE,
};

/// Nominal frame rate.
pub const FPS: u32 = 30;
/// Nominal frame duration in 100 ns units.
pub const FRAME_100NS: i64 = 10_000_000 / FPS as i64;

/// Largest frame the in-box H.264 encoder accepts (level 5.1).
pub const MAX_W: u32 = 4096;
pub const MAX_H: u32 = 2304;

/// Packs two 32-bit values the way `MFSetAttributeSize` / `MFSetAttributeRatio` do.
pub fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

/// Target bitrate: about 0.125 bits per pixel per frame, which keeps screen content (text,
/// sharp edges) clean, clamped to a sensible range.
pub fn bitrate(w: u32, h: u32) -> u32 {
    let bits = w as u64 * h as u64 * FPS as u64 / 8;
    bits.clamp(1_000_000, 40_000_000) as u32
}

pub struct Encoder {
    writer: IMFSinkWriter,
    stream: u32,
    frame_bytes: u32,
}

unsafe fn video_type(subtype: &windows::core::GUID, w: u32, h: u32) -> Result<IMFMediaType> {
    let t = MFCreateMediaType()?;
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
    t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
    t.SetUINT64(&MF_MT_FRAME_RATE, pack(FPS, 1))?;
    t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
    Ok(t)
}

impl Encoder {
    /// Creates `path` (an `.mp4`) for `w`×`h` frames. Both dimensions must be even.
    /// Media Foundation must already be started on this thread.
    pub fn create(path: &Path, w: u32, h: u32) -> Result<Encoder> {
        Self::create_with(path, w, h, bitrate(w, h))
    }

    /// Like [`Encoder::create`] with an explicit average bitrate (bits per second).
    pub fn create_with(path: &Path, w: u32, h: u32, bits_per_second: u32) -> Result<Encoder> {
        unsafe {
            let url: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.ok_or_else(|| Error::from_hresult(E_POINTER))?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            let writer = MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None::<&IMFByteStream>, &attrs)?;

            let out = video_type(&MFVideoFormat_H264, w, h)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bits_per_second)?;
            let stream = writer.AddStream(&out)?;

            let input = video_type(&MFVideoFormat_RGB32, w, h)?;
            // Negative stride: bottom-up rows, as produced by the capture DIB.
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, (-((w * 4) as i32)) as u32)?;
            writer.SetInputMediaType(stream, &input, None::<&IMFAttributes>)?;
            writer.BeginWriting()?;
            Ok(Encoder { writer, stream, frame_bytes: w * h * 4 })
        }
    }

    /// Size in bytes of one frame.
    pub fn frame_bytes(&self) -> usize {
        self.frame_bytes as usize
    }

    /// Encodes one bottom-up RGB32 frame shown at `time` (100 ns units) for `duration`.
    pub fn write(&self, pixels: &[u8], time: i64, duration: i64) -> Result<()> {
        let n = self.frame_bytes;
        if pixels.len() < n as usize {
            return Err(Error::from_hresult(E_POINTER));
        }
        unsafe {
            // A fresh buffer per sample: the encoder may still hold earlier ones asynchronously.
            let buffer = MFCreateMemoryBuffer(n)?;
            let mut dst: *mut u8 = std::ptr::null_mut();
            buffer.Lock(&mut dst, None, None)?;
            if dst.is_null() {
                let _ = buffer.Unlock();
                return Err(Error::from_hresult(E_POINTER));
            }
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), dst, n as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(n)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            self.writer.WriteSample(self.stream, &sample)
        }
    }

    /// Flushes the encoder and writes the MP4 index. Without this the file is unplayable.
    pub fn finish(self) -> Result<()> {
        unsafe { self.writer.Finalize() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_puts_first_value_high() {
        assert_eq!(pack(1920, 1080), (1920u64 << 32) | 1080);
        assert_eq!(pack(30, 1) >> 32, 30);
    }

    #[test]
    fn bitrate_is_clamped() {
        assert_eq!(bitrate(2, 2), 1_000_000);
        assert_eq!(bitrate(1920, 1080), 7_776_000);
        assert_eq!(bitrate(4096, 2304), 35_389_440);
    }
}
