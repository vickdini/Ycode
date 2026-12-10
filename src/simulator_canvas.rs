//! Portable 2D software rasterizer for Flutter DisplayList frames.
//!
//! Renders real Flutter `DlOpReceiver` commands (fills, strokes, rounded rects,
//! circles, paths, shadows, clips, transforms, nested display lists, and
//! `ttf-parser` vector glyph outlines) into a cross-platform RGBA framebuffer
//! with zero OS graphics dependencies.

use crate::simulator_bitmap::Bitmap;
use image::ImageEncoder;
use std::{collections::BTreeMap, path::Path, sync::Arc};

use crate::simulator_fonts::FontDescriptor;

/// A completed RGBA8888 frame captured from a guest application.
#[derive(Clone, Debug)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub frame_number: u64,
    pub draw_ops: u64,
    pub text_glyphs: u64,
}

impl RenderedFrame {
    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let save = || -> Result<(), Box<dyn std::error::Error>> {
            let file = tempfile::NamedTempFile::new_in(directory)?;
            image::codecs::png::PngEncoder::new(file.as_file()).write_image(
                &self.pixels,
                self.width,
                self.height,
                image::ExtendedColorType::Rgba8,
            )?;
            file.persist(path)?;
            Ok(())
        };
        save().map_err(|error| format!("Could not save {}: {error}", path.display()))
    }

    /// Returns the `[r, g, b, a]` pixel at `(x, y)` if inside bounds.
    #[cfg(test)]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        Some([
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ])
    }

    /// Counts distinct RGB colors present in the framebuffer (capped for speed).
    pub fn distinct_rgb_count(&self, sample_step: usize) -> usize {
        let step = sample_step.max(1);
        let mut seen = std::collections::BTreeSet::new();
        for chunk in self.pixels.as_chunks::<4>().0.iter().step_by(step) {
            seen.insert((chunk[0], chunk[1], chunk[2]));
            if seen.len() >= 1024 {
                break;
            }
        }
        seen.len()
    }

    /// Writes the frame as a binary PPM (`P6`) image for portable inspection.
    pub fn to_ppm(&self) -> Vec<u8> {
        let header = format!("P6\n{} {}\n255\n", self.width, self.height);
        let mut out = Vec::with_capacity(header.len() + (self.width * self.height * 3) as usize);
        out.extend_from_slice(header.as_bytes());
        for px in self.pixels.as_chunks::<4>().0 {
            out.push(px[0]);
            out.push(px[1]);
            out.push(px[2]);
        }
        out
    }
}

/// 2D affine matrix:
/// `x' = a * x + c * y + tx`
/// `y' = b * x + d * y + ty`
#[derive(Clone, Copy, Debug)]
pub struct Affine2D {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Default for Affine2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2D {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    /// Post-multiplies `self * other`.
    pub fn concat(self, other: Self) -> Self {
        Self {
            a: self.a * other.a + self.c * other.b,
            b: self.b * other.a + self.d * other.b,
            c: self.a * other.c + self.c * other.d,
            d: self.b * other.c + self.d * other.d,
            tx: self.a * other.tx + self.c * other.ty + self.tx,
            ty: self.b * other.tx + self.d * other.ty + self.ty,
        }
    }

    pub fn map_point(self, x: f32, y: f32) -> (f32, f32) {
        (self.a * x + self.c * y + self.tx, self.b * x + self.d * y + self.ty)
    }

    fn inverse(self) -> Option<Self> {
        let determinant = self.a * self.d - self.b * self.c;
        if determinant == 0.0 || !determinant.is_finite() {
            return None;
        }
        let a = self.d / determinant;
        let b = -self.b / determinant;
        let c = -self.c / determinant;
        let d = self.a / determinant;
        Some(Self {
            a,
            b,
            c,
            d,
            tx: -(a * self.tx + c * self.ty),
            ty: -(b * self.tx + d * self.ty),
        })
    }

    pub fn avg_scale(self) -> f32 {
        let sx = (self.a * self.a + self.b * self.b).sqrt();
        let sy = (self.c * self.c + self.d * self.d).sqrt();
        0.5 * (sx + sy)
    }

    pub fn is_axis_aligned(self) -> bool {
        self.b.abs() < 1e-4 && self.c.abs() < 1e-4 && self.a >= 0.0 && self.d >= 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawStyle {
    Fill,
    Stroke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Clone, Copy, Debug)]
pub struct RgbaColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl RgbaColor {
    const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    pub fn from_dl_argb_f32(a: f32, r: f32, g: f32, b: f32) -> Self {
        Self {
            r: r.clamp(0.0, 1.0),
            g: g.clamp(0.0, 1.0),
            b: b.clamp(0.0, 1.0),
            a: a.clamp(0.0, 1.0),
        }
    }

