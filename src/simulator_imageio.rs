//! Image decoding, encoding, and metadata for ImageIO and UIKit images.
//!
//! The app's `UIImage`, `CGImage`, `CGImageSource`, and `CGImageDestination`
//! objects and `UIImageJPEGRepresentation` and `UIImagePNGRepresentation` (see
//! [`crate::simulator_photos`]) work on the pixels this module decodes with the
//! image crate. PNG and JPEG decode and encode; HEIC, GIF animation, and other
//! formats aren't supported. As on iOS, a decoded image keeps its stored pixels
//! and its EXIF orientation separately: `UIImage` reports the oriented size,
//! and a JPEG written from it carries the orientation in its EXIF data instead
//! of rotated pixels. Metadata is reduced to what apps commonly read: the pixel
//! size, the orientation, the color model, and alpha.

use image::{ImageEncoder, RgbaImage, codecs::jpeg::JpegEncoder, codecs::png::PngEncoder};
use std::sync::Arc;

pub const UTI_JPEG: &str = "public.jpeg";
pub const UTI_PNG: &str = "public.png";
pub const UTI_HEIC: &str = "public.heic";
pub const UTI_GIF: &str = "com.compuserve.gif";
pub const UTI_TIFF: &str = "public.tiff";

/// Decoded stored pixels with their EXIF orientation (1 to 8).
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    pub pixels: Arc<RgbaImage>,
    pub orientation: u8,
    pub uti: &'static str,
    pub has_alpha: bool,
}

/// The image type of encoded image data, from its signature.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(UTI_JPEG)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(UTI_PNG)
    } else if bytes.starts_with(b"GIF8") {
        Some(UTI_GIF)
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        Some(UTI_TIFF)
    } else if bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && matches!(&bytes[8..12], b"heic" | b"heix" | b"mif1" | b"msf1" | b"heim" | b"heis")
    {
        Some(UTI_HEIC)
    } else {
        None
    }
}

/// The type identifier for a file name extension.
pub fn uti_for_extension(extension: &str) -> Option<&'static str> {
    Some(match extension.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "jpe" => UTI_JPEG,
        "png" => UTI_PNG,
        "heic" | "heif" => UTI_HEIC,
        "gif" => UTI_GIF,
        "tif" | "tiff" => UTI_TIFF,
        _ => return None,
    })
}

/// The preferred file name extension and MIME type of an image type.
pub fn extension_and_mime(uti: &str) -> Option<(&'static str, &'static str)> {
    Some(match uti {
        UTI_JPEG => ("jpeg", "image/jpeg"),
        UTI_PNG => ("png", "image/png"),
        UTI_HEIC => ("heic", "image/heic"),
        UTI_GIF => ("gif", "image/gif"),
        UTI_TIFF => ("tiff", "image/tiff"),
        _ => return None,
    })
}

/// Whether type `uti` conforms to `parent`, for the image types and their
/// ancestors in the type hierarchy.
pub fn conforms(uti: &str, parent: &str) -> bool {
    if uti == parent {
        return true;
    }
    let image = matches!(uti, UTI_JPEG | UTI_PNG | UTI_HEIC | UTI_GIF | UTI_TIFF | "public.heif");
    match parent {
        "public.image" => image,
        "public.data" | "public.item" | "public.content" => image || uti == "public.image",
        "public.heif" => uti == UTI_HEIC,
        _ => false,
    }
}

/// The displayed size of `width` × `height` stored pixels with an EXIF
/// orientation: 5 to 8 swap the sides.
pub fn oriented_size(width: u32, height: u32, orientation: u8) -> (u32, u32) {
    if (5..=8).contains(&orientation) {
        (height, width)
    } else {
        (width, height)
    }
}

/// `UIImageOrientation` for an EXIF orientation.
pub fn ui_orientation(exif: u8) -> u64 {
    match exif {
        3 => 1,
        8 => 2,
        6 => 3,
        2 => 4,
        4 => 5,
        5 => 6,
        7 => 7,
        _ => 0,
    }
}

/// The EXIF orientation for a `UIImageOrientation`.
pub fn exif_orientation(ui: u64) -> u8 {
    match ui {
        1 => 3,
        2 => 8,
        3 => 6,
        4 => 2,
        5 => 4,
        6 => 5,
        7 => 7,
        _ => 1,
    }
}

/// Decodes PNG or JPEG data.
pub fn decode(bytes: &[u8]) -> Result<Decoded, String> {
    let uti = sniff(bytes).ok_or("unrecognized image data")?;
    let format = match uti {
        UTI_JPEG => image::ImageFormat::Jpeg,
        UTI_PNG => image::ImageFormat::Png,
        other => return Err(format!("{other} images aren't supported")),
    };
    let image = image::load_from_memory_with_format(bytes, format).map_err(|error| error.to_string())?;
    let has_alpha = image.color().has_alpha();
    let orientation = if uti == UTI_JPEG {
        jpeg_orientation(bytes).unwrap_or(1)
    } else {
        1
    };
    Ok(Decoded {
        pixels: Arc::new(image.to_rgba8()),
        orientation,
        uti,
        has_alpha,
    })
}

