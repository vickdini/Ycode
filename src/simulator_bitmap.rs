use std::io::Cursor;

use crate::simulator_canvas::{Rect, RgbaColor};

pub const MAX_BITMAP_EDGE: u32 = 4096;
pub const MAX_BITMAP_BYTES: usize = 64 * 1024 * 1024;

pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    /// Premultiplied RGBA, with no padding between rows.
    rgba: Vec<u8>,
    pub opaque: bool,
}

impl Bitmap {
    pub fn decode(encoded: &[u8]) -> Option<Self> {
        let mut reader = image::ImageReader::new(Cursor::new(encoded))
            .with_guessed_format()
            .ok()?;
        if !matches!(
            reader.format(),
            Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
        ) {
            return None;
        }
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_BITMAP_EDGE);
        limits.max_image_height = Some(MAX_BITMAP_EDGE);
        limits.max_alloc = Some(MAX_BITMAP_BYTES as u64);
        reader.limits(limits);
        let decoded = reader.decode().ok()?.into_rgba8();
        // Skia's codec draws a JPEG upright, as its EXIF orientation says.
        let decoded = match crate::simulator_imageio::jpeg_orientation(encoded) {
            Some(orientation) if orientation != 1 => {
                crate::simulator_imageio::apply_orientation(&decoded, orientation)
            }
            _ => decoded,
        };
        let (width, height) = decoded.dimensions();
        let mut rgba = decoded.into_raw();
        for [r, g, b, a] in rgba.as_chunks_mut::<4>().0 {
            for channel in [r, g, b] {
                *channel = ((u16::from(*channel) * u16::from(*a) + 127) / 255) as u8;
            }
        }
        Some(Self::new(width, height, rgba))
    }

    pub fn from_raw(
        width: u32,
        height: u32,
        row_bytes: usize,
        input: &[u8],
        bgra: bool,
    ) -> Option<Self> {
        let len = Self::byte_len(width, height)?;
        let row = width as usize * 4;
        let last = row_bytes
            .checked_mul(height as usize - 1)?
            .checked_add(row)?;
        if row_bytes < row || last > input.len() {
            return None;
        }
        let mut rgba = Vec::with_capacity(len);
        for y in 0..height as usize {
            rgba.extend_from_slice(&input[y * row_bytes..y * row_bytes + row]);
        }
        if bgra {
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        Some(Self::new(width, height, rgba))
    }

    fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        let opaque = rgba.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255);
        Self {
            width,
            height,
            rgba,
            opaque,
        }
    }

    pub fn byte_len(width: u32, height: u32) -> Option<usize> {
        if width == 0 || height == 0 || width > MAX_BITMAP_EDGE || height > MAX_BITMAP_EDGE {
            return None;
        }
        Some(width as usize * height as usize * 4)
    }

    pub fn bounds(&self) -> Rect {
        Rect {
            left: 0.0,
            top: 0.0,
            right: self.width as f32,
            bottom: self.height as f32,
        }
    }

    pub fn resize(self, width: u32, height: u32) -> Option<Self> {
        Self::byte_len(width, height)?;
        if (self.width, self.height) == (width, height) {
            return Some(self);
        }
        let image = image::RgbaImage::from_raw(self.width, self.height, self.rgba)?;
        let resized =
            image::imageops::resize(&image, width, height, image::imageops::FilterType::Triangle);
        Some(Self::new(width, height, resized.into_raw()))
    }

    pub fn sample(&self, x: f32, y: f32, linear: bool, bounds: Rect) -> RgbaColor {
        let read = |x: f32, y: f32| {
            let x = x.clamp(bounds.left.floor(), bounds.right.ceil() - 1.0) as usize;
            let y = y.clamp(bounds.top.floor(), bounds.bottom.ceil() - 1.0) as usize;
            let offset = (y * self.width as usize + x) * 4;
            let pixel = &self.rgba[offset..offset + 4];
            [pixel[0], pixel[1], pixel[2], pixel[3]].map(f32::from)
        };
        let [r, g, b, a] = if linear {
            let x = x - 0.5;
            let y = y - 0.5;
            let (left, top) = (x.floor(), y.floor());
            let [p00, p10, p01, p11] = [
                read(left, top),
                read(left + 1.0, top),
                read(left, top + 1.0),
                read(left + 1.0, top + 1.0),
            ];
            let (u, v) = (x - left, y - top);
            std::array::from_fn(|i| {
                (p00[i] * (1.0 - u) + p10[i] * u) * (1.0 - v)
                    + (p01[i] * (1.0 - u) + p11[i] * u) * v
            })
        } else {
            read(x.floor(), y.floor())
        };
        let divisor = a.max(1.0);
        RgbaColor::from_dl_argb_f32(a / 255.0, r / divisor, g / divisor, b / divisor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_premultiplied_pixels_and_ignores_bgra_row_padding() {
        let bitmap = Bitmap::from_raw(
            2,
            1,
            12,
            &[0, 0, 255, 255, 0, 0, 0, 0, 10, 20, 30, 40],
            true,
        )
        .unwrap();
        let sample = bitmap.sample(1.0, 0.5, true, bitmap.bounds());
        assert_eq!(
            (sample.r, sample.g, sample.b, sample.a),
            (1.0, 0.0, 0.0, 0.5)
        );
        assert!(!bitmap.opaque);
        assert!(Bitmap::from_raw(2, 2, 12, &[0; 19], false).is_none());
    }

    #[test]
    fn decodes_jpeg_pixels_on_the_cpu() {
        let mut jpeg = Vec::new();
        let rgb = [30, 90, 150].repeat(4);
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode(&rgb, 2, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        let bitmap = Bitmap::decode(&jpeg).unwrap();
        assert_eq!((bitmap.width, bitmap.height, bitmap.opaque), (2, 2, true));
        let color = bitmap.sample(0.5, 0.5, false, bitmap.bounds());
        for (actual, expected) in [color.r, color.g, color.b]
            .into_iter()
            .zip([30.0, 90.0, 150.0])
        {
            assert!((actual * 255.0 - expected).abs() < 4.0);
        }
    }

    #[test]
    fn turns_jpegs_upright_by_their_exif_orientation() {
        // Stored 32 × 16, left half red; orientation 6 turns it a quarter
        // clockwise, so the red half ends up on top.
        let stored = image::RgbaImage::from_fn(32, 16, |x, _| {
            if x < 16 { image::Rgba([220, 20, 20, 255]) } else { image::Rgba([20, 20, 220, 255]) }
        });
        let jpeg = crate::simulator_imageio::encode_jpeg(&stored, 0.95, 6).unwrap();
        let bitmap = Bitmap::decode(&jpeg).unwrap();
        assert_eq!((bitmap.width, bitmap.height), (16, 32));
        let top = bitmap.sample(8.0, 4.0, false, bitmap.bounds());
        let bottom = bitmap.sample(8.0, 28.0, false, bitmap.bounds());
        assert!(top.r > 0.7 && top.b < 0.3, "{top:?}");
        assert!(bottom.b > 0.7 && bottom.r < 0.3, "{bottom:?}");
    }
}