    fn interpolate(self, next: Self, t: f32) -> Self {
        let mix = |a, b| a + (b - a) * t;
        Self {
            r: mix(self.r, next.r),
            g: mix(self.g, next.g),
            b: mix(self.b, next.b),
            a: mix(self.a, next.a),
        }
    }
}

pub enum GradientGeometry {
    Linear {
        start: (f32, f32),
        end: (f32, f32),
    },
    Radial {
        center: (f32, f32),
        radius: f32,
    },
    Sweep {
        center: (f32, f32),
        start: f32,
        end: f32,
    },
}

pub enum TileMode {
    Clamp,
    Repeat,
    Mirror,
    Decal,
}

pub struct Gradient {
    pub geometry: GradientGeometry,
    pub transform: Affine2D,
    pub tile_mode: TileMode,
    pub stops: Vec<(f32, RgbaColor)>,
}

impl Gradient {
    fn sample(&self, x: f32, y: f32) -> RgbaColor {
        let t = match self.geometry {
            GradientGeometry::Linear {
                start: (sx, sy),
                end: (ex, ey),
            } => {
                let dx = ex - sx;
                let dy = ey - sy;
                ((x - sx) * dx + (y - sy) * dy) / (dx * dx + dy * dy)
            }
            GradientGeometry::Radial {
                center: (cx, cy),
                radius,
            } => (x - cx).hypot(y - cy) / radius,
            GradientGeometry::Sweep {
                center: (cx, cy),
                start,
                end,
            } => {
                let degrees = (y - cy).atan2(x - cx).to_degrees().rem_euclid(360.0);
                (degrees - start) / (end - start)
            }
        };
        let t = match self.tile_mode {
            TileMode::Decal if !(0.0..=1.0).contains(&t) => return RgbaColor::TRANSPARENT,
            _ if !t.is_finite() => 1.0,
            TileMode::Repeat => t.rem_euclid(1.0),
            TileMode::Mirror => 1.0 - (t.rem_euclid(2.0) - 1.0).abs(),
            _ => t.clamp(0.0, 1.0),
        };
        let index = self.stops.partition_point(|(stop, _)| *stop <= t);
        match (
            index.checked_sub(1).and_then(|i| self.stops.get(i)),
            self.stops.get(index),
        ) {
            (Some(&(low, from)), Some(&(high, to))) => {
                from.interpolate(to, (t - low) / (high - low))
            }
            (Some(&(_, color)), None) | (None, Some(&(_, color))) => color,
            (None, None) => RgbaColor::TRANSPARENT,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[derive(Clone, Copy)]
pub struct BitmapOptions {
    pub linear: bool,
    pub strict: bool,
    pub with_attributes: bool,
    pub tint: Option<(RgbaColor, u8)>,
}

fn nine_patch_axis(size: f32, start: f32, end: f32, lo: f32, hi: f32) -> ([f32; 4], [f32; 4]) {
    let extent = hi - lo;
    if extent == size {
        return ([0.0, size, size, size], [lo, hi, hi, hi]);
    }
    let far_edge = size - end;
    let edges = start + far_edge;
    let (inside_lo, inside_hi) = if extent < edges {
        let split = lo + extent * start / edges;
        (split, split)
    } else {
        (lo + start, hi - far_edge)
    };
    ([0.0, start, end, size], [lo, inside_lo, inside_hi, hi])
}

fn blend_atlas_tint(src: RgbaColor, dst: RgbaColor, mode: u8) -> RgbaColor {
    let (sa, da) = (src.a, dst.a);
    if mode == 13 {
        return RgbaColor {
            r: src.r * dst.r,
            g: src.g * dst.g,
            b: src.b * dst.b,
            a: sa * da,
        };
    }
    let (sf, df) = match mode {
        0 => return RgbaColor::TRANSPARENT,
        1 => return src,
        2 => return dst,
        3 => (1.0, 1.0 - sa),
        4 => (1.0 - da, 1.0),
        5 => (da, 0.0),
        6 => (0.0, sa),
        7 => (1.0 - da, 0.0),
        8 => (0.0, 1.0 - sa),
        9 => (da, 1.0 - sa),
        10 => (1.0 - da, sa),
        11 => (1.0 - da, 1.0 - sa),
        12 => (1.0, 1.0),
        _ => return src,
    };
    let (sw, dw) = (sa * sf, da * df);
    let a = (sw + dw).min(1.0);
    if a <= 0.0 {
        return RgbaColor::TRANSPARENT;
    }
    let mix = |s: f32, d: f32| ((s * sw + d * dw) / a).min(1.0);
    RgbaColor {
        r: mix(src.r, dst.r),
        g: mix(src.g, dst.g),
        b: mix(src.b, dst.b),
        a,
    }
}

impl Rect {
    pub fn normalized(self) -> Self {
        Self {
            left: self.left.min(self.right),
            top: self.top.min(self.bottom),
            right: self.left.max(self.right),
            bottom: self.top.max(self.bottom),
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn intersect(self, other: Self) -> Self {
        let left = self.left.max(other.left);
        let top = self.top.max(other.top);
        let right = self.right.min(other.right);
        let bottom = self.bottom.min(other.bottom);
        if left >= right || top >= bottom {
            Self {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
            }
        } else {
            Self {
                left,
                top,
                right,
                bottom,
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RoundRect {
    pub rect: Rect,
    pub tl: (f32, f32),
    pub tr: (f32, f32),
    pub bl: (f32, f32),
    pub br: (f32, f32),
}

#[derive(Clone, Debug)]
pub enum PathSegment {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Clone, Debug, Default)]
pub struct Path2D {
    pub fill_rule: Option<FillRule>,
    pub segments: Vec<PathSegment>,
}

impl Path2D {
    pub fn clear(&mut self) {
        self.fill_rule = None;
        self.segments.clear();
    }

    pub fn move_to(&mut self, x: f32, y: f32) {
        self.segments.push(PathSegment::MoveTo(x, y));
    }

    pub fn line_to(&mut self, x: f32, y: f32) {
        self.segments.push(PathSegment::LineTo(x, y));
    }

    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.segments.push(PathSegment::QuadTo(cx, cy, x, y));
    }

    pub fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        self.segments
            .push(PathSegment::CubicTo(c1x, c1y, c2x, c2y, x, y));
    }

    pub fn close(&mut self) {
        self.segments.push(PathSegment::Close);
    }

    /// Flattens the path into screen-space polylines after applying `transform`.
    fn flatten(&self, transform: Affine2D) -> Vec<Vec<(f32, f32)>> {
        let mut contours: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut current: Vec<(f32, f32)> = Vec::new();
        let mut cur = (0.0_f32, 0.0_f32);
        let mut start = (0.0_f32, 0.0_f32);

        let push_pt = |contour: &mut Vec<(f32, f32)>, pt: (f32, f32)| {
            if let Some(&last) = contour.last()
                && (last.0 - pt.0).abs() < 1e-3
                && (last.1 - pt.1).abs() < 1e-3
            {
                return;
            }
            contour.push(pt);
        };

        for seg in &self.segments {
            match *seg {
                PathSegment::MoveTo(x, y) => {
                    if current.len() >= 2 {
                        contours.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                    let p = transform.map_point(x, y);
                    cur = p;
                    start = p;
                    current.push(p);
                }
                PathSegment::LineTo(x, y) => {
                    let p = transform.map_point(x, y);
                    if current.is_empty() {
                        current.push(cur);
                    }
                    push_pt(&mut current, p);
                    cur = p;
                }
                PathSegment::QuadTo(cx, cy, x, y) => {
                    let c = transform.map_point(cx, cy);
                    let p = transform.map_point(x, y);
                    if current.is_empty() {
                        current.push(cur);
                    }
                    flatten_quad(cur, c, p, &mut current);
                    cur = p;
                }
                PathSegment::CubicTo(c1x, c1y, c2x, c2y, x, y) => {
                    let c1 = transform.map_point(c1x, c1y);
                    let c2 = transform.map_point(c2x, c2y);
                    let p = transform.map_point(x, y);
                    if current.is_empty() {
                        current.push(cur);
                    }
                    flatten_cubic(cur, c1, c2, p, &mut current);
                    cur = p;
                }
                PathSegment::Close => {
                    if !current.is_empty() {
                        push_pt(&mut current, start);
                        if current.len() >= 2 {
                            contours.push(std::mem::take(&mut current));
                        } else {
                            current.clear();
                        }
                    }
                    cur = start;
                }
            }
        }
        if current.len() >= 2 {
            contours.push(current);
        }
        contours
    }
}

fn flatten_quad(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), out: &mut Vec<(f32, f32)>) {
    let dist = (p1.0 - 0.5 * (p0.0 + p2.0)).hypot(p1.1 - 0.5 * (p0.1 + p2.1));
    let steps = (dist.sqrt() * 2.0).ceil().clamp(2.0, 24.0) as usize;
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let inv = 1.0 - t;
        let x = inv * inv * p0.0 + 2.0 * inv * t * p1.0 + t * t * p2.0;
        let y = inv * inv * p0.1 + 2.0 * inv * t * p1.1 + t * t * p2.1;
        out.push((x, y));
    }
}

fn flatten_cubic(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    out: &mut Vec<(f32, f32)>,
) {
    let d1 = (p1.0 - p0.0).hypot(p1.1 - p0.1);
    let d2 = (p2.0 - p1.0).hypot(p2.1 - p1.1);
    let d3 = (p3.0 - p2.0).hypot(p3.1 - p2.1);
    let steps = ((d1 + d2 + d3).sqrt() * 1.5).ceil().clamp(3.0, 32.0) as usize;
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let inv = 1.0 - t;
        let inv2 = inv * inv;
        let t2 = t * t;
        let x = inv2 * inv * p0.0
            + 3.0 * inv2 * t * p1.0
            + 3.0 * inv * t2 * p2.0
            + t2 * t * p3.0;
        let y = inv2 * inv * p0.1
            + 3.0 * inv2 * t * p1.1
            + 3.0 * inv * t2 * p2.1
            + t2 * t * p3.1;
        out.push((x, y));
    }
}

struct PaintState {
    color: RgbaColor,
    style: DrawStyle,
    stroke_width: f32,
    blend_mode: u8,
    gradient: Option<Gradient>,
    /// A normal-style blur mask filter: (sigma, whether it scales with the
    /// transform), as `BoxShadow` and `MaskFilter.blur` set.
    mask_blur: Option<(f32, bool)>,
}

impl Default for PaintState {
    fn default() -> Self {
        Self {
            color: RgbaColor::BLACK,
            style: DrawStyle::Fill,
            stroke_width: 1.0,
            blend_mode: 3, // SrcOver
            gradient: None,
            mask_blur: None,
        }
    }
}

struct SavedState {
    transform: Affine2D,
    clip: Rect,
    mask: Option<Arc<ClipMask>>,
    layer: Option<OffscreenLayer>,
}

/// The anti-aliased coverage of the clips that aren't device-space
/// rectangles (rounded rectangles, ovals, paths, rotated rectangles, and
/// difference clips), over a block of pixels. Nothing draws outside it.
struct ClipMask {
    x0: u32,
    y0: u32,
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

impl ClipMask {
    #[inline]
    fn coverage(&self, x: u32, y: u32) -> f32 {
        let (dx, dy) = (x.wrapping_sub(self.x0), y.wrapping_sub(self.y0));
        if dx < self.width && dy < self.height {
            f32::from(self.alpha[(dy * self.width + dx) as usize]) * (1.0 / 255.0)
        } else {
            0.0
        }
    }
}

struct OffscreenLayer {
    parent_pixels: Vec<u8>,
    bounds: (u32, u32, u32, u32),
    opacity: f32,
    blend_mode: u8,
}

const MAX_OFFSCREEN_BYTES: usize = 128 * 1024 * 1024;

/// Pure-Rust software 2D canvas that receives Flutter `DlOpReceiver` ops.
pub struct SoftwareCanvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    paint: PaintState,
    gradient_mapping: Option<Affine2D>,
    transform: Affine2D,
    base_transform: Affine2D,
    clip: Rect,
    /// Coverage of the non-rectangular clips, within `clip`.
    mask: Option<Arc<ClipMask>>,
    offscreen_bytes: usize,
    stack: Vec<SavedState>,
    nested_stack: Vec<(PaintState, Affine2D, usize)>,
    draw_ops: u64,
    text_glyphs: u64,
}

impl SoftwareCanvas {
    pub fn bounded_size(width: u32, height: u32) -> (u32, u32) {
        let (max_width, max_height) = if width > height {
            (4096, 2048)
        } else {
            (2048, 4096)
        };
        (width.clamp(1, max_width), height.clamp(1, max_height))
    }

    pub fn new(width: u32, height: u32) -> Self {
        let (w, h) = Self::bounded_size(width, height);
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        // Initialize opaque white canvas (matches iOS window background if transparent).
        for px in pixels.as_chunks_mut::<4>().0 {
            px[0] = 255;
            px[1] = 255;
            px[2] = 255;
            px[3] = 255;
        }
        Self {
            width: w,
            height: h,
            pixels,
            paint: PaintState::default(),
            gradient_mapping: None,
            transform: Affine2D::IDENTITY,
            base_transform: Affine2D::IDENTITY,
            clip: Rect {
                left: 0.0,
                top: 0.0,
                right: w as f32,
                bottom: h as f32,
            },
            mask: None,
            offscreen_bytes: 0,
            stack: Vec::new(),
            nested_stack: Vec::new(),
            draw_ops: 0,
            text_glyphs: 0,
        }
    }

    /// A canvas that starts transparent, for a surface composed over
    /// others (a Flutter overlay above a platform view).
    pub fn new_transparent(width: u32, height: u32) -> Self {
        let mut canvas = Self::new(width, height);
        canvas.pixels.fill(0);
        canvas
    }

    pub fn into_frame(mut self, frame_number: u64) -> RenderedFrame {
        while !self.stack.is_empty() {
            self.restore();
        }
        RenderedFrame {
            width: self.width,
            height: self.height,
            pixels: self.pixels,
            frame_number,
            draw_ops: self.draw_ops,
            text_glyphs: self.text_glyphs,
        }
    }

    pub fn set_color(&mut self, color: RgbaColor) {
        self.paint.color = color;
    }

    pub fn set_gradient(&mut self, gradient: Option<Gradient>) {
        self.paint.gradient = gradient;
        self.update_gradient_mapping();
    }

    fn update_gradient_mapping(&mut self) {
        self.gradient_mapping = self
            .paint
            .gradient
            .as_ref()
            .and_then(|gradient| self.transform.concat(gradient.transform).inverse());
    }

    pub fn set_draw_style(&mut self, style: DrawStyle) {
        self.paint.style = style;
    }

    /// `setMaskFilter`: a blur of `sigma` (in local units when
    /// `respect_transform`), or none.
    pub fn set_mask_blur(&mut self, blur: Option<(f32, bool)>) {
        self.paint.mask_blur = blur.filter(|&(sigma, _)| sigma.is_finite() && sigma > 0.0);
    }

    pub fn set_stroke_width(&mut self, width: f32) {
        if width.is_finite() && width >= 0.0 {
            self.paint.stroke_width = width;
        }
    }

    pub fn set_blend_mode(&mut self, mode: u8) {
        self.paint.blend_mode = mode;
    }

    pub fn save(&mut self) {
        self.stack.push(SavedState {
            transform: self.transform,
            clip: self.clip,
            mask: self.mask.clone(),
            layer: None,
        });
    }

    fn push_layer(
        &mut self,
        bounds: Option<Rect>,
        opacity: f32,
        blend_mode: u8,
    ) -> Result<(), String> {
        let bytes = self.pixels.len();
        if self.offscreen_bytes + bytes > MAX_OFFSCREEN_BYTES {
            return Err("Flutter frame exceeded the software compositing memory limit.".into());
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(bytes)
            .map_err(|_| "Could not allocate Flutter offscreen layer.")?;
        pixels.resize(bytes, 0);
        self.save();
        if let Some(rect) = bounds {
            self.clip_rect(rect, false);
        }
        let layer = OffscreenLayer {
            bounds: self.clip_pixel_bounds(),
            parent_pixels: std::mem::replace(&mut self.pixels, pixels),
            opacity: opacity.clamp(0.0, 1.0),
            blend_mode,
        };
        self.offscreen_bytes += bytes;
        self.stack.last_mut().unwrap().layer = Some(layer);
        Ok(())
    }

    pub fn save_layer(
        &mut self,
        bounds: Option<Rect>,
        with_attributes: bool,
    ) -> Result<(), String> {
        let (opacity, blend_mode) = if with_attributes {
            (self.paint.color.a, self.paint.blend_mode)
        } else {
            (1.0, 3)
        };
        self.push_layer(bounds, opacity, blend_mode)
    }

    pub fn restore(&mut self) {
        if let Some(saved) = self.stack.pop() {
            self.transform = saved.transform;
            self.update_gradient_mapping();
            self.clip = saved.clip;
            self.mask = saved.mask;
            if let Some(layer) = saved.layer {
                let pixels = std::mem::replace(&mut self.pixels, layer.parent_pixels);
                // The layer's pixels already went through the clip mask.
                let mask = self.mask.take();
                self.offscreen_bytes -= pixels.len();
                let (x0, y0, x1, y1) = layer.bounds;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let idx = ((y * self.width + x) * 4) as usize;
                        let a = f32::from(pixels[idx + 3]) / 255.0 * layer.opacity;
                        if a == 0.0 && layer.blend_mode >= 3 {
                            continue;
                        }
                        let color = RgbaColor {
                            r: f32::from(pixels[idx]) / 255.0,
                            g: f32::from(pixels[idx + 1]) / 255.0,
                            b: f32::from(pixels[idx + 2]) / 255.0,
                            a,
                        };
                        self.blend_pixel(x, y, color, 1.0, layer.blend_mode);
                    }
                }
                self.mask = mask;
            }
        }
    }

    /// Saves paint + base transform when entering a nested `drawDisplayList`.
    pub fn begin_nested_display_list(&mut self, opacity: f32) -> Result<(), String> {
        let save_depth = self.stack.len();
        if opacity < 1.0 {
            self.push_layer(None, opacity, 3)?;
        } else {
            self.save();
        }
        self.nested_stack.push((
            std::mem::take(&mut self.paint),
            self.base_transform,
            save_depth,
        ));
        self.base_transform = self.transform;
        self.gradient_mapping = None;
        Ok(())
    }

    pub fn end_nested_display_list(&mut self) {
        if let Some((paint, base_transform, save_depth)) = self.nested_stack.pop() {
            while self.stack.len() > save_depth {
                self.restore();
            }
            self.paint = paint;
            self.update_gradient_mapping();
            self.base_transform = base_transform;
        }
    }

    pub fn translate(&mut self, tx: f32, ty: f32) {
        self.concat_transform(Affine2D {
            tx,
            ty,
            ..Affine2D::IDENTITY
        });
    }

    pub fn scale(&mut self, sx: f32, sy: f32) {
        self.concat_transform(Affine2D {
            a: sx,
            d: sy,
            ..Affine2D::IDENTITY
        });
    }

    pub fn rotate(&mut self, degrees: f32) {
        let rad = degrees.to_radians();
        let (s, c) = rad.sin_cos();
        self.concat_transform(Affine2D {
            a: c,
            b: s,
            c: -s,
            d: c,
            tx: 0.0,
            ty: 0.0,
        });
    }

    pub fn skew(&mut self, sx: f32, sy: f32) {
        self.concat_transform(Affine2D {
            a: 1.0,
            b: sy,
            c: sx,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        });
    }

    pub fn transform_2d_affine(&mut self, a: f32, c: f32, tx: f32, b: f32, d: f32, ty: f32) {
        self.concat_transform(Affine2D { a, b, c, d, tx, ty });
    }

    fn concat_transform(&mut self, transform: Affine2D) {
        self.transform = self.transform.concat(transform);
        self.update_gradient_mapping();
    }

    pub fn transform_reset(&mut self) {
        self.transform = self.base_transform;
        self.update_gradient_mapping();
    }

    pub fn clip_rect(&mut self, rect: Rect, is_difference: bool) {
        if !is_difference && self.transform.is_axis_aligned() {
            let mapped = self.map_rect_bounds(rect);
            self.clip = self.clip.intersect(mapped);
            return;
        }
        let rect = rect.normalized();
        let mut path = Path2D::default();
        path.move_to(rect.left, rect.top);
        path.line_to(rect.right, rect.top);
        path.line_to(rect.right, rect.bottom);
        path.line_to(rect.left, rect.bottom);
        path.close();
        self.clip_path(&path, is_difference);
    }

    pub fn clip_round_rect(&mut self, rrect: RoundRect, is_difference: bool) {
        let corners = [rrect.tl, rrect.tr, rrect.bl, rrect.br];
        if corners.iter().all(|&(rx, ry)| rx == 0.0 || ry == 0.0) {
            self.clip_rect(rrect.rect, is_difference);
        } else {
            self.clip_path(&round_rect_to_path(rrect), is_difference);
        }
    }

    pub fn clip_oval(&mut self, rect: Rect, is_difference: bool) {
        let rect = rect.normalized();
        let radii = (rect.width() * 0.5, rect.height() * 0.5);
        self.clip_round_rect(
            RoundRect { rect, tl: radii, tr: radii, bl: radii, br: radii },
            is_difference,
        );
    }

    /// Intersects the clip with `path`, or with everything outside it for a
    /// difference clip, keeping anti-aliased edges in the clip mask.
    pub fn clip_path(&mut self, path: &Path2D, is_difference: bool) {
        let fill_rule = path.fill_rule.unwrap_or(FillRule::NonZero);
        let (edges, bounds) = path_edges(path, self.transform);
        if !is_difference {
            self.clip = match bounds {
                Some(bounds) => self.clip.intersect(bounds),
                None => Rect::default(),
            };
        }
        let (x0, y0, x1, y1) = self.clip_pixel_bounds();
        if x0 >= x1 || y0 >= y1 {
            self.clip = Rect::default();
            self.mask = None;
            return;
        }
        let Some(bounds) = bounds else {
            // A difference with nothing leaves the clip as it was.
            return;
        };
        let (width, height) = (x1 - x0, y1 - y0);
        let mut alpha = vec![0u8; width as usize * height as usize];
        let mut row = vec![0.0_f32; width as usize];
        let mut crossings = Vec::new();
        let (mut any_partial, mut any_covered) = (false, false);
        for y in y0..y1 {
            row.fill(0.0);
            if (y as f32) + 1.0 > bounds.top && (y as f32) < bounds.bottom {
                accumulate_row_coverage(&edges, fill_rule, y, x0, &mut row, &mut crossings);
            }
            let line = &mut alpha[((y - y0) * width) as usize..((y - y0 + 1) * width) as usize];
            for (x, (out, &cov)) in line.iter_mut().zip(&row).enumerate() {
                let mut cov = cov.clamp(0.0, 1.0);
                if is_difference {
                    cov = 1.0 - cov;
                }
                if let Some(mask) = &self.mask {
                    cov *= mask.coverage(x0 + x as u32, y);
                }
                let value = (cov * 255.0).round() as u8;
                any_partial |= value != 255;
                any_covered |= value != 0;
                *out = value;
            }
        }
        if !any_covered {
            self.clip = Rect::default();
            self.mask = None;
        } else if any_partial || self.mask.is_some() {
            self.mask = Some(Arc::new(ClipMask { x0, y0, width, height, alpha }));
        }
    }

    pub fn draw_color(&mut self, color: RgbaColor, blend_mode: u8) {
        self.draw_ops += 1;
        let (x0, y0, x1, y1) = self.clip_pixel_bounds();
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend_pixel(x, y, color, 1.0, blend_mode);
            }
        }
    }

    pub fn draw_bitmap(
        &mut self,
        bitmap: &Bitmap,
        src: Rect,
        dst: Rect,
        options: BitmapOptions,
    ) {
        let source_bounds = src.intersect(bitmap.bounds());
        if source_bounds.width() == 0.0
            || source_bounds.height() == 0.0
            || dst.width() == 0.0
            || dst.height() == 0.0
        {
            return;
        }
        let Some(inverse) = self.transform.inverse() else {
            return;
        };
        let sampling_bounds = if options.strict {
            source_bounds
        } else {
            bitmap.bounds()
        };
        let (opacity, blend_mode) = if options.with_attributes {
            (self.paint.color.a, self.paint.blend_mode)
        } else {
            (1.0, 3)
        };
        self.draw_ops += 1;
        let mapped = self.map_rect_bounds(dst).intersect(self.clip);
        let x0 = mapped.left.floor() as u32;
        let y0 = mapped.top.floor() as u32;
        let x1 = (mapped.right.ceil() as u32).min(self.width);
        let y1 = (mapped.bottom.ceil() as u32).min(self.height);
        for y in y0..y1 {
            for x in x0..x1 {
                let (dx, dy) = inverse.map_point(x as f32 + 0.5, y as f32 + 0.5);
                if !(dst.left..dst.right).contains(&dx) || !(dst.top..dst.bottom).contains(&dy) {
                    continue;
                }
                let sx = src.left + (dx - dst.left) / dst.width() * src.width();
                let sy = src.top + (dy - dst.top) / dst.height() * src.height();
                if !(source_bounds.left..source_bounds.right).contains(&sx)
                    || !(source_bounds.top..source_bounds.bottom).contains(&sy)
                {
                    continue;
                }
                let mut color = bitmap.sample(sx, sy, options.linear, sampling_bounds);
                if let Some((tint, mode)) = options.tint {
                    color = blend_atlas_tint(color, tint, mode);
                }
                color.a *= opacity;
                self.blend_pixel(x, y, color, 1.0, blend_mode);
            }
        }
    }

    pub fn draw_bitmap_nine(
        &mut self,
        bitmap: &Bitmap,
        center: Rect,
        dst: Rect,
        options: BitmapOptions,
    ) {
        let bounds = bitmap.bounds();
        let left = center.left.clamp(0.0, bounds.right);
        let top = center.top.clamp(0.0, bounds.bottom);
        let right = center.right.clamp(left, bounds.right);
        let bottom = center.bottom.clamp(top, bounds.bottom);
        if dst.width() <= 0.0 || dst.height() <= 0.0 {
            return;
        }
        let (sx, dx) = nine_patch_axis(bounds.right, left, right, dst.left, dst.right);
        let (sy, dy) = nine_patch_axis(bounds.bottom, top, bottom, dst.top, dst.bottom);
        for y in 0..3 {
            for x in 0..3 {
                self.draw_bitmap(
                    bitmap,
                    Rect {
                        left: sx[x],
                        top: sy[y],
                        right: sx[x + 1],
                        bottom: sy[y + 1],
                    },
                    Rect {
                        left: dx[x],
                        top: dy[y],
                        right: dx[x + 1],
                        bottom: dy[y + 1],
                    },
                    options,
                );
            }
        }
    }

    pub fn draw_atlas_sprite(
        &mut self,
        bitmap: &Bitmap,
        src: Rect,
        transform: Affine2D,
        options: BitmapOptions,
    ) {
        let saved = self.transform;
        self.transform = saved.concat(transform);
        self.draw_bitmap(
            bitmap,
            src,
            Rect {
                left: 0.0,
                top: 0.0,
                right: src.width(),
                bottom: src.height(),
            },
            options,
        );
        self.transform = saved;
    }

    pub fn draw_paint(&mut self) {
        self.draw_ops += 1;
        let (x0, y0, x1, y1) = self.clip_pixel_bounds();
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend_paint_pixel(x, y, 1.0);
            }
        }
    }

