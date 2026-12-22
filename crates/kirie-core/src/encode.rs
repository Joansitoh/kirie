//! Image file encoding/decoding (PNG, JPEG, GIF) with pure-Rust codecs.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::Path;

use crate::image::Image;
use crate::raster::Color;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Gif,
}

impl Format {
    pub fn from_path(path: &Path) -> Format {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "jpg" | "jpeg" | "jpe" | "jfif" => Format::Jpeg,
            "gif" => Format::Gif,
            _ => Format::Png,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpg",
            Format::Gif => "gif",
        }
    }
}

fn other<E: std::fmt::Display>(e: E) -> io::Error {
    io::Error::other(e.to_string())
}

/// Encodes PNG into any writer (RGB when the image is opaque, RGBA otherwise).
pub fn write_png<W: Write>(img: &Image, w: W) -> io::Result<()> {
    let mut enc = png::Encoder::new(w, img.width, img.height);
    let alpha = img.has_transparency();
    enc.set_color(if alpha { png::ColorType::Rgba } else { png::ColorType::Rgb });
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut writer = enc.write_header().map_err(other)?;
    let data = if alpha { img.to_rgba8() } else { img.to_rgb8(Color::WHITE) };
    writer.write_image_data(&data).map_err(other)?;
    writer.finish().map_err(other)
}

pub fn encode_png(img: &Image) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    write_png(img, &mut out)?;
    Ok(out)
}

/// Saves using the format implied by the file extension. Waits for the same file to be written
/// first when a background save of it is still running.
pub fn save(img: &Image, path: &Path) -> io::Result<()> {
    crate::output::wait_for(path);
    save_as(img, path, Format::from_path(path))
}

/// Saves in `format`, whatever the extension of `path` says.
pub fn save_as(img: &Image, path: &Path, format: Format) -> io::Result<()> {
    if img.is_empty() {
        return Err(other("empty image"));
    }
    match format {
        Format::Png => {
            let mut f = BufWriter::new(File::create(path)?);
            write_png(img, &mut f)?;
            f.flush()
        }
        Format::Jpeg => {
            if img.width > 65535 || img.height > 65535 {
                return Err(other("image too large for JPEG"));
            }
            let rgb = img.to_rgb8(Color::WHITE);
            let enc = jpeg_encoder::Encoder::new_file(path, 92).map_err(other)?;
            enc.encode(&rgb, img.width as u16, img.height as u16, jpeg_encoder::ColorType::Rgb).map_err(other)
        }
        Format::Gif => {
            if img.width > 65535 || img.height > 65535 {
                return Err(other("image too large for GIF"));
            }
            let mut rgba = img.to_rgba8();
            let mut f = BufWriter::new(File::create(path)?);
            {
                let mut enc = gif::Encoder::new(&mut f, img.width as u16, img.height as u16, &[]).map_err(other)?;
                let frame = gif::Frame::from_rgba_speed(img.width as u16, img.height as u16, &mut rgba, 10);
                enc.write_frame(&frame).map_err(other)?;
            }
            f.flush()
        }
    }
}

/// Loads a PNG, JPEG or GIF file (sniffing the header, not the extension).
pub fn load(path: &Path) -> io::Result<Image> {
    let bytes = std::fs::read(path)?;
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        load_png(&bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        load_jpeg(&bytes)
    } else if bytes.starts_with(b"GIF8") {
        load_gif(&bytes)
    } else {
        Err(other("unsupported image format"))
    }
}

fn load_png(bytes: &[u8]) -> io::Result<Image> {
    let mut dec = png::Decoder::new(bytes);
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().map_err(other)?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).map_err(other)?;
    let data = &buf[..info.buffer_size()];
    let (w, h) = (info.width, info.height);
    let img = match info.color_type {
        png::ColorType::Rgba => Image::from_rgba8(w, h, data),
        png::ColorType::Rgb => Image::from_rgb8(w, h, data),
        png::ColorType::GrayscaleAlpha => {
            let rgba: Vec<u8> = data.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect();
            Image::from_rgba8(w, h, &rgba)
        }
        png::ColorType::Grayscale => {
            let rgb: Vec<u8> = data.iter().flat_map(|&g| [g, g, g]).collect();
            Image::from_rgb8(w, h, &rgb)
        }
        png::ColorType::Indexed => return Err(other("unexpanded palette")),
    };
    Ok(img)
}

fn load_jpeg(bytes: &[u8]) -> io::Result<Image> {
    let mut d = jpeg_decoder::Decoder::new(BufReader::new(bytes));
    let px = d.decode().map_err(other)?;
    let info = d.info().ok_or_else(|| other("missing JPEG info"))?;
    let (w, h) = (info.width as u32, info.height as u32);
    let img = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => Image::from_rgb8(w, h, &px),
        jpeg_decoder::PixelFormat::L8 => {
            let rgb: Vec<u8> = px.iter().flat_map(|&g| [g, g, g]).collect();
            Image::from_rgb8(w, h, &rgb)
        }
        jpeg_decoder::PixelFormat::L16 => {
            let rgb: Vec<u8> = px.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0]]).collect();
            Image::from_rgb8(w, h, &rgb)
        }
        jpeg_decoder::PixelFormat::CMYK32 => {
            let rgb: Vec<u8> = px
                .chunks_exact(4)
                .flat_map(|p| {
                    let k = 255 - p[3] as u32;
                    let f = |c: u8| ((255 - c as u32) * k / 255) as u8;
                    [f(p[0]), f(p[1]), f(p[2])]
                })
                .collect();
            Image::from_rgb8(w, h, &rgb)
        }
    };
    Ok(img)
}

fn load_gif(bytes: &[u8]) -> io::Result<Image> {
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    let mut d = opts.read_info(bytes).map_err(other)?;
    let (sw, sh) = (d.width() as u32, d.height() as u32);
    let frame = d.read_next_frame().map_err(other)?.ok_or_else(|| other("empty GIF"))?;
    let (fw, fh) = (frame.width as u32, frame.height as u32);
    let (fl, ft) = (frame.left as u32, frame.top as u32);
    let sub = Image::from_rgba8(fw, fh, &frame.buffer);
    let mut img = Image::new(sw, sh);
    for y in 0..fh.min(sh.saturating_sub(ft)) {
        for x in 0..fw.min(sw.saturating_sub(fl)) {
            img.pixels[((y + ft) * sw + x + fl) as usize] = sub.pixels[(y * fw + x) as usize];
        }
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_roundtrip() {
        let img = Image::filled(5, 3, Color::hex(0x204080));
        let bytes = encode_png(&img).unwrap();
        assert_eq!(load_png(&bytes).unwrap(), img);
    }

    #[test]
    fn png_roundtrip_alpha() {
        let mut img = Image::filled(2, 2, Color::hex(0xFFFFFF));
        img.pixels[0] = 0;
        let bytes = encode_png(&img).unwrap();
        assert_eq!(load_png(&bytes).unwrap(), img);
    }
}