/// The pixel size, orientation, and alpha of encoded image data, read from
/// its headers where possible.
pub fn probe(bytes: &[u8]) -> Option<(u32, u32, u8, bool)> {
    let uti = sniff(bytes)?;
    match uti {
        UTI_PNG if bytes.len() >= 26 => {
            let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
            let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
            let color = bytes[25];
            Some((width, height, 1, color == 4 || color == 6))
        }
        UTI_JPEG => {
            let decoded = image::ImageReader::with_format(
                std::io::Cursor::new(bytes),
                image::ImageFormat::Jpeg,
            )
            .into_dimensions()
            .ok()?;
            Some((decoded.0, decoded.1, jpeg_orientation(bytes).unwrap_or(1), false))
        }
        _ => None,
    }
}

/// A JPEG's segments, as markers and payloads, and where its scan starts.
type Segments<'a> = (Vec<(u8, &'a [u8])>, usize);

/// JPEG segments: marker and payload, up to the start of scan.
fn jpeg_segments(bytes: &[u8]) -> Option<Segments<'_>> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut segments = Vec::new();
    let mut at = 2;
    loop {
        while bytes.get(at) == Some(&0xff) && bytes.get(at + 1) == Some(&0xff) {
            at += 1;
        }
        if bytes.get(at) != Some(&0xff) {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        if marker == 0xda || marker == 0xd9 {
            return Some((segments, at));
        }
        let length = usize::from(u16::from_be_bytes([*bytes.get(at + 2)?, *bytes.get(at + 3)?]));
        let payload = bytes.get(at + 4..at + 2 + length)?;
        segments.push((marker, payload));
        at += 2 + length;
    }
}

/// The EXIF orientation in a JPEG's APP1 segment.
pub fn jpeg_orientation(bytes: &[u8]) -> Option<u8> {
    let (segments, _) = jpeg_segments(bytes)?;
    segments
        .iter()
        .filter(|(marker, payload)| *marker == 0xe1 && payload.starts_with(b"Exif\0\0"))
        .find_map(|(_, payload)| tiff_orientation(&payload[6..]))
}

fn tiff_orientation(tiff: &[u8]) -> Option<u8> {
    let little = match tiff.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let pair = [*tiff.get(at)?, *tiff.get(at + 1)?];
        Some(if little { u16::from_le_bytes(pair) } else { u16::from_be_bytes(pair) })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let quad: [u8; 4] = tiff.get(at..at + 4)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(quad) } else { u32::from_be_bytes(quad) })
    };
    let ifd = u32_at(4)? as usize;
    let count = usize::from(u16_at(ifd)?);
    for index in 0..count.min(512) {
        let entry = ifd + 2 + index * 12;
        if u16_at(entry)? == 0x0112 {
            let value = u16_at(entry + 8)?;
            return u8::try_from(value).ok().filter(|value| (1..=8).contains(value));
        }
    }
    None
}

/// An APP1 EXIF segment payload with just an orientation tag.
fn exif_payload(orientation: u8) -> Vec<u8> {
    let mut payload = b"Exif\0\0".to_vec();
    // Big-endian TIFF header, one IFD with one entry, no next IFD.
    payload.extend_from_slice(b"MM\0*");
    payload.extend_from_slice(&8_u32.to_be_bytes());
    payload.extend_from_slice(&1_u16.to_be_bytes());
    payload.extend_from_slice(&0x0112_u16.to_be_bytes());
    payload.extend_from_slice(&3_u16.to_be_bytes());
    payload.extend_from_slice(&1_u32.to_be_bytes());
    payload.extend_from_slice(&u16::from(orientation).to_be_bytes());
    payload.extend_from_slice(&[0, 0]);
    payload.extend_from_slice(&0_u32.to_be_bytes());
    payload
}

/// A copy of JPEG data whose EXIF data holds `orientation` (or no EXIF data
/// for `None`), with the compressed image unchanged.
pub fn with_jpeg_orientation(bytes: &[u8], orientation: Option<u8>) -> Option<Vec<u8>> {
    let (segments, scan) = jpeg_segments(bytes)?;
    let mut out = vec![0xff, 0xd8];
    let mut wrote = false;
    let exif = |out: &mut Vec<u8>| {
        if let Some(orientation) = orientation {
            let payload = exif_payload(orientation);
            out.extend_from_slice(&[0xff, 0xe1]);
            out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
            out.extend_from_slice(&payload);
        }
    };
    for (marker, payload) in segments {
        let is_exif = marker == 0xe1 && payload.starts_with(b"Exif\0\0");
        if is_exif {
            continue;
        }
        // EXIF goes after JFIF (APP0), before everything else.
        if !wrote && marker != 0xe0 {
            exif(&mut out);
            wrote = true;
        }
        out.extend_from_slice(&[0xff, marker]);
        out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(payload);
    }
    if !wrote {
        exif(&mut out);
    }
    out.extend_from_slice(&bytes[scan..]);
    Some(out)
}