    pub fn draw_rect(&mut self, rect: Rect) {
        self.draw_ops += 1;
        let rect = rect.normalized();
        if self.paint.style == DrawStyle::Stroke {
            let mut path = Path2D::default();
            path.move_to(rect.left, rect.top);
            path.line_to(rect.right, rect.top);
            path.line_to(rect.right, rect.bottom);
            path.line_to(rect.left, rect.bottom);
            path.close();
            self.stroke_path(&path);
            return;
        }
        // A blurred rectangle goes through the path rasterizer, which blurs.
        if self.transform.is_axis_aligned() && self.paint.mask_blur.is_none() {
            let color = self.paint.color;
            if color.a <= 0.0 && self.paint.blend_mode == 3 {
                return;
            }
            let mapped = self.map_rect_bounds(rect).intersect(self.clip);
            let x0 = (mapped.left.floor() as i32).clamp(0, self.width as i32) as u32;
            let y0 = (mapped.top.floor() as i32).clamp(0, self.height as i32) as u32;
            let x1 = (mapped.right.ceil() as i32).clamp(0, self.width as i32) as u32;
            let y1 = (mapped.bottom.ceil() as i32).clamp(0, self.height as i32) as u32;
            // A solid rectangle can fill whole spans without blending each
            // pixel. Leave the antialiased boundary to the coverage loop.
            let solid = self.paint.gradient.is_none()
                && self.mask.is_none()
                && (self.paint.blend_mode == 1
                    || (self.paint.blend_mode == 3 && color.a >= 0.999));
            // Pixels wholly inside the rectangle.
            let solid_start = (mapped.left.ceil() as i32)
                .clamp(x0 as i32, x1.max(x0) as i32) as u32;
            let solid_end = (mapped.right.floor() as i32)
                .clamp(solid_start as i32, x1.max(solid_start) as i32) as u32;
            let pixel = [
                (color.r * 255.0).round() as u8,
                (color.g * 255.0).round() as u8,
                (color.b * 255.0).round() as u8,
                if self.paint.blend_mode == 1 { (color.a * 255.0).round() as u8 } else { 255 },
            ];
            for y in y0..y1 {
                let cov_y = span_coverage(y, mapped.top, mapped.bottom);
                if cov_y <= 0.0 {
                    continue;
                }
                let (left_end, right_start) = if solid && cov_y == 1.0 && solid_start < solid_end {
                    let row = y as usize * self.width as usize;
                    self.pixels.as_chunks_mut::<4>().0
                        [row + solid_start as usize .. row + solid_end as usize].fill(pixel);
                    (solid_start, solid_end)
                } else {
                    (x1, x1)
                };
                for x in (x0..left_end).chain(right_start..x1) {
                    let cov = (span_coverage(x, mapped.left, mapped.right) * cov_y).min(1.0);
                    if cov > 0.0 {
                        self.blend_paint_pixel(x, y, cov);
                    }
                }
            }
            return;
        }
        let mut path = Path2D::default();
        path.move_to(rect.left, rect.top);
        path.line_to(rect.right, rect.top);
        path.line_to(rect.right, rect.bottom);
        path.line_to(rect.left, rect.bottom);
        path.close();
        self.fill_path(&path, None);
    }

    pub fn draw_round_rect(&mut self, rrect: RoundRect) {
        self.draw_ops += 1;
        let rect = rrect.rect.normalized();
        if self.paint.style == DrawStyle::Fill
            && self.transform.is_axis_aligned()
            && self.paint.mask_blur.is_none()
        {
            let color = self.paint.color;
            if color.a <= 0.0 && self.paint.blend_mode == 3 {
                return;
            }
            let mapped = self.map_rect_bounds(rect);
            let sx = self.transform.a;
            let sy = self.transform.d;
            let max_rx = mapped.width() * 0.5;
            let max_ry = mapped.height() * 0.5;
            let clamp_r = |r: (f32, f32)| -> (f32, f32) {
                ((r.0.abs() * sx).min(max_rx), (r.1.abs() * sy).min(max_ry))
            };
            let tl = clamp_r(rrect.tl);
            let tr = clamp_r(rrect.tr);
            let bl = clamp_r(rrect.bl);
            let br = clamp_r(rrect.br);
            let clipped = mapped.intersect(self.clip);
            let x0 = (clipped.left.floor() as i32).clamp(0, self.width as i32) as u32;
            let y0 = (clipped.top.floor() as i32).clamp(0, self.height as i32) as u32;
            let x1 = (clipped.right.ceil() as i32).clamp(0, self.width as i32) as u32;
            let y1 = (clipped.bottom.ceil() as i32).clamp(0, self.height as i32) as u32;
            for y in y0..y1 {
                let py = y as f32 + 0.5;
                for x in x0..x1 {
                    let px = x as f32 + 0.5;
                    let cov = rrect_coverage(px, py, mapped, tl, tr, bl, br);
                    if cov > 0.0 {
                        self.blend_paint_pixel(x, y, cov);
                    }
                }
            }
            return;
        }
        let path = round_rect_to_path(rrect);
        self.draw_path_internal(&path);
    }

