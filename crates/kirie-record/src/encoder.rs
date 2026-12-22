//! H.264 in MP4 through the Media Foundation sink writer.
//!
//! Frames come in as top-down rows of pixels and are converted to NV12 here, straight into the
//! encoder's buffer. With nothing to convert, the sink writer hands the samples to the encoder
//! as they are, with their own times: gaps between frames stay gaps.
//!
//! The graphics card does the encoding when it can (a small part of the processor time); the
//! encoder that comes with Windows is always there otherwise.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{Error, Result, PCWSTR};
use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFByteStream, IMFMediaType, IMFSample, IMFSinkWriter, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Video, MFNominalRange_16_235,
    MFTranscodeContainerType_MPEG4, MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    MFVideoTransferMatrix_BT601, MFVideoTransferMatrix_BT709, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    MF_TRANSCODE_CONTAINERTYPE,
};

use crate::yuv::{nv12_len, to_nv12, Matrix};

/// Nominal frame rate.
pub const FPS: u32 = 30;
/// Nominal frame duration in 100 ns units.
pub const FRAME_100NS: i64 = 10_000_000 / FPS as i64;

/// Largest frame the in-box H.264 encoder accepts (level 5.1).
pub const MAX_W: u32 = 4096;
pub const MAX_H: u32 = 2304;

/// Smallest side the encoder accepts.
pub const MIN_SIDE: u32 = 48;
/// Smaller videos are left to the software encoder: they cost next to nothing, and graphics
/// cards have limits of their own.
const HARDWARE_SIDE: u32 = 128;
/// A graphics card that fails within this many frames is replaced by the software encoder.
const TRIAL: u32 = 30;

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

/// A file being written.
struct Output {
    writer: IMFSinkWriter,
    stream: u32,
}

pub struct Encoder {
    /// `None` only while switching to the software encoder.
    out: Option<Output>,
    path: PathBuf,
    w: u32,
    h: u32,
    bits_per_second: u32,
    matrix: Matrix,
    hardware: bool,
    frames: u32,
}

unsafe fn video_type(subtype: &windows::core::GUID, w: u32, h: u32) -> Result<IMFMediaType> {
    let t = MFCreateMediaType()?;
    t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
    t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
    t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
    t.SetUINT64(&MF_MT_FRAME_RATE, pack(FPS, 1))?;
    t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
    // Written into the video, so players do not have to guess the colours.
    let matrix = match Matrix::for_height(h) {
        Matrix::Bt601 => MFVideoTransferMatrix_BT601,
        Matrix::Bt709 => MFVideoTransferMatrix_BT709,
    };
    t.SetUINT32(&MF_MT_YUV_MATRIX, matrix.0 as u32)?;
    t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
    Ok(t)
}

impl Output {
    fn open(path: &Path, w: u32, h: u32, bits_per_second: u32, hardware: bool) -> Result<Output> {
        unsafe {
            let url: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.ok_or_else(|| Error::from_hresult(E_POINTER))?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware as u32)?;
            let writer = MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None::<&IMFByteStream>, &attrs)?;

            let out = video_type(&MFVideoFormat_H264, w, h)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bits_per_second)?;
            let stream = writer.AddStream(&out)?;

            let input = video_type(&MFVideoFormat_NV12, w, h)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, w)?;
            writer.SetInputMediaType(stream, &input, None::<&IMFAttributes>)?;
            writer.BeginWriting()?;
            Ok(Output { writer, stream })
        }
    }
}

impl Encoder {
    /// Creates `path` (an `.mp4`) for `w`×`h` frames. Both dimensions must be even and at least
    /// [`MIN_SIDE`]. Media Foundation must already be started on this thread.
    pub fn create(path: &Path, w: u32, h: u32) -> Result<Encoder> {
        Self::create_with(path, w, h, bitrate(w, h))
    }

    /// Like [`Encoder::create`] with an explicit average bitrate (bits per second).
    pub fn create_with(path: &Path, w: u32, h: u32, bits_per_second: u32) -> Result<Encoder> {
        let mut hardware = w.min(h) >= HARDWARE_SIDE;
        let mut out = Output::open(path, w, h, bits_per_second, hardware);
        if hardware && out.is_err() {
            hardware = false;
            out = Output::open(path, w, h, bits_per_second, false);
        }
        Ok(Encoder {
            out: Some(out?),
            path: path.to_path_buf(),
            w,
            h,
            bits_per_second,
            matrix: Matrix::for_height(h),
            hardware,
            frames: 0,
        })
    }

    /// Encodes one frame (top-down rows) shown at `time` (100 ns units) for `duration`.
    pub fn write(&mut self, pixels: &[u32], time: i64, duration: i64) -> Result<()> {
        if pixels.len() < self.w as usize * self.h as usize {
            return Err(Error::from_hresult(E_POINTER));
        }
        let mut done = self.send(pixels, time, duration);
        if done.is_err() && self.hardware && self.frames < TRIAL {
            // Start over without the graphics card. This frame fills the time already recorded.
            self.hardware = false;
            self.out = None;
            self.out = Some(Output::open(&self.path, self.w, self.h, self.bits_per_second, false)?);
            if time > 0 {
                self.send(pixels, 0, time)?;
            }
            done = self.send(pixels, time, duration);
        }
        self.frames += 1;
        done
    }

    fn send(&self, pixels: &[u32], time: i64, duration: i64) -> Result<()> {
        let out = self.out.as_ref().ok_or_else(|| Error::from_hresult(E_POINTER))?;
        unsafe {
            let sample = self.sample(pixels)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            out.writer.WriteSample(out.stream, &sample)
        }
    }

    unsafe fn sample(&self, pixels: &[u32]) -> Result<IMFSample> {
        let n = nv12_len(self.w, self.h);
        // A fresh buffer per sample: the encoder may still hold earlier ones asynchronously.
        let buffer = MFCreateMemoryBuffer(n as u32)?;
        let mut dst: *mut u8 = std::ptr::null_mut();
        buffer.Lock(&mut dst, None, None)?;
        if dst.is_null() {
            let _ = buffer.Unlock();
            return Err(Error::from_hresult(E_POINTER));
        }
        to_nv12(pixels, self.w, self.h, self.matrix, std::slice::from_raw_parts_mut(dst, n));
        buffer.Unlock()?;
        buffer.SetCurrentLength(n as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        Ok(sample)
    }

    /// Flushes the encoder and writes the MP4 index. Without this the file is unplayable.
    pub fn finish(mut self) -> Result<()> {
        match self.out.take() {
            Some(out) => unsafe { out.writer.Finalize() },
            None => Err(Error::from_hresult(E_POINTER)),
        }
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