/// Encodes stored pixels as JPEG at `quality` (0 to 1), with the orientation
/// in its EXIF data unless it is 1.
pub fn encode_jpeg(pixels: &RgbaImage, quality: f64, orientation: u8) -> Result<Vec<u8>, String> {
    let quality = (quality.clamp(0.0, 1.0) * 100.0).round().max(1.0) as u8;
    let rgb = image::DynamicImage::ImageRgba8(pixels.clone()).to_rgb8();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .map_err(|error| error.to_string())?;
    if orientation == 1 {
        return Ok(out);
    }
    with_jpeg_orientation(&out, Some(orientation)).ok_or_else(|| "JPEG encoder output is malformed".into())
}

/// Encodes stored pixels as PNG.
pub fn encode_png(pixels: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(pixels.as_raw(), pixels.width(), pixels.height(), image::ExtendedColorType::Rgba8)
        .map_err(|error| error.to_string())?;
    Ok(out)
}

/// Applies an EXIF orientation to stored pixels, giving upright pixels.
pub fn apply_orientation(pixels: &RgbaImage, orientation: u8) -> RgbaImage {
    use image::imageops;
    match orientation {
        2 => imageops::flip_horizontal(pixels),
        3 => imageops::rotate180(pixels),
        4 => imageops::flip_vertical(pixels),
        5 => imageops::flip_horizontal(&imageops::rotate90(pixels)),
        6 => imageops::rotate90(pixels),
        7 => imageops::flip_horizontal(&imageops::rotate270(pixels)),
        8 => imageops::rotate270(pixels),
        _ => pixels.clone(),
    }
}

/// A bitmap drawing context, such as the one `UIGraphicsImageRenderer` passes
/// to its actions. Coordinates follow Core Graphics: the current
/// transformation matrix `[a, b, c, d, tx, ty]` maps user space to device
/// pixels, whose origin is the top left corner.
#[derive(Clone, Debug, PartialEq)]
pub struct Canvas {
    pub pixels: RgbaImage,
    pub ctm: [f64; 6],
}

impl Canvas {
    /// A transparent canvas in UIKit's orientation: user space is in points
    /// with the origin at the top left, `scale` pixels per point.
    pub fn new(width: u32, height: u32, scale: f64) -> Self {
        Self {
            pixels: RgbaImage::new(width.max(1), height.max(1)),
            ctm: [scale, 0.0, 0.0, scale, 0.0, 0.0],
        }
    }

    pub fn translate(&mut self, tx: f64, ty: f64) {
        let [a, b, c, d, x, y] = self.ctm;
        self.ctm = [a, b, c, d, x + a * tx + c * ty, y + b * tx + d * ty];
    }

    pub fn scale(&mut self, sx: f64, sy: f64) {
        let [a, b, c, d, x, y] = self.ctm;
        self.ctm = [a * sx, b * sx, c * sy, d * sy, x, y];
    }

    fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, tx, ty] = self.ctm;
        (a * x + c * y + tx, b * x + d * y + ty)
    }

    /// `CGContextDrawImage`: draws stored pixels upright in `rect` of a y-up
    /// user space, so the image's first row lands at the rect's maximum y.
    /// Only axis-aligned transformations are supported.
    pub fn draw_image(&mut self, rect: [f64; 4], image: &RgbaImage) -> Result<(), String> {
        let [a, b, c, d, _, _] = self.ctm;
        if b.abs() > 1e-9 || c.abs() > 1e-9 {
            return Err("CGContextDrawImage with a rotated transformation is unsupported.".into());
        }
        let [x, y, w, h] = rect;
        // Where the image's top left and bottom right corners land.
        let top_left = self.apply(x, y + h);
        let bottom_right = self.apply(x + w, y);
        let (left, right) = (top_left.0.min(bottom_right.0), top_left.0.max(bottom_right.0));
        let (top, bottom) = (top_left.1.min(bottom_right.1), top_left.1.max(bottom_right.1));
        let width = (right - left).round();
        let height = (bottom - top).round();
        if width < 1.0 || height < 1.0 || width > 32768.0 || height > 32768.0 {
            return Ok(());
        }
        let mut scaled = image::imageops::resize(
            image,
            width as u32,
            height as u32,
            image::imageops::FilterType::Triangle,
        );
        // A negative scale mirrors the image along that axis.
        if (a < 0.0) != (w < 0.0) {
            image::imageops::flip_horizontal_in_place(&mut scaled);
        }
        if (d > 0.0) != (h < 0.0) {
            image::imageops::flip_vertical_in_place(&mut scaled);
        }
        image::imageops::overlay(
            &mut self.pixels,
            &scaled,
            left.round() as i64,
            top.round() as i64,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quadrants(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let right = x >= width / 2;
            let bottom = y >= height / 2;
            match (right, bottom) {
                (false, false) => image::Rgba([255, 0, 0, 255]),
                (true, false) => image::Rgba([0, 255, 0, 255]),
                (false, true) => image::Rgba([0, 0, 255, 255]),
                (true, true) => image::Rgba([255, 255, 0, 255]),
            }
        })
    }

    fn near(pixel: &image::Rgba<u8>, rgb: [u8; 3]) -> bool {
        pixel.0[..3]
            .iter()
            .zip(rgb)
            .all(|(&a, b)| a.abs_diff(b) <= 24)
    }

    #[test]
    fn round_trips_png_and_jpeg_with_orientation() {
        let pixels = quadrants(64, 32);
        let png = encode_png(&pixels).unwrap();
        assert_eq!(sniff(&png), Some(UTI_PNG));
        let decoded = decode(&png).unwrap();
        assert_eq!(*decoded.pixels, pixels);
        assert_eq!(decoded.orientation, 1);
        assert_eq!(probe(&png), Some((64, 32, 1, true)));

        let jpeg = encode_jpeg(&pixels, 0.9, 6).unwrap();
        assert_eq!(sniff(&jpeg), Some(UTI_JPEG));
        let decoded = decode(&jpeg).unwrap();
        assert_eq!(decoded.orientation, 6);
        assert_eq!(oriented_size(64, 32, decoded.orientation), (32, 64));
        assert!(near(decoded.pixels.get_pixel(8, 8), [255, 0, 0]));
        assert_eq!(probe(&jpeg), Some((64, 32, 6, false)));
        // Replacing the orientation keeps the compressed data.
        let upright = with_jpeg_orientation(&jpeg, Some(1)).unwrap();
        assert_eq!(jpeg_orientation(&upright), Some(1));
        let plain = with_jpeg_orientation(&jpeg, None).unwrap();
        assert_eq!(jpeg_orientation(&plain), None);
        assert_eq!(decode(&plain).unwrap().pixels, decoded.pixels);
    }

    #[test]
    fn maps_orientations_between_exif_and_uikit() {
        for exif in 1..=8 {
            assert_eq!(exif_orientation(ui_orientation(exif)), exif);
        }
        assert_eq!(ui_orientation(6), 3);
        let pixels = quadrants(4, 2);
        // Orientation 6 turns the image a quarter clockwise to display it.
        let upright = apply_orientation(&pixels, 6);
        assert_eq!(upright.dimensions(), (2, 4));
        assert!(near(upright.get_pixel(1, 0), [255, 0, 0]));
        assert!(near(upright.get_pixel(0, 0), [0, 0, 255]));
    }

    #[test]
    fn draws_images_upright_after_the_quartz_flip() {
        let image = quadrants(40, 20);
        // UIKit coordinates at scale 2, flipped to Quartz as image_picker does.
        let mut canvas = Canvas::new(20, 10, 2.0);
        canvas.translate(0.0, 5.0);
        canvas.scale(1.0, -1.0);
        canvas.draw_image([0.0, 0.0, 10.0, 5.0], &image).unwrap();
        assert!(near(canvas.pixels.get_pixel(2, 2), [255, 0, 0]));
        assert!(near(canvas.pixels.get_pixel(17, 2), [0, 255, 0]));
        assert!(near(canvas.pixels.get_pixel(2, 8), [0, 0, 255]));
        assert!(near(canvas.pixels.get_pixel(17, 8), [255, 255, 0]));
        // Without the flip, Quartz draws the image upside down.
        let mut canvas = Canvas::new(20, 10, 2.0);
        canvas.draw_image([0.0, 0.0, 10.0, 5.0], &image).unwrap();
        assert!(near(canvas.pixels.get_pixel(2, 2), [0, 0, 255]));
    }

    #[test]
    fn knows_image_types() {
        assert!(conforms(UTI_JPEG, "public.image"));
        assert!(conforms(UTI_HEIC, "public.data"));
        assert!(!conforms("public.movie", "public.image"));
        assert_eq!(uti_for_extension("JPG"), Some(UTI_JPEG));
        assert_eq!(extension_and_mime(UTI_PNG), Some(("png", "image/png")));
    }
}