    pub fn draw_diff_round_rect(&mut self, outer: RoundRect, inner: RoundRect) {
        self.draw_ops += 1;
        let mut path = round_rect_to_path(outer);
        let inner_path = round_rect_to_path(inner);
        path.segments.extend(inner_path.segments);
        path.fill_rule = Some(FillRule::EvenOdd);
        self.draw_path_internal(&path);
    }

    pub fn draw_oval(&mut self, rect: Rect) {
        let rect = rect.normalized();
        let rx = rect.width() * 0.5;
        let ry = rect.height() * 0.5;
        self.draw_round_rect(RoundRect {
            rect,
            tl: (rx, ry),
            tr: (rx, ry),
            bl: (rx, ry),
            br: (rx, ry),
        });
    }

    pub fn draw_circle(&mut self, cx: f32, cy: f32, radius: f32) {
        let r = radius.abs();
        self.draw_oval(Rect {
            left: cx - r,
            top: cy - r,
            right: cx + r,
            bottom: cy + r,
        });
    }

    pub fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.draw_ops += 1;
        let p0 = self.transform.map_point(x0, y0);
        let p1 = self.transform.map_point(x1, y1);
        let width = (self.paint.stroke_width * self.transform.avg_scale()).max(1.0);
        self.stroke_segment(p0, p1, width);
    }

    pub fn draw_arc(&mut self, oval: Rect, start_deg: f32, sweep_deg: f32, use_center: bool) {
        self.draw_ops += 1;
        let oval = oval.normalized();
        let cx = 0.5 * (oval.left + oval.right);
        let cy = 0.5 * (oval.top + oval.bottom);
        let rx = oval.width() * 0.5;
        let ry = oval.height() * 0.5;
        let steps = ((sweep_deg.abs() / 6.0).ceil() as usize).clamp(4, 96);
        let mut path = Path2D::default();
        if use_center {
            path.move_to(cx, cy);
        }
        for i in 0..=steps {
            let deg = start_deg + sweep_deg * (i as f32 / steps as f32);
            let (s, c) = deg.to_radians().sin_cos();
            let px = cx + rx * c;
            let py = cy + ry * s;
            if i == 0 && !use_center {
                path.move_to(px, py);
            } else {
                path.line_to(px, py);
            }
        }
        if use_center {
            path.close();
        }
        self.draw_path_internal(&path);
    }

    pub fn draw_path(&mut self, path: &Path2D) {
        self.draw_ops += 1;
        self.draw_path_internal(path);
    }

    /// `drawShadow` as Flutter's Impeller backend, which Apple's Simulator
    /// runs, draws it: one "spot" shadow and no ambient one, the shape moved
    /// down by the occluder's height `elevation × dpr` and blurred in
    /// proportion to it, in a tonal colour derived from `color` (Skia's
    /// `SkShadowUtils::ComputeTonalColors` at a quarter of its alpha).
    /// Impeller's light sits straight above and in front (0, -1, 1) with a
    /// radius of 1 per unit of height, and it ignores `transparentOccluder`.
    /// Apple's frames show the offset in device pixels (18 px for a 6 dp card
    /// at 3×), so it isn't scaled by the canvas transform.
    pub fn draw_shadow(&mut self, path: &Path2D, color: RgbaColor, elevation: f32, dpr: f32) {
        self.draw_ops += 1;
        let occluder_z = dpr * elevation;
        if !occluder_z.is_finite() {
            return;
        }
        let spot = shadow_spot_color(color);
        if spot.a <= 1.0 / 512.0 {
            return;
        }
        let scale_y = self.transform.c.hypot(self.transform.d);
        if scale_y <= 0.0 || !scale_y.is_finite() {
            return;
        }
        // The blur radius is occluder_z in device units, so occluder_z /
        // scale_y locally; Impeller turns a radius r into sigma r/√3 + 0.5.
        let radius = occluder_z.max(0.0) / scale_y;
        let sigma = if radius > 0.0 { radius / 3f32.sqrt() + 0.5 } else { 0.0 };
        let saved_transform = self.transform;
        let saved_blur = self.paint.mask_blur;
        let saved_mode = self.paint.blend_mode;
        self.transform = self.transform.concat(Affine2D { ty: occluder_z / scale_y, ..Affine2D::IDENTITY });
        self.paint.mask_blur = (sigma > 0.0).then_some((sigma, true));
        self.paint.blend_mode = 3;
        self.fill_path(path, Some(spot));
        self.transform = saved_transform;
        self.paint.mask_blur = saved_blur;
        self.paint.blend_mode = saved_mode;
    }

    /// Rasterizes a single glyph outline from `descriptor` at `(origin_x, origin_y)`
    /// (in local coordinates, where `y` is the baseline).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_glyph(
        &mut self,
        descriptor: &FontDescriptor,
        variations: &BTreeMap<u32, f64>,
        style: GlyphStyle,
        point_size: f32,
        glyph_id: u16,
        origin_x: f32,
        origin_y: f32,
    ) {
        if !point_size.is_finite() || point_size <= 0.0 {
            return;
        }
        let mut path = Path2D {
            fill_rule: Some(FillRule::NonZero),
            segments: Vec::new(),
        };
        let outlined = descriptor
            .with_face(&descriptor.at_size(variations, f64::from(point_size)), |face| {
                let upem = f32::from(face.units_per_em()).max(1.0);
                let scale = point_size / upem;
                let scale_x = if style.scale_x.is_finite() && style.scale_x > 0.0 { style.scale_x } else { 1.0 };
                let skew_x = if style.skew_x.is_finite() { style.skew_x } else { 0.0 };
                let mut builder = GlyphPathBuilder {
                    path: &mut path,
                    scale,
                    scale_x,
                    skew_x,
                    ox: origin_x,
                    oy: origin_y,
                };
                face.outline_glyph(ttf_parser::GlyphId(glyph_id), &mut builder)
                    .is_some()
            })
            .unwrap_or(false);
        // A face that can't take the requested weight is emboldened, as Skia
        // and FreeType do for fake bold, by growing its outline.
        if outlined {
            let strength = if style.embolden {
                // Skia chose fake bold for this run.
                synthetic_bold_strength(point_size, 700.0, 400.0)
            } else if let Some(weight) = descriptor.missing_weight(variations) {
                synthetic_bold_strength(point_size, weight, f64::from(descriptor.weight))
            } else {
                0.0
            };
            if strength > 0.0 {
                embolden(&mut path, strength);
            }
        }
        if outlined && !path.segments.is_empty() {
            self.text_glyphs += 1;
            self.draw_ops += 1;
            self.fill_path_as(&path, None, Coverage::Glyph);
        }
    }

    fn draw_path_internal(&mut self, path: &Path2D) {
        match self.paint.style {
            DrawStyle::Fill => self.fill_path(path, None),
            DrawStyle::Stroke => self.stroke_path(path),
        }
    }

    fn stroke_path(&mut self, path: &Path2D) {
        let contours = path.flatten(self.transform);
        let width = (self.paint.stroke_width * self.transform.avg_scale()).max(1.0);
        for contour in contours {
            for seg in contour.windows(2) {
                self.stroke_segment(seg[0], seg[1], width);
            }
        }
    }

    fn stroke_segment(&mut self, p0: (f32, f32), p1: (f32, f32), width: f32) {
        if self.paint.color.a <= 0.0 && self.paint.blend_mode == 3 {
            return;
        }
        let half = (width * 0.5).max(0.5);
        let pad = half + 1.0;
        let rect = Rect {
            left: p0.0.min(p1.0) - pad,
            top: p0.1.min(p1.1) - pad,
            right: p0.0.max(p1.0) + pad,
            bottom: p0.1.max(p1.1) + pad,
        }
        .intersect(self.clip);
        let x0 = (rect.left.floor() as i32).clamp(0, self.width as i32) as u32;
        let y0 = (rect.top.floor() as i32).clamp(0, self.height as i32) as u32;
        let x1 = (rect.right.ceil() as i32).clamp(0, self.width as i32) as u32;
        let y1 = (rect.bottom.ceil() as i32).clamp(0, self.height as i32) as u32;
        let dx = p1.0 - p0.0;
        let dy = p1.1 - p0.1;
        let len_sq = dx * dx + dy * dy;
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let t = if len_sq > 1e-6 {
                    (((px - p0.0) * dx + (py - p0.1) * dy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = p0.0 + t * dx;
                let cy = p0.1 + t * dy;
                let dist = (px - cx).hypot(py - cy);
                let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_paint_pixel(x, y, cov);
                }
            }
        }
    }

    fn fill_path(&mut self, path: &Path2D, color: Option<RgbaColor>) {
        self.fill_path_as(path, color, Coverage::Shape);
    }

    fn fill_path_as(&mut self, path: &Path2D, color: Option<RgbaColor>, kind: Coverage) {
        if color.unwrap_or(self.paint.color).a <= 0.0 && self.paint.blend_mode == 3 {
            return;
        }
        let contours = path.flatten(self.transform);
        if contours.is_empty() {
            return;
        }
        let fill_rule = path.fill_rule.unwrap_or(FillRule::NonZero);

        // Collect directed edges (x0, y0, x1, y1, dir) and bounding box.
        let mut edges: Vec<(f32, f32, f32, f32, i32)> = Vec::new();
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;

        for contour in &contours {
            if contour.len() < 2 {
                continue;
            }
            for i in 0..contour.len() {
                let a = contour[i];
                let b = contour[(i + 1) % contour.len()];
                min_x = min_x.min(a.0);
                min_y = min_y.min(a.1);
                max_x = max_x.max(a.0);
                max_y = max_y.max(a.1);
                if (a.1 - b.1).abs() < 1e-5 {
                    continue;
                }
                if a.1 < b.1 {
                    edges.push((a.0, a.1, b.0, b.1, 1));
                } else {
                    edges.push((b.0, b.1, a.0, a.1, -1));
                }
            }
        }
        if edges.is_empty() {
            return;
        }
        if let Some((sigma, respect_transform)) = self.paint.mask_blur {
            let sigma = if respect_transform { sigma * self.transform.avg_scale() } else { sigma };
            let bounds = Rect { left: min_x, top: min_y, right: max_x, bottom: max_y };
            self.fill_blurred(&edges, fill_rule, bounds, sigma, color);
            return;
        }
        let bounds = Rect {
            left: min_x,
            top: min_y,
            right: max_x,
            bottom: max_y,
        }
        .intersect(self.clip);
        let x0 = (bounds.left.floor() as i32).clamp(0, self.width as i32) as u32;
        let y0 = (bounds.top.floor() as i32).clamp(0, self.height as i32) as u32;
        let x1 = (bounds.right.ceil() as i32).clamp(0, self.width as i32) as u32;
        let y1 = (bounds.bottom.ceil() as i32).clamp(0, self.height as i32) as u32;
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        // Vertical supersampling scanline rasterizer with exact horizontal
        // coverage: four rows a pixel for shapes, sixteen for glyphs, whose
        // small horizontal strokes would otherwise snap to quarter pixels.
        let sub_y: usize = match kind {
            Coverage::Shape => 4,
            Coverage::Glyph => 16,
        };
        let row_len = (x1 - x0) as usize;
        let mut coverage = vec![0.0_f32; row_len];
        let mut crossings: Vec<(f32, i32)> = Vec::new();

        for y in y0..y1 {
            coverage.fill(0.0);
            for sub in 0..sub_y {
                let sy = y as f32 + (sub as f32 + 0.5) / sub_y as f32;
                crossings.clear();
                for &(ex0, ey0, ex1, ey1, dir) in &edges {
                    if sy >= ey0 && sy < ey1 {
                        let t = (sy - ey0) / (ey1 - ey0);
                        crossings.push((ex0 + t * (ex1 - ex0), dir));
                    }
                }
                if crossings.is_empty() {
                    continue;
                }
                crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

                let mut winding = 0i32;
                let mut inside = false;
                let mut span_start = 0.0_f32;
                for &(cx, dir) in &crossings {
                    let prev_inside = inside;
                    winding += dir;
                    inside = match fill_rule {
                        FillRule::NonZero => winding != 0,
                        FillRule::EvenOdd => (winding & 1) != 0,
                    };
                    if !prev_inside && inside {
                        span_start = cx;
                    } else if prev_inside && !inside {
                        accumulate_span(&mut coverage, x0, span_start, cx, 1.0 / sub_y as f32);
                    }
                }
            }
            for (i, &cov) in coverage.iter().enumerate() {
                if cov > 0.0 {
                    let x = x0 + i as u32;
                    let cov = match kind {
                        Coverage::Shape => cov.min(1.0),
                        Coverage::Glyph => glyph_mask_alpha(cov),
                    };
                    if let Some(color) = color {
                        self.blend_pixel(x, y, color, cov, self.paint.blend_mode);
                    } else {
                        self.blend_paint_pixel(x, y, cov);
                    }
                }
            }
        }
    }

    /// Fills edges through a Gaussian blur of `sigma` device pixels: the
    /// shape's coverage, blurred, then blended as the paint.
    fn fill_blurred(
        &mut self,
        edges: &[(f32, f32, f32, f32, i32)],
        fill_rule: FillRule,
        bounds: Rect,
        sigma: f32,
        color: Option<RgbaColor>,
    ) {
        let pad = (sigma * 3.0).ceil();
        // The blurred result can reach `pad` beyond the shape; what lands
        // inside the clip can come from up to `pad` outside it.
        let out = Rect {
            left: bounds.left - pad,
            top: bounds.top - pad,
            right: bounds.right + pad,
            bottom: bounds.bottom + pad,
        }
        .intersect(self.clip)
        .intersect(Rect { left: 0.0, top: 0.0, right: self.width as f32, bottom: self.height as f32 });
        if out.right <= out.left || out.bottom <= out.top {
            return;
        }
        let area = Rect {
            left: (out.left - pad).floor(),
            top: (out.top - pad).floor(),
            right: (out.right + pad).ceil(),
            bottom: (out.bottom + pad).ceil(),
        };
        let (ax, ay) = (area.left as i32, area.top as i32);
        let width = (area.right - area.left) as usize;
        let height = (area.bottom - area.top) as usize;
        if width == 0 || height == 0 || width.saturating_mul(height) > 16 << 20 {
            return;
        }
        let mut mask = vec![0.0_f32; width * height];
        const SUB_Y: usize = 4;
        let mut crossings: Vec<(f32, i32)> = Vec::new();
        for row in 0..height {
            let y = ay + row as i32;
            if (y as f32) + 1.0 < bounds.top || (y as f32) > bounds.bottom {
                continue;
            }
            let line = &mut mask[row * width..(row + 1) * width];
            for sub in 0..SUB_Y {
                let sy = y as f32 + (sub as f32 + 0.5) / SUB_Y as f32;
                crossings.clear();
                for &(ex0, ey0, ex1, ey1, dir) in edges {
                    if sy >= ey0 && sy < ey1 {
                        let t = (sy - ey0) / (ey1 - ey0);
                        crossings.push((ex0 + t * (ex1 - ex0) - ax as f32, dir));
                    }
                }
                crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut winding = 0i32;
                let mut inside = false;
                let mut span_start = 0.0_f32;
                for &(cx, dir) in &crossings {
                    let was_inside = inside;
                    winding += dir;
                    inside = match fill_rule {
                        FillRule::NonZero => winding != 0,
                        FillRule::EvenOdd => (winding & 1) != 0,
                    };
                    if !was_inside && inside {
                        span_start = cx;
                    } else if was_inside && !inside {
                        accumulate_span(line, 0, span_start.max(0.0), cx.min(width as f32), 1.0 / SUB_Y as f32);
                    }
                }
            }
        }
        gaussian_blur(&mut mask, width, height, sigma);
        let x0 = out.left.floor() as u32;
        let y0 = out.top.floor() as u32;
        let x1 = (out.right.ceil() as u32).min(self.width);
        let y1 = (out.bottom.ceil() as u32).min(self.height);
        if x0 >= x1 {
            return;
        }
        let mut line = vec![0.0_f32; (x1 - x0) as usize];
        // A plain colour drawn source-over without a clip mask is blended
        // inline.
        let solid = match color {
            Some(color) if self.paint.blend_mode == 3 && self.mask.is_none() => Some(color),
            None if self.paint.blend_mode == 3
                && self.mask.is_none()
                && self.paint.gradient.is_none() =>
            {
                Some(self.paint.color)
            }
            _ => None,
        };
        for y in y0..y1 {
            let start = (y as i32 - ay) as usize * width + (x0 as i32 - ax) as usize;
            let count = line.len();
            line.copy_from_slice(&mask[start..start + count]);
            let row_start = (y as usize * self.width as usize + x0 as usize) * 4;
            for (i, &coverage) in line.iter().enumerate() {
                let coverage = coverage.min(1.0);
                if coverage <= 1.0 / 512.0 {
                    continue;
                }
                match solid {
                    Some(src) => {
                        let sa = (src.a * coverage).clamp(0.0, 1.0);
                        let pixel = &mut self.pixels[row_start + i * 4..row_start + i * 4 + 4];
                        // As blend_pixel does for SrcOver.
                        if sa >= 0.999 {
                            pixel.copy_from_slice(&[
                                (src.r * 255.0).round() as u8,
                                (src.g * 255.0).round() as u8,
                                (src.b * 255.0).round() as u8,
                                255,
                            ]);
                            continue;
                        }
                        let da = f32::from(pixel[3]) / 255.0;
                        let inv = 1.0 - sa;
                        let out_a = sa + da * inv;
                        if out_a <= 1e-6 {
                            continue;
                        }
                        let dst_weight = da * inv / 255.0;
                        for (channel, value) in pixel[..3].iter_mut().zip([src.r, src.g, src.b]) {
                            let mixed = (value * sa + f32::from(*channel) * dst_weight) / out_a;
                            *channel = (mixed.clamp(0.0, 1.0) * 255.0).round() as u8;
                        }
                        pixel[3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                    None => {
                        let x = x0 + i as u32;
                        if let Some(color) = color {
                            self.blend_pixel(x, y, color, coverage, self.paint.blend_mode);
                        } else {
                            self.blend_paint_pixel(x, y, coverage);
                        }
                    }
                }
            }
        }
    }

    fn map_rect_bounds(&self, rect: Rect) -> Rect {
        let p0 = self.transform.map_point(rect.left, rect.top);
        let p1 = self.transform.map_point(rect.right, rect.top);
        let p2 = self.transform.map_point(rect.left, rect.bottom);
        let p3 = self.transform.map_point(rect.right, rect.bottom);
        Rect {
            left: p0.0.min(p1.0).min(p2.0).min(p3.0),
            top: p0.1.min(p1.1).min(p2.1).min(p3.1),
            right: p0.0.max(p1.0).max(p2.0).max(p3.0),
            bottom: p0.1.max(p1.1).max(p2.1).max(p3.1),
        }
    }

    fn clip_pixel_bounds(&self) -> (u32, u32, u32, u32) {
        let x0 = (self.clip.left.floor() as i32).clamp(0, self.width as i32) as u32;
        let y0 = (self.clip.top.floor() as i32).clamp(0, self.height as i32) as u32;
        let x1 = (self.clip.right.ceil() as i32).clamp(0, self.width as i32) as u32;
        let y1 = (self.clip.bottom.ceil() as i32).clamp(0, self.height as i32) as u32;
        (x0, y0, x1, y1)
    }

    #[inline]
    fn blend_paint_pixel(&mut self, x: u32, y: u32, coverage: f32) {
        let mut color = self.paint.color;
        if let (Some(gradient), Some(mapping)) = (&self.paint.gradient, self.gradient_mapping) {
            let (local_x, local_y) = mapping.map_point(x as f32 + 0.5, y as f32 + 0.5);
            color = gradient.sample(local_x, local_y);
            color.a *= self.paint.color.a;
        }
        self.blend_pixel(x, y, color, coverage, self.paint.blend_mode);
    }

    #[inline]
    fn blend_pixel(&mut self, x: u32, y: u32, src: RgbaColor, coverage: f32, blend_mode: u8) {
        let coverage = match &self.mask {
            Some(mask) => {
                let clip = mask.coverage(x, y);
                if clip <= 0.0 {
                    return;
                }
                coverage * clip
            }
            None => coverage,
        };
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let sa = (src.a * coverage).clamp(0.0, 1.0);
        match blend_mode {
            // Clear
            0 => {
                let inv = 1.0 - coverage;
                self.pixels[idx + 3] = (f32::from(self.pixels[idx + 3]) * inv).round() as u8;
                if self.pixels[idx + 3] == 0 {
                    self.pixels[idx..idx + 3].fill(0);
                }
            }
            // Src
            1 => {
                if coverage >= 0.999 {
                    self.pixels[idx] = (src.r * 255.0).round() as u8;
                    self.pixels[idx + 1] = (src.g * 255.0).round() as u8;
                    self.pixels[idx + 2] = (src.b * 255.0).round() as u8;
                    self.pixels[idx + 3] = (src.a * 255.0).round() as u8;
                } else {
                    let dst_weight = f32::from(self.pixels[idx + 3]) / 255.0 * (1.0 - coverage);
                    let out_a = sa + dst_weight;
                    for (dst, src) in self.pixels[idx..idx + 3]
                        .iter_mut()
                        .zip([src.r, src.g, src.b])
                    {
                        *dst = if out_a > 0.0 {
                            ((src * 255.0 * sa + f32::from(*dst) * dst_weight) / out_a).round()
                                as u8
                        } else {
                            0
                        };
                    }
                    self.pixels[idx + 3] = (out_a * 255.0).round() as u8;
                }
            }
            // Dst (no-op)
            2 => {}
            // Default: SrcOver
            _ => {
                if sa <= 0.0 {
                    return;
                }
                if sa >= 0.999 {
                    self.pixels[idx] = (src.r * 255.0).round() as u8;
                    self.pixels[idx + 1] = (src.g * 255.0).round() as u8;
                    self.pixels[idx + 2] = (src.b * 255.0).round() as u8;
                    self.pixels[idx + 3] = 255;
                    return;
                }
                let inv = 1.0 - sa;
                let dr = f32::from(self.pixels[idx]) / 255.0;
                let dg = f32::from(self.pixels[idx + 1]) / 255.0;
                let db = f32::from(self.pixels[idx + 2]) / 255.0;
                let da = f32::from(self.pixels[idx + 3]) / 255.0;
                let out_a = sa + da * inv;
                if out_a <= 1e-6 {
                    return;
                }
                let out_r = (src.r * sa + dr * da * inv) / out_a;
                let out_g = (src.g * sa + dg * da * inv) / out_a;
                let out_b = (src.b * sa + db * da * inv) / out_a;
                self.pixels[idx] = (out_r.clamp(0.0, 1.0) * 255.0).round() as u8;
                self.pixels[idx + 1] = (out_g.clamp(0.0, 1.0) * 255.0).round() as u8;
                self.pixels[idx + 2] = (out_b.clamp(0.0, 1.0) * 255.0).round() as u8;
                self.pixels[idx + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }
}

/// The spot shadow colour for a `drawShadow` colour: Skia's tonal colour
/// model (`SkShadowUtils::ComputeTonalColors`) applied to a quarter of its
/// alpha, as Impeller does.
fn shadow_spot_color(color: RgbaColor) -> RgbaColor {
    let alpha = color.a * 0.25;
    let max = color.r.max(color.g).max(color.b);
    let min = color.r.min(color.g).min(color.b);
    let luminance = (min + max) * 0.5;
    let alpha_adjust = (2.6 + (-2.66667 + 1.06667 * alpha) * alpha) * alpha;
    let color_alpha = (3.544762 + (-4.891428 + 2.3466 * luminance) * luminance) * luminance;
    let color_alpha = (alpha_adjust * color_alpha).clamp(0.0, 1.0);
    let greyscale_alpha = (alpha * (1.0 - 0.4 * luminance)).clamp(0.0, 1.0);
    let color_scale = color_alpha * (1.0 - greyscale_alpha);
    let tonal_alpha = color_scale + greyscale_alpha;
    let unpremul = if tonal_alpha != 0.0 { color_scale / tonal_alpha } else { 0.0 };
    RgbaColor {
        r: unpremul * color.r,
        g: unpremul * color.g,
        b: unpremul * color.b,
        a: tonal_alpha,
    }
}

/// Approximates a Gaussian blur of `sigma` with three box blurs in each
/// direction, whose widths come from W3C's filter effects recommendation.
fn gaussian_blur(mask: &mut [f32], width: usize, height: usize, sigma: f32) {
    let d = (sigma * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0 + 0.5).floor().max(1.0) as usize;
    let mut scratch = vec![0.0_f32; width];
    // Three passes of a box of width d. For an even d, as the recommendation
    // says, two boxes of width d sit half a pixel left and right of the
    // output pixel and the third, of width d + 1, is centred on it.
    let offsets: [(usize, usize); 3] = if d % 2 == 1 {
        [(d / 2, d / 2); 3]
    } else {
        [(d / 2, d / 2 - 1), (d / 2 - 1, d / 2), (d / 2, d / 2)]
    };
    let pass = |values: &mut [f32], out: &mut [f32], (left, right): (usize, usize)| {
        let n = values.len();
        let scale = 1.0 / (left + right + 1) as f32;
        let mut sum = 0.0_f32;
        // Sum of values[i - left ..= i + right], zero outside.
        sum += values.iter().take(right + 1).sum::<f32>();
        for i in 0..n {
            out[i] = sum * scale;
            if i + right + 1 < n {
                sum += values[i + right + 1];
            }
            if i >= left {
                sum -= values[i - left];
            }
        }
        values.copy_from_slice(&out[..n]);
    };
    for row in mask.chunks_mut(width) {
        for &offset in &offsets {
            pass(row, &mut scratch[..width], offset);
        }
    }
    // Columns run as whole rows of running sums, which keeps memory access
    // sequential.
    let mut sums = vec![0.0_f32; width];
    let mut out = vec![0.0_f32; mask.len()];
    for &(left, right) in &offsets {
        let scale = 1.0 / (left + right + 1) as f32;
        sums.fill(0.0);
        for row in mask.chunks(width).take(right + 1) {
            sums.iter_mut().zip(row).for_each(|(sum, &value)| *sum += value);
        }
        for y in 0..height {
            out[y * width..(y + 1) * width]
                .iter_mut()
                .zip(&sums)
                .for_each(|(out, &sum)| *out = sum * scale);
            if y + right + 1 < height {
                let next = &mask[(y + right + 1) * width..(y + right + 2) * width];
                sums.iter_mut().zip(next).for_each(|(sum, &value)| *sum += value);
            }
            if y >= left {
                let old = &mask[(y - left) * width..(y - left + 1) * width];
                sums.iter_mut().zip(old).for_each(|(sum, &value)| *sum -= value);
            }
        }
        mask.copy_from_slice(&out);
    }
}

/// A path's edges in device space, as (x0, y0, x1, y1, direction) with
/// y0 < y1, and the bounds of its points.
/// A directed edge: (x0, y0, x1, y1, direction), with y0 < y1.
type Edge = (f32, f32, f32, f32, i32);

fn path_edges(path: &Path2D, transform: Affine2D) -> (Vec<Edge>, Option<Rect>) {
    let mut edges = Vec::new();
    let mut bounds: Option<Rect> = None;
    for contour in path.flatten(transform) {
        if contour.len() < 2 {
            continue;
        }
        for (i, &a) in contour.iter().enumerate() {
            let b = contour[(i + 1) % contour.len()];
            let r = bounds.get_or_insert(Rect { left: a.0, top: a.1, right: a.0, bottom: a.1 });
            r.left = r.left.min(a.0);
            r.top = r.top.min(a.1);
            r.right = r.right.max(a.0);
            r.bottom = r.bottom.max(a.1);
            if (a.1 - b.1).abs() < 1e-5 {
                continue;
            }
            if a.1 < b.1 {
                edges.push((a.0, a.1, b.0, b.1, 1));
            } else {
                edges.push((b.0, b.1, a.0, a.1, -1));
            }
        }
    }
    (edges, bounds)
}

/// Adds the coverage of pixel row `y` (four samples high) to `row`, whose
/// first entry is pixel `x0`.
fn accumulate_row_coverage(
    edges: &[Edge],
    fill_rule: FillRule,
    y: u32,
    x0: u32,
    row: &mut [f32],
    crossings: &mut Vec<(f32, i32)>,
) {
    const SUB_Y: usize = 4;
    for sub in 0..SUB_Y {
        let sy = y as f32 + (sub as f32 + 0.5) / SUB_Y as f32;
        crossings.clear();
        for &(ex0, ey0, ex1, ey1, dir) in edges {
            if sy >= ey0 && sy < ey1 {
                let t = (sy - ey0) / (ey1 - ey0);
                crossings.push((ex0 + t * (ex1 - ex0), dir));
            }
        }
        crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut winding = 0i32;
        let mut inside = false;
        let mut span_start = 0.0_f32;
        for &(cx, dir) in crossings.iter() {
            let was_inside = inside;
            winding += dir;
            inside = match fill_rule {
                FillRule::NonZero => winding != 0,
                FillRule::EvenOdd => (winding & 1) != 0,
            };
            if !was_inside && inside {
                span_start = cx;
            } else if was_inside && !inside {
                accumulate_span(row, x0, span_start, cx, 1.0 / SUB_Y as f32);
            }
        }
    }
}

/// The share of pixel `[i, i + 1)` that `[start, end)` covers.
#[inline]
fn span_coverage(i: u32, start: f32, end: f32) -> f32 {
    let lo = i as f32;
    (end.min(lo + 1.0) - start.max(lo)).clamp(0.0, 1.0)
}

fn accumulate_span(coverage: &mut [f32], x0: u32, start_x: f32, end_x: f32, weight: f32) {
    if end_x <= start_x {
        return;
    }
    let min_x = x0 as f32;
    let max_x = min_x + coverage.len() as f32;
    let s = start_x.max(min_x);
    let e = end_x.min(max_x);
    if e <= s {
        return;
    }
    let first = (s - min_x).floor() as usize;
    let last = ((e - min_x).ceil() as usize).min(coverage.len());
    for (i, slot) in coverage[first..last].iter_mut().enumerate() {
        let px_left = min_x + (first + i) as f32;
        let px_right = px_left + 1.0;
        let overlap = (e.min(px_right) - s.max(px_left)).max(0.0);
        *slot += overlap * weight;
    }
}

fn rrect_coverage(
    px: f32,
    py: f32,
    rect: Rect,
    tl: (f32, f32),
    tr: (f32, f32),
    bl: (f32, f32),
    br: (f32, f32),
) -> f32 {
    if px < rect.left - 0.5
        || px > rect.right + 0.5
        || py < rect.top - 0.5
        || py > rect.bottom + 0.5
    {
        return 0.0;
    }
    let corner = if px < rect.left + tl.0 && py < rect.top + tl.1 {
        Some((rect.left + tl.0, rect.top + tl.1, tl.0, tl.1))
    } else if px > rect.right - tr.0 && py < rect.top + tr.1 {
        Some((rect.right - tr.0, rect.top + tr.1, tr.0, tr.1))
    } else if px < rect.left + bl.0 && py > rect.bottom - bl.1 {
        Some((rect.left + bl.0, rect.bottom - bl.1, bl.0, bl.1))
    } else if px > rect.right - br.0 && py > rect.bottom - br.1 {
        Some((rect.right - br.0, rect.bottom - br.1, br.0, br.1))
    } else {
        None
    };
    if let Some((cx, cy, rx, ry)) = corner
        && rx > 0.0
        && ry > 0.0
    {
        let nx = (px - cx) / rx;
        let ny = (py - cy) / ry;
        let norm = (nx * nx + ny * ny).sqrt();
        let approx_r = 0.5 * (rx + ry);
        let dist = (norm - 1.0) * approx_r;
        return (0.5 - dist).clamp(0.0, 1.0);
    }
    let dx = (px - rect.left).min(rect.right - px);
    let dy = (py - rect.top).min(rect.bottom - py);
    (dx.min(dy) + 0.5).clamp(0.0, 1.0)
}

fn round_rect_to_path(rrect: RoundRect) -> Path2D {
    const K: f32 = 0.552_284_8;
    let r = rrect.rect.normalized();
    let max_rx = r.width() * 0.5;
    let max_ry = r.height() * 0.5;
    let tl = (rrect.tl.0.abs().min(max_rx), rrect.tl.1.abs().min(max_ry));
    let tr = (rrect.tr.0.abs().min(max_rx), rrect.tr.1.abs().min(max_ry));
    let bl = (rrect.bl.0.abs().min(max_rx), rrect.bl.1.abs().min(max_ry));
    let br = (rrect.br.0.abs().min(max_rx), rrect.br.1.abs().min(max_ry));
    let mut path = Path2D::default();
    path.move_to(r.left + tl.0, r.top);
    path.line_to(r.right - tr.0, r.top);
    if tr.0 > 0.0 || tr.1 > 0.0 {
        path.cubic_to(
            r.right - tr.0 * (1.0 - K),
            r.top,
            r.right,
            r.top + tr.1 * (1.0 - K),
            r.right,
            r.top + tr.1,
        );
    }
    path.line_to(r.right, r.bottom - br.1);
    if br.0 > 0.0 || br.1 > 0.0 {
        path.cubic_to(
            r.right,
            r.bottom - br.1 * (1.0 - K),
            r.right - br.0 * (1.0 - K),
            r.bottom,
            r.right - br.0,
            r.bottom,
        );
    }
    path.line_to(r.left + bl.0, r.bottom);
    if bl.0 > 0.0 || bl.1 > 0.0 {
        path.cubic_to(
            r.left + bl.0 * (1.0 - K),
            r.bottom,
            r.left,
            r.bottom - bl.1 * (1.0 - K),
            r.left,
            r.bottom - bl.1,
        );
    }
    path.line_to(r.left, r.top + tl.1);
    if tl.0 > 0.0 || tl.1 > 0.0 {
        path.cubic_to(
            r.left,
            r.top + tl.1 * (1.0 - K),
            r.left + tl.0 * (1.0 - K),
            r.top,
            r.left + tl.0,
            r.top,
        );
    }
    path.close();
    path
}

struct GlyphPathBuilder<'a> {
    path: &'a mut Path2D,
    scale: f32,
    /// Horizontal scale and skew (fake italic), as in Skia fonts.
    scale_x: f32,
    skew_x: f32,
    ox: f32,
    oy: f32,
}

/// How `fill_path_as` turns the area a path covers in a pixel into alpha.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Coverage {
    /// The covered area itself.
    Shape,
    /// A glyph mask as Flutter's iOS text renderer makes it: Impeller draws
    /// each glyph black into an 8-bit alpha atlas through Skia, whose mask
    /// gamma for black text (`SkTMaskGamma_build_correcting_lut` with
    /// gamma 1.4 and no contrast) turns area `a` into `1 − (1 − a)^(1/1.4)`,
    /// so that blending black over white in gamma-encoded space looks as
    /// blending in a gamma-1.4 space would. Partially covered edge pixels
    /// come out lighter: a half-covered pixel takes 0.39, not 0.5. The
    /// atlas is tinted afterwards, so text of every colour gets this mask.
    Glyph,
}

/// The 8-bit alpha of a glyph mask pixel `area` covers (see `Coverage::Glyph`).
fn glyph_mask_alpha(area: f32) -> f32 {
    static TABLE: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        std::array::from_fn(|i| {
            let area = i as f64 / 255.0;
            ((1.0 - (1.0 - area).powf(1.0 / 1.4)) * 255.0).round() as f32 / 255.0
        })
    });
    table[(area.clamp(0.0, 1.0) * 255.0).round() as usize]
}

/// How a text run asks its glyphs to be drawn beyond the font itself: Skia's
/// fake bold and fake italic.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphStyle {
    pub embolden: bool,
    pub skew_x: f32,
    pub scale_x: f32,
}

impl Default for GlyphStyle {
    fn default() -> Self {
        Self { embolden: false, skew_x: 0.0, scale_x: 1.0 }
    }
}

/// How much wider, in total, a glyph at `point_size` grows to look `weight`
/// when its face is `face_weight`. Regular to bold (+300) matches Skia's fake
/// bold, whose outline grows by 1/24 of the size at 9 points and 1/32 at 36
/// points and above; other differences scale with it. Lighter weights aren't
/// thinned.
pub fn synthetic_bold_strength(point_size: f32, weight: f64, face_weight: f64) -> f32 {
    let steps = ((weight - face_weight) / 300.0).clamp(0.0, 2.0) as f32;
    if steps <= 0.0 {
        return 0.0;
    }
    let ratio = if point_size <= 9.0 {
        1.0 / 24.0
    } else if point_size >= 36.0 {
        1.0 / 32.0
    } else {
        let t = (point_size - 9.0) / 27.0;
        1.0 / 24.0 + (1.0 / 32.0 - 1.0 / 24.0) * t
    };
    point_size * ratio * steps
}

/// Grows a glyph outline by `strength` in total (half on each side), as
/// FreeType's `FT_Outline_Embolden` does: each point moves outward along the
/// bisector of its edges' normals, so outer contours grow and holes shrink.
pub fn embolden(path: &mut Path2D, strength: f32) {
    let half = strength / 2.0;
    if !half.is_finite() || half <= 0.0 {
        return;
    }
    // The points of each contour, as (segment, coordinate pair) references.
    let mut contours: Vec<Vec<(usize, usize)>> = Vec::new();
    for (index, segment) in path.segments.iter().enumerate() {
        match segment {
            PathSegment::MoveTo(..) => contours.push(vec![(index, 0)]),
            PathSegment::LineTo(..) => contours.last_mut().into_iter().for_each(|c| c.push((index, 0))),
            PathSegment::QuadTo(..) => contours.last_mut().into_iter().for_each(|c| c.extend([(index, 0), (index, 1)])),
            PathSegment::CubicTo(..) => {
                contours.last_mut().into_iter().for_each(|c| c.extend([(index, 0), (index, 1), (index, 2)]))
            }
            PathSegment::Close => {}
        }
    }
    let point = |segments: &[PathSegment], (index, pair): (usize, usize)| -> (f32, f32) {
        match segments[index] {
            PathSegment::MoveTo(x, y) | PathSegment::LineTo(x, y) => (x, y),
            PathSegment::QuadTo(a, b, c, d) => [(a, b), (c, d)][pair],
            PathSegment::CubicTo(a, b, c, d, e, f) => [(a, b), (c, d), (e, f)][pair],
            PathSegment::Close => (0.0, 0.0),
        }
    };
    // The fill's orientation: in y-down coordinates a positive area turns
    // clockwise, and the outward normal of an edge (dx, dy) is (dy, -dx).
    let mut area = 0.0_f32;
    for contour in &contours {
        let points: Vec<_> = contour.iter().map(|&r| point(&path.segments, r)).collect();
        for (i, &(x0, y0)) in points.iter().enumerate() {
            let (x1, y1) = points[(i + 1) % points.len()];
            area += x0 * y1 - x1 * y0;
        }
    }
    let sign = if area >= 0.0 { 1.0 } else { -1.0 };
    let mut moved = Vec::new();
    for contour in &contours {
        let mut points: Vec<(f32, f32)> = contour.iter().map(|&r| point(&path.segments, r)).collect();
        // A closing point that repeats the start shares its offset.
        let repeats = points.len() > 1 && points.first() == points.last();
        if repeats {
            points.pop();
        }
        let count = points.len();
        if count < 3 {
            continue;
        }
        let normal = |from: (f32, f32), to: (f32, f32)| {
            let (dx, dy) = (to.0 - from.0, to.1 - from.1);
            let length = (dx * dx + dy * dy).sqrt();
            (length > 1e-6).then(|| (sign * dy / length, -sign * dx / length))
        };
        let mut offsets = Vec::with_capacity(count);
        for i in 0..count {
            // The nearest distinct neighbours on each side.
            let here = points[i];
            let previous = (1..count).map(|k| points[(i + count - k) % count]).find(|&p| p != here);
            let next = (1..count).map(|k| points[(i + k) % count]).find(|&p| p != here);
            let (Some(previous), Some(next)) = (previous, next) else {
                offsets.push((0.0, 0.0));
                continue;
            };
            let (Some(n1), Some(n2)) = (normal(previous, here), normal(here, next)) else {
                offsets.push((0.0, 0.0));
                continue;
            };
            // Move along the bisector far enough that both edges move by
            // `half`; limit spikes at very sharp corners.
            let cosine = n1.0 * n2.0 + n1.1 * n2.1;
            let scale = half / (1.0 + cosine).max(0.25);
            offsets.push(((n1.0 + n2.0) * scale, (n1.1 + n2.1) * scale));
        }
        for (i, &reference) in contour.iter().enumerate() {
            let offset = offsets[if repeats && i == count { 0 } else { i % count }];
            moved.push((reference, offset));
        }
    }
    for ((index, pair), (dx, dy)) in moved {
        let shift = |x: &mut f32, y: &mut f32| {
            *x += dx;
            *y += dy;
        };
        match &mut path.segments[index] {
            PathSegment::MoveTo(x, y) | PathSegment::LineTo(x, y) => shift(x, y),
            PathSegment::QuadTo(a, b, c, d) => {
                if pair == 0 { shift(a, b) } else { shift(c, d) }
            }
            PathSegment::CubicTo(a, b, c, d, e, f) => match pair {
                0 => shift(a, b),
                1 => shift(c, d),
                _ => shift(e, f),
            },
            PathSegment::Close => {}
        }
    }
}

impl GlyphPathBuilder<'_> {
    /// A point in font units, in the canvas's local coordinates: y grows
    /// down, and skew leans the glyph by `skew_x` per unit of height.
    fn map(&self, x: f32, y: f32) -> (f32, f32) {
        let (x, y) = (x * self.scale, y * self.scale);
        (self.ox + x * self.scale_x - self.skew_x * y, self.oy - y)
    }
}

impl ttf_parser::OutlineBuilder for GlyphPathBuilder<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.map(x, y);
        self.path.move_to(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.map(x, y);
        self.path.line_to(x, y);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (x1, y1) = self.map(x1, y1);
        let (x, y) = self.map(x, y);
        self.path.quad_to(x1, y1, x, y);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (x1, y1) = self.map(x1, y1);
        let (x2, y2) = self.map(x2, y2);
        let (x, y) = self.map(x, y);
        self.path.cubic_to(x1, y1, x2, y2, x, y);
    }

    fn close(&mut self) {
        self.path.close();
    }
}

#[cfg(test)]
mod embolden_tests {
    use super::*;

    fn square(path: &mut Path2D, x0: f32, y0: f32, x1: f32, y1: f32, clockwise: bool) {
        let corners = if clockwise {
            [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
        } else {
            [(x0, y0), (x0, y1), (x1, y1), (x1, y0)]
        };
        path.move_to(corners[0].0, corners[0].1);
        for &(x, y) in &corners[1..] {
            path.line_to(x, y);
        }
        path.line_to(corners[0].0, corners[0].1);
        path.close();
    }

    fn points(path: &Path2D) -> Vec<(f32, f32)> {
        path.segments
            .iter()
            .filter_map(|segment| match *segment {
                PathSegment::MoveTo(x, y) | PathSegment::LineTo(x, y) => Some((x, y)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn grows_outer_contours_and_shrinks_holes() {
        for clockwise in [true, false] {
            let mut path = Path2D::default();
            square(&mut path, 0.0, 0.0, 10.0, 10.0, clockwise);
            square(&mut path, 3.0, 3.0, 7.0, 7.0, !clockwise);
            embolden(&mut path, 2.0);
            let moved = points(&path);
            let close = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4;
            // The outer square grows by 1 on each side, the hole shrinks by 1.
            assert!(moved[..5].iter().any(|&p| close(p, (-1.0, -1.0))), "{moved:?}");
            assert!(moved[..5].iter().any(|&p| close(p, (11.0, 11.0))), "{moved:?}");
            assert!(moved[5..].iter().any(|&p| close(p, (4.0, 4.0))), "{moved:?}");
            assert!(moved[5..].iter().any(|&p| close(p, (6.0, 6.0))), "{moved:?}");
            // The repeated closing point moves with the start.
            assert!(close(moved[0], moved[4]));
        }
    }

    #[test]
    fn blur_keeps_coverage_and_spreads_it() {
        let (width, height) = (61, 61);
        let mut mask = vec![0.0_f32; width * height];
        mask[30 * width + 30] = 1.0;
        gaussian_blur(&mut mask, width, height, 4.0);
        let total: f32 = mask.iter().sum();
        assert!((total - 1.0).abs() < 1e-3, "{total}");
        // Symmetric around the centre, highest there, and spread over ~sigma.
        assert!((mask[30 * width + 26] - mask[30 * width + 34]).abs() < 1e-4);
        assert!((mask[26 * width + 30] - mask[34 * width + 30]).abs() < 1e-4);
        assert!(mask[30 * width + 30] > mask[30 * width + 34]);
        assert!(mask[30 * width + 34] > 0.0);
        assert!(mask[30 * width + 50] < 1e-4);
    }

    #[test]
    fn bold_strength_follows_skia_fake_bold() {
        assert!((synthetic_bold_strength(9.0, 700.0, 400.0) - 9.0 / 24.0).abs() < 1e-6);
        assert!((synthetic_bold_strength(48.0, 700.0, 400.0) - 48.0 / 32.0).abs() < 1e-6);
        assert_eq!(synthetic_bold_strength(17.0, 300.0, 400.0), 0.0);
        assert!(synthetic_bold_strength(17.0, 400.0, 300.0) > 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_masks_take_skias_gamma_for_black_text() {
        assert_eq!(glyph_mask_alpha(0.0), 0.0);
        assert_eq!(glyph_mask_alpha(1.0), 1.0);
        // Half covered (128 of 255): 1 - (127/255)^(1/1.4) = 0.39.
        assert_eq!(glyph_mask_alpha(0.5), 100.0 / 255.0);
        let values: Vec<f32> = (0..=20).map(|i| glyph_mask_alpha(i as f32 / 20.0)).collect();
        assert!(values.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(values.iter().enumerate().all(|(i, &alpha)| alpha <= i as f32 / 20.0 + 1e-6));
    }

    #[test]
    fn solid_rect_spans_match_pixel_blending_at_fractional_edges() {
        let rect = Rect { left: 0.25, top: 0.4, right: 6.7, bottom: 4.8 };
        for (mode, alpha) in [(1, 0.4), (3, 0.999), (3, 1.0)] {
            let mut canvas = SoftwareCanvas::new(8, 6);
            canvas.pixels.fill(42);
            canvas.paint.color = RgbaColor { r: 0.45, g: 0.7, b: 0.2, a: alpha };
            canvas.paint.blend_mode = mode;
            let mut reference = SoftwareCanvas::new(8, 6);
            reference.pixels.fill(42);
            reference.paint.color = canvas.paint.color;
            reference.paint.blend_mode = mode;
            for y in 0..reference.height {
                let cov_y = span_coverage(y, rect.top, rect.bottom);
                for x in 0..reference.width {
                    let coverage = span_coverage(x, rect.left, rect.right) * cov_y;
                    if coverage > 0.0 {
                        reference.blend_paint_pixel(x, y, coverage);
                    }
                }
            }
            canvas.draw_rect(rect);
            assert_eq!(canvas.pixels, reference.pixels, "mode {mode}, alpha {alpha}");
        }
    }

    #[test]
    fn whole_pixel_rects_cover_their_edge_pixels_fully() {
        let mut canvas = SoftwareCanvas::new(6, 4);
        canvas.pixels.fill(0);
        canvas.paint.color = RgbaColor { r: 0.2, g: 0.4, b: 0.6, a: 1.0 };
        canvas.draw_rect(Rect { left: 0.0, top: 0.0, right: 6.0, bottom: 4.0 });
        assert!(canvas.pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
        // A half-pixel edge covers half of its pixel.
        let mut canvas = SoftwareCanvas::new(6, 4);
        canvas.pixels.fill(0);
        canvas.paint.color = RgbaColor::BLACK;
        canvas.draw_rect(Rect { left: 1.0, top: 1.0, right: 3.5, bottom: 3.0 });
        let alpha = |x: usize, y: usize| canvas.pixels[(y * 6 + x) * 4 + 3];
        assert_eq!((alpha(0, 1), alpha(1, 1), alpha(2, 2), alpha(3, 2), alpha(4, 2)), (0, 255, 255, 128, 0));
        assert_eq!((alpha(1, 0), alpha(1, 3)), (0, 0));
    }

    fn rect_path(left: f32, top: f32, right: f32, bottom: f32) -> Path2D {
        let mut path = Path2D::default();
        path.move_to(left, top);
        path.line_to(right, top);
        path.line_to(right, bottom);
        path.line_to(left, bottom);
        path.close();
        path
    }

    #[test]
    fn oval_and_difference_clips_mask_every_fill_until_restored() {
        let red = RgbaColor { r: 1.0, g: 0.0, b: 0.0, a: 1.0 };
        let full = Rect { left: 0.0, top: 0.0, right: 40.0, bottom: 40.0 };
        let mut canvas = SoftwareCanvas::new(40, 40);
        canvas.save();
        canvas.clip_oval(Rect { left: 0.0, top: 0.0, right: 40.0, bottom: 40.0 }, false);
        canvas.clip_rect(Rect { left: 15.0, top: 15.0, right: 25.0, bottom: 25.0 }, true);
        canvas.set_color(red);
        canvas.draw_rect(full);
        let px = |canvas: &SoftwareCanvas, x: usize, y: usize| canvas.pixels[(y * 40 + x) * 4 + 1];
        // Inside the oval but outside the hole: red; in the hole and the
        // corners: still white; on the oval's edge: blended.
        assert_eq!(px(&canvas, 8, 20), 0);
        assert_eq!(px(&canvas, 20, 20), 255);
        assert_eq!(px(&canvas, 1, 1), 255);
        let edge = px(&canvas, 5, 5);
        assert!(edge > 0 && edge < 255, "{edge}");
        // Paths, glyph-like fills and colors are masked too.
        canvas.draw_color(red, 3);
        assert_eq!((px(&canvas, 20, 20), px(&canvas, 1, 1)), (255, 255));
        canvas.restore();
        canvas.draw_path(&rect_path(0.0, 0.0, 40.0, 40.0));
        assert_eq!((px(&canvas, 20, 20), px(&canvas, 1, 1)), (0, 0));
    }

    #[test]
    fn rotated_rect_clips_are_not_bounding_boxes() {
        let mut canvas = SoftwareCanvas::new(40, 40);
        canvas.translate(20.0, 20.0);
        canvas.rotate(45.0);
        canvas.clip_rect(Rect { left: -10.0, top: -10.0, right: 10.0, bottom: 10.0 }, false);
        canvas.transform_reset();
        canvas.set_color(RgbaColor::BLACK);
        canvas.draw_rect(Rect { left: 0.0, top: 0.0, right: 40.0, bottom: 40.0 });
        let px = |x: usize, y: usize| canvas.pixels[(y * 40 + x) * 4];
        assert_eq!(px(20, 20), 0);
        assert_eq!(px(20, 7), 0);
        // The bounding box's corner lies outside the diamond.
        assert_eq!(px(7, 7), 255);
    }

    #[test]
    fn shadows_blur_below_the_shape_in_the_tonal_spot_color() {
        let mut canvas = SoftwareCanvas::new(60, 80);
        canvas.scale(2.0, 2.0);
        canvas.draw_shadow(&rect_path(10.0, 10.0, 20.0, 20.0), RgbaColor::BLACK, 4.0, 2.0);
        let darkening = |x: usize, y: usize| 255 - canvas.pixels[(y * 60 + x) * 4];
        // Moved down by elevation × dpr device pixels (8) and blurred: the
        // centre of the moved shape is darkest, at most the spot alpha 0.25.
        let peak = darkening(30, 38);
        assert!((50..=64).contains(&peak), "{peak}");
        assert!(darkening(30, 38) > darkening(30, 22));
        assert!(darkening(30, 52) > darkening(30, 22));
        assert_eq!(darkening(30, 78), 0);
        assert_eq!(darkening(2, 38), 0);
        // Black at a quarter alpha stays grey and translucent.
        let spot = shadow_spot_color(RgbaColor::BLACK);
        assert_eq!((spot.r, spot.g, spot.b), (0.0, 0.0, 0.0));
        assert!((spot.a - 0.25).abs() < 1e-6);
    }

    #[test]
    fn screenshot_keeps_framebuffer_dimensions_and_rgba_pixels() {
        let frame = RenderedFrame {
            width: 2,
            height: 1,
            pixels: vec![12, 34, 56, 255, 90, 123, 167, 150],
            frame_number: 2,
            draw_ops: 0,
            text_glyphs: 0,
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("frame.png");
        frame.save_png(&path).unwrap();
        let png = image::open(&path).unwrap().into_rgba8();
        assert_eq!(png.dimensions(), (2, 1));
        assert_eq!(png.into_raw(), frame.pixels);
    }

    #[test]
    fn gradient_paint_combines_canvas_and_shader_transforms_and_survives_nested_lists() {
        let mut canvas = SoftwareCanvas::new(8, 2);
        let red = RgbaColor::from_dl_argb_f32(1.0, 1.0, 0.0, 0.0);
        let blue = RgbaColor::from_dl_argb_f32(1.0, 0.0, 0.0, 1.0);
        canvas.set_gradient(Some(Gradient {
            geometry: GradientGeometry::Linear {
                start: (0.5, 0.5),
                end: (4.5, 0.5),
            },
            transform: Affine2D {
                tx: 1.0,
                ..Affine2D::IDENTITY
            },
            tile_mode: TileMode::Clamp,
            stops: vec![(0.0, red), (1.0, blue)],
        }));
        canvas.translate(1.0, 0.0);
        canvas.draw_paint();

        canvas.begin_nested_display_list(1.0).unwrap();
        canvas.clip_rect(
            Rect {
                left: 0.0,
                top: 1.0,
                right: 7.0,
                bottom: 2.0,
            },
            false,
        );
        canvas.draw_paint();
        canvas.end_nested_display_list();
        canvas.clip_rect(
            Rect {
                left: 1.0,
                top: 1.0,
                right: 2.0,
                bottom: 2.0,
            },
            false,
        );
        canvas.draw_paint();

        let frame = canvas.into_frame(1);
        assert_eq!(frame.pixel(2, 0), Some([255, 0, 0, 255]));
        assert_eq!(frame.pixel(4, 0), Some([128, 0, 128, 255]));
        assert_eq!(frame.pixel(6, 0), Some([0, 0, 255, 255]));
        assert_eq!(frame.pixel(2, 1), frame.pixel(2, 0));
        assert_eq!(frame.pixel(4, 1), Some([0, 0, 0, 255]));
    }

    #[test]
    fn radial_and_sweep_gradients_sample_tiled_angles_and_distances() {
        let stops = vec![
            (0.0, RgbaColor::BLACK),
            (1.0, RgbaColor::from_dl_argb_f32(1.0, 1.0, 1.0, 1.0)),
        ];
        let mut gradient = Gradient {
            geometry: GradientGeometry::Radial {
                center: (0.0, 0.0),
                radius: 2.0,
            },
            transform: Affine2D::IDENTITY,
            tile_mode: TileMode::Repeat,
            stops,
        };
        assert_eq!(gradient.sample(2.5, 0.0).r, 0.25);
        gradient.tile_mode = TileMode::Mirror;
        assert_eq!(gradient.sample(2.5, 0.0).r, 0.75);
        gradient.geometry = GradientGeometry::Sweep {
            center: (0.0, 0.0),
            start: 0.0,
            end: 180.0,
        };
        gradient.tile_mode = TileMode::Decal;
        assert_eq!(gradient.sample(0.0, 2.0).r, 0.5);
        assert_eq!(gradient.sample(0.0, -2.0).a, 0.0);
    }

    #[test]
    fn composites_a_clipped_layer_once_using_saved_paint_alpha() {
        let mut canvas = SoftwareCanvas::new(4, 1);
        let bounds = Rect {
            left: 0.0,
            top: 0.0,
            right: 3.0,
            bottom: 1.0,
        };
        canvas.set_color(RgbaColor::from_dl_argb_f32(0.5, 0.0, 0.0, 0.0));
        canvas.save_layer(Some(bounds), true).unwrap();
        canvas.save();
        canvas.clip_rect(
            Rect {
                right: 2.0,
                ..bounds
            },
            false,
        );
        canvas.draw_color(RgbaColor::from_dl_argb_f32(1.0, 1.0, 0.0, 0.0), 3);
        canvas.restore();
        canvas.clip_rect(Rect { left: 1.0, ..bounds }, false);
        canvas.draw_color(RgbaColor::from_dl_argb_f32(1.0, 0.0, 0.0, 1.0), 3);
        canvas.restore();
        let frame = canvas.into_frame(1);
        assert_eq!(frame.pixel(0, 0), Some([255, 128, 128, 255]));
        assert_eq!(frame.pixel(1, 0), Some([128, 128, 255, 255]));
        assert_eq!(frame.pixel(2, 0), frame.pixel(1, 0));
        assert_eq!(frame.pixel(3, 0), Some([255, 255, 255, 255]));
    }

    #[test]
    fn nested_opacity_and_clear_leave_the_parent_intact() {
        let mut canvas = SoftwareCanvas::new(2, 1);
        canvas.begin_nested_display_list(0.5).unwrap();
        canvas.draw_color(RgbaColor::BLACK, 3);
        canvas.save_layer(None, false).unwrap();
        canvas.draw_color(RgbaColor::from_dl_argb_f32(1.0, 1.0, 0.0, 0.0), 3);
        canvas.clip_rect(
            Rect {
                left: 1.0,
                top: 0.0,
                right: 2.0,
                bottom: 1.0,
            },
            false,
        );
        canvas.draw_color(RgbaColor::BLACK, 0);
        canvas.restore();
        canvas.end_nested_display_list();
        let frame = canvas.into_frame(1);
        assert_eq!(frame.pixel(0, 0), Some([255, 128, 128, 255]));
        assert_eq!(frame.pixel(1, 0), Some([128, 128, 128, 255]));
    }

    #[test]
    fn rasterizes_rect_circle_clip_and_text_glyphs() {
        let mut canvas = SoftwareCanvas::new(120, 80);
        canvas.draw_color(RgbaColor::from_dl_argb_f32(1.0, 1.0, 1.0, 1.0), 3);

        // Draw a purple header bar
        canvas.set_color(RgbaColor::from_dl_argb_f32(1.0, 0.4, 0.2, 0.8));
        canvas.draw_rect(Rect {
            left: 0.0,
            top: 0.0,
            right: 120.0,
            bottom: 24.0,
        });

        // Draw a clipped circle
        canvas.save();
        canvas.clip_rect(
            Rect {
                left: 60.0,
                top: 30.0,
                right: 110.0,
                bottom: 75.0,
            },
            false,
        );
        canvas.set_color(RgbaColor::from_dl_argb_f32(1.0, 0.1, 0.7, 0.3));
        canvas.draw_circle(85.0, 52.0, 16.0);
        canvas.restore();

        // Draw a real glyph ('0') using the embedded Ubuntu font
        let catalog = crate::simulator_fonts::discover();
        let font = &catalog[0];
        let glyph_id = font
            .with_face(&BTreeMap::new(), |face| face.glyph_index('0').map(|g| g.0))
            .unwrap()
            .unwrap();
        canvas.set_color(RgbaColor::BLACK);
        canvas.draw_glyph(font, &BTreeMap::new(), GlyphStyle::default(), 32.0, glyph_id, 14.0, 62.0);

        let frame = canvas.into_frame(1);
        assert_eq!(frame.pixel(10, 10).unwrap(), [102, 51, 204, 255]);
        assert_eq!(frame.pixel(85, 52).unwrap(), [26, 179, 77, 255]);
        assert_eq!(frame.pixel(2, 75).unwrap(), [255, 255, 255, 255]);
        assert_eq!(frame.text_glyphs, 1);
        // Verify dark pixels were rendered in the glyph bounding box
        let mut dark = 0;
        for y in 34..66 {
            for x in 12..36 {
                let px = frame.pixel(x, y).unwrap();
                if px[0] < 128 && px[1] < 128 && px[2] < 128 {
                    dark += 1;
                }
            }
        }
        assert!(dark > 20, "expected rendered glyph pixels, got {dark}");
    }
}
