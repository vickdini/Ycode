//! The device drawn around the preview screen: the body, side buttons,
//! cutouts, and the system UI overlay, rasterized with vector shapes from
//! each profile's [`DeviceHardware`](crate::simulator_device::DeviceHardware).
//! The preview window shows the result as a texture over the app's frame, and
//! `simulate --screenshot-with-frame` composes it with the final frame into a
//! PNG, so both draw the same pixels. Ycode draws its own approximate device
//! shapes; it uses no device artwork.

use crate::{
    simulator_canvas::RenderedFrame,
    simulator_device::{ButtonEdge, DeviceOrientation, DeviceProfile, FrontCamera, IDIOM_PAD, ScreenCutout},
};
use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use tiny_skia::{FillRule, Mask, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

/// Room around the body for the buttons, in points.
const MARGIN: f32 = 4.0;
/// How far a button stands out from the body, in points.
const BUTTON_RISE: f32 = 3.0;
/// The width of the metal band around the front glass, in points.
const RIM: f32 = 3.0;

type Rgba = [u8; 4];
const FRONT: Rgba = [9, 9, 11, 255];
const RIM_COLOR: Rgba = [62, 62, 68, 255];
const RIM_HIGHLIGHT: Rgba = [150, 150, 158, 160];
const EDGE: Rgba = [18, 18, 20, 255];
const BUTTON_COLOR: Rgba = [70, 70, 77, 255];
const BUTTON_HIGHLIGHT: Rgba = [140, 140, 148, 200];

/// Window or image scaling for the preview, as in the reference simulator's
/// Window menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowScale {
    /// Fit the device in the window.
    Fit,
    /// About the device's real size on the host display.
    PhysicalSize,
    /// One device point per host logical pixel.
    PointAccurate,
    /// One device pixel per host physical pixel.
    PixelAccurate,
    /// A fixed number of window points per device point.
    Zoom(f32),
}

impl WindowScale {
    /// Window points per device point, or `None` to fit the window.
    /// `pixels_per_point` is the host's physical pixels per window point and
    /// `host_dpi` its window points per inch.
    pub fn factor(self, profile: DeviceProfile, pixels_per_point: f32, host_dpi: f32) -> Option<f32> {
        let scale = profile.display_scale() as f32;
        match self {
            Self::Fit => None,
            Self::PhysicalSize => {
                let points_per_inch = profile.hardware().pixels_per_inch as f32 / scale;
                Some(host_dpi / points_per_inch)
            }
            Self::PointAccurate => Some(1.0),
            Self::PixelAccurate => Some(scale / pixels_per_point.max(0.25)),
            Self::Zoom(factor) => Some(factor),
        }
    }
}

/// Window points per inch on the host. Windows and Linux define a logical
/// pixel as 1/96 inch; macOS points are closer to 1/110 inch on current
/// displays. `YCODE_HOST_DPI` overrides it for a calibrated physical size.
pub fn host_dpi() -> f32 {
    std::env::var("YCODE_HOST_DPI")
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|value| *value >= 30.0 && *value <= 600.0)
        .unwrap_or(if cfg!(target_os = "macos") { 110.0 } else { 96.0 })
}

/// The largest factor that fits `size` in `available`.
pub fn fit_factor(size: Vec2, available: Vec2) -> f32 {
    (available.x / size.x).min(available.y / size.y).max(0.05)
}

/// Where the device and its screen sit in the preview, in device points, for
/// one orientation. Landscape turns the device so its top is on the left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameLayout {
    pub profile: DeviceProfile,
    pub orientation: DeviceOrientation,
    /// Whether the drawing includes the device body, or only the screen.
    pub bezel: bool,
    /// The whole drawing, buttons included.
    pub size: Vec2,
    /// The screen within the drawing.
    pub screen: Rect,
}

impl FrameLayout {
    pub fn new(profile: DeviceProfile, orientation: DeviceOrientation, bezel: bool) -> Self {
        let canvas = portrait_canvas(profile, bezel);
        let screen = portrait_screen(profile, bezel);
        let (size, screen) = match orientation {
            DeviceOrientation::Portrait => (canvas, screen),
            DeviceOrientation::Landscape => (vec2(canvas.y, canvas.x), rotate_rect(screen, canvas.x)),
        };
        Self {
            profile,
            orientation,
            bezel,
            size,
            screen,
        }
    }

    /// The device body in portrait drawing points.
    fn portrait_body(&self) -> Rect {
        let canvas = portrait_canvas(self.profile, self.bezel);
        Rect::from_min_max(pos2(MARGIN, MARGIN), (canvas - vec2(MARGIN, MARGIN)).to_pos2())
    }

    /// Maps portrait drawing points to this layout's points.
    pub fn rotation(&self) -> Transform {
        match self.orientation {
            DeviceOrientation::Portrait => Transform::identity(),
            DeviceOrientation::Landscape => {
                let width = portrait_canvas(self.profile, self.bezel).x;
                Transform::from_row(0.0, -1.0, 1.0, 0.0, 0.0, width)
            }
        }
    }

    /// The screen's rectangle when the whole drawing fills `canvas`.
    pub fn screen_in(&self, canvas: Rect) -> Rect {
        let k = canvas.width() / self.size.x;
        Rect::from_min_max(
            canvas.min + self.screen.min.to_vec2() * k,
            canvas.min + self.screen.max.to_vec2() * k,
        )
    }

    /// The app's logical point under `pos` when the drawing fills `canvas`,
    /// or `None` over the bezel or outside the device.
    #[cfg(test)]
    pub fn canvas_point_to_logical(&self, canvas: Rect, pos: Pos2) -> Option<(f64, f64)> {
        let screen = self.screen_in(canvas);
        if !screen.contains(pos) {
            return None;
        }
        let [width, height] = self.orientation.logical_size(self.profile);
        let x = f64::from((pos.x - screen.min.x) / screen.width()) * width;
        let y = f64::from((pos.y - screen.min.y) / screen.height()) * height;
        Some((x.clamp(0.0, width), y.clamp(0.0, height)))
    }
}

fn portrait_canvas(profile: DeviceProfile, bezel: bool) -> Vec2 {
    let [width, height] = profile.logical_size().map(|value| value as f32);
    if !bezel {
        return vec2(width, height);
    }
    let [top, left, bottom, right] = profile.hardware().bezel.map(|value| value as f32);
    vec2(width + left + right + 2.0 * MARGIN, height + top + bottom + 2.0 * MARGIN)
}

fn portrait_screen(profile: DeviceProfile, bezel: bool) -> Rect {
    let [width, height] = profile.logical_size().map(|value| value as f32);
    let origin = if bezel {
        let [top, left, ..] = profile.hardware().bezel.map(|value| value as f32);
        pos2(MARGIN + left, MARGIN + top)
    } else {
        Pos2::ZERO
    };
    Rect::from_min_size(origin, vec2(width, height))
}

/// Turns a portrait rectangle so the device's top goes to the left.
fn rotate_rect(rect: Rect, portrait_width: f32) -> Rect {
    Rect::from_min_max(
        pos2(rect.min.y, portrait_width - rect.max.x),
        pos2(rect.max.y, portrait_width - rect.min.x),
    )
}

/// A cutout's shape in portrait screen points.
pub fn cutout_rect(profile: DeviceProfile) -> Option<Rect> {
    let width = profile.logical_size()[0] as f32;
    match profile.hardware().cutout {
        ScreenCutout::None => None,
        ScreenCutout::Notch { width: w, height: h } => Some(Rect::from_min_size(
            pos2((width - w as f32) / 2.0, 0.0),
            vec2(w as f32, h as f32),
        )),
        ScreenCutout::DynamicIsland { width: w, height: h, top } => Some(Rect::from_min_size(
            pos2((width - w as f32) / 2.0, top as f32),
            vec2(w as f32, h as f32),
        )),
    }
}

/// Options for [`render_layer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerStyle {
    /// Draw the status bar and home indicator.
    pub system_ui: bool,
    /// Without a bezel, the color painted outside the screen's rounded
    /// corners: the window background. Transparent leaves them empty.
    pub background: Rgba,
    /// Light status bar content, for the dark home screen wallpaper.
    pub light_content: bool,
}

/// Rasterizes everything drawn over the app's frame: the device body and
/// buttons, the screen's rounded corners, the cutout, and the system UI.
/// The screen area stays transparent. `px_per_pt` is image pixels per device
/// point.
pub fn render_layer(layout: &FrameLayout, px_per_pt: f32, style: &LayerStyle) -> Option<Pixmap> {
    let width = (layout.size.x * px_per_pt).round().max(1.0) as u32;
    let height = (layout.size.y * px_per_pt).round().max(1.0) as u32;
    let mut pixmap = Pixmap::new(width, height)?;
    let device = layout.rotation().post_scale(px_per_pt, px_per_pt);
    let hardware = layout.profile.hardware();
    let screen = portrait_screen(layout.profile, layout.bezel);
    let screen_radius = hardware.screen_corner_radius as f32;
    if layout.bezel {
        draw_body(&mut pixmap, layout, device);
    } else if style.background[3] > 0 && screen_radius > 0.0 {
        let mut corners = PathBuilder::new();
        corners.push_rect(to_skia(screen)?);
        push_round_rect(&mut corners, screen, screen_radius);
        fill(&mut pixmap, &corners.finish()?, style.background, FillRule::EvenOdd, device);
    }
    if let Some(cutout) = cutout_rect(layout.profile) {
        let cutout = cutout.translate(screen.min.to_vec2());
        let path = match hardware.cutout {
            ScreenCutout::Notch { .. } => notch_path(cutout),
            _ => round_rect_path(cutout, cutout.height() / 2.0),
        }?;
        fill(&mut pixmap, &path, [0, 0, 0, 255], FillRule::Winding, device);
    }
    if style.system_ui {
        let overlay = Transform::from_translate(layout.screen.min.x, layout.screen.min.y)
            .post_scale(px_per_pt, px_per_pt);
        SystemOverlay::layout(layout.profile, layout.orientation).paint(
            &mut pixmap,
            overlay,
            layout.profile,
            style.light_content,
        );
    }
    Some(pixmap)
}

fn draw_body(pixmap: &mut Pixmap, layout: &FrameLayout, device: Transform) -> Option<()> {
    let hardware = layout.profile.hardware();
    let body = layout.portrait_body();
    let screen = portrait_screen(layout.profile, true);
    let radius = hardware.body_corner_radius as f32;
    // Buttons first; the body covers their inner edge.
    for button in hardware.buttons {
        let (start, length) = (button.start as f32, button.length as f32);
        let rect = match button.edge {
            ButtonEdge::Left => Rect::from_min_max(
                pos2(body.min.x - BUTTON_RISE, body.min.y + start),
                pos2(body.min.x + 2.0, body.min.y + start + length),
            ),
            ButtonEdge::Right => Rect::from_min_max(
                pos2(body.max.x - 2.0, body.min.y + start),
                pos2(body.max.x + BUTTON_RISE, body.min.y + start + length),
            ),
            ButtonEdge::Top => Rect::from_min_max(
                pos2(body.min.x + start, body.min.y - BUTTON_RISE),
                pos2(body.min.x + start + length, body.min.y + 2.0),
            ),
        };
        let path = round_rect_path(rect, 1.6)?;
        fill(pixmap, &path, BUTTON_COLOR, FillRule::Winding, device);
        stroke(pixmap, &round_rect_path(rect.shrink(0.5), 1.2)?, BUTTON_HIGHLIGHT, 0.6, device);
    }
    // The metal band, its polished outer edge, and a dark outline.
    let glass = body.shrink(RIM);
    let mut rim = PathBuilder::new();
    push_round_rect(&mut rim, body, radius);
    push_round_rect(&mut rim, glass, radius - RIM);
    fill(pixmap, &rim.finish()?, RIM_COLOR, FillRule::EvenOdd, device);
    stroke(pixmap, &round_rect_path(body.shrink(1.0), radius - 1.0)?, RIM_HIGHLIGHT, 0.9, device);
    stroke(pixmap, &round_rect_path(body.shrink(0.25), radius - 0.25)?, EDGE, 0.5, device);
    // The front glass, with the screen left open.
    let mut front = PathBuilder::new();
    push_round_rect(&mut front, glass, radius - RIM);
    push_round_rect(&mut front, screen, hardware.screen_corner_radius as f32);
    fill(pixmap, &front.finish()?, FRONT, FillRule::EvenOdd, device);
    stroke(pixmap, &round_rect_path(glass.shrink(0.4), radius - RIM - 0.4)?, [255, 255, 255, 22], 0.8, device);
    let [top, _, bottom, right] = hardware.bezel.map(|value| value as f32);
    let center_x = body.center().x;
    let slot_y = body.min.y + top * 0.5;
    if hardware.earpiece {
        let slot = Rect::from_center_size(pos2(center_x, slot_y), vec2(58.0, 6.0));
        fill(pixmap, &round_rect_path(slot, 3.0)?, [30, 30, 34, 255], FillRule::Winding, device);
        stroke(pixmap, &round_rect_path(slot, 3.0)?, [52, 52, 58, 255], 0.6, device);
    }
    let camera = match hardware.camera {
        FrontCamera::Hidden => None,
        FrontCamera::Top if hardware.earpiece => Some((pos2(center_x - 52.0, slot_y), 4.5)),
        FrontCamera::Top => Some((pos2(center_x, slot_y), 3.5)),
        FrontCamera::Right => Some((pos2(body.max.x - right * 0.5, body.center().y), 3.5)),
    };
    if let Some((center, radius)) = camera {
        fill(pixmap, &PathBuilder::from_circle(center.x, center.y, radius)?, [22, 22, 26, 255], FillRule::Winding, device);
        fill(
            pixmap,
            &PathBuilder::from_circle(center.x, center.y, radius * 0.5)?,
            [34, 44, 66, 255],
            FillRule::Winding,
            device,
        );
    }
    if let Some(diameter) = hardware.home_button {
        let radius = diameter as f32 / 2.0;
        let center = pos2(center_x, body.max.y - bottom * 0.5);
        let circle = PathBuilder::from_circle(center.x, center.y, radius)?;
        fill(pixmap, &circle, [14, 14, 16, 255], FillRule::Winding, device);
        stroke(pixmap, &circle, [64, 64, 70, 255], 1.6, device);
    }
    Some(())
}

/// A notch hanging from the top of `rect`, flaring into the screen edge.
fn notch_path(rect: Rect) -> Option<Path> {
    let (flare, radius) = (6.0, 20.0_f32.min(rect.height() / 2.0));
    let mut path = PathBuilder::new();
    path.move_to(rect.min.x - flare, rect.min.y - 1.0);
    path.line_to(rect.min.x - flare, rect.min.y);
    path.quad_to(rect.min.x, rect.min.y, rect.min.x, rect.min.y + flare);
    path.line_to(rect.min.x, rect.max.y - radius);
    path.quad_to(rect.min.x, rect.max.y, rect.min.x + radius, rect.max.y);
    path.line_to(rect.max.x - radius, rect.max.y);
    path.quad_to(rect.max.x, rect.max.y, rect.max.x, rect.max.y - radius);
    path.line_to(rect.max.x, rect.min.y + flare);
    path.quad_to(rect.max.x, rect.min.y, rect.max.x + flare, rect.min.y);
    path.line_to(rect.max.x + flare, rect.min.y - 1.0);
    path.close();
    path.finish()
}

fn to_skia(rect: Rect) -> Option<tiny_skia::Rect> {
    tiny_skia::Rect::from_ltrb(rect.min.x, rect.min.y, rect.max.x, rect.max.y)
}

/// Adds a rounded rectangle with circular corners.
fn push_round_rect(path: &mut PathBuilder, rect: Rect, radius: f32) {
    let r = radius.clamp(0.0, rect.width().min(rect.height()) / 2.0);
    // Control point distance for a quarter circle.
    let c = r * (1.0 - 0.552_284_8);
    let (l, t, rr, b) = (rect.min.x, rect.min.y, rect.max.x, rect.max.y);
    path.move_to(l + r, t);
    path.line_to(rr - r, t);
    path.cubic_to(rr - c, t, rr, t + c, rr, t + r);
    path.line_to(rr, b - r);
    path.cubic_to(rr, b - c, rr - c, b, rr - r, b);
    path.line_to(l + r, b);
    path.cubic_to(l + c, b, l, b - c, l, b - r);
    path.line_to(l, t + r);
    path.cubic_to(l, t + c, l + c, t, l + r, t);
    path.close();
}

pub(crate) fn round_rect_path(rect: Rect, radius: f32) -> Option<Path> {
    let mut path = PathBuilder::new();
    push_round_rect(&mut path, rect, radius);
    path.finish()
}

fn paint(color: Rgba) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    paint.anti_alias = true;
    paint
}

pub(crate) fn fill(pixmap: &mut Pixmap, path: &Path, color: Rgba, rule: FillRule, transform: Transform) {
    pixmap.fill_path(path, &paint(color), rule, transform, None);
}

fn stroke(pixmap: &mut Pixmap, path: &Path, color: Rgba, width: f32, transform: Transform) {
    let stroke = Stroke {
        width,
        ..Stroke::default()
    };
    pixmap.stroke_path(path, &paint(color), &stroke, transform, None);
}

/// How [`fill_text`] places text horizontally.
#[derive(Clone, Copy)]
pub(crate) enum TextAlign {
    Left,
    Center,
}

/// Fills `text` in the preview's UI font, vertically centered on
/// `anchor.y` by its cap height, slightly emboldened like the status bar.
pub(crate) fn fill_text(
    pixmap: &mut Pixmap,
    text: &str,
    anchor: Pos2,
    align: TextAlign,
    size: f32,
    color: Rgba,
    transform: Transform,
) -> Option<()> {
    struct Outline<'a>(&'a mut PathBuilder, f32, f32, f32);
    impl ttf_parser::OutlineBuilder for Outline<'_> {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.move_to(self.1 + x * self.3, self.2 - y * self.3);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.line_to(self.1 + x * self.3, self.2 - y * self.3);
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            let Self(path, ox, oy, k) = self;
            path.quad_to(*ox + x1 * *k, *oy - y1 * *k, *ox + x * *k, *oy - y * *k);
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            let Self(path, ox, oy, k) = self;
            path.cubic_to(
                *ox + x1 * *k,
                *oy - y1 * *k,
                *ox + x2 * *k,
                *oy - y2 * *k,
                *ox + x * *k,
                *oy - y * *k,
            );
        }
        fn close(&mut self) {
            self.0.close();
        }
    }
    let face = ttf_parser::Face::parse(epaint_default_fonts::UBUNTU_LIGHT, 0).ok()?;
    let k = size / f32::from(face.units_per_em());
    let glyphs: Vec<_> = text.chars().filter_map(|ch| face.glyph_index(ch)).collect();
    let advance: f32 = glyphs
        .iter()
        .map(|glyph| f32::from(face.glyph_hor_advance(*glyph).unwrap_or(0)) * k)
        .sum();
    let cap_height = f32::from(face.capital_height().unwrap_or(face.ascender())) * k;
    let mut x = match align {
        TextAlign::Left => anchor.x,
        TextAlign::Center => anchor.x - advance / 2.0,
    };
    let baseline = anchor.y + cap_height / 2.0;
    let mut path = PathBuilder::new();
    for glyph in glyphs {
        face.outline_glyph(glyph, &mut Outline(&mut path, x, baseline, k));
        x += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * k;
    }
    let path = path.finish()?;
    fill(pixmap, &path, color, FillRule::Winding, transform);
    stroke(pixmap, &path, color, size * 0.07, transform);
    Some(())
}

/// Where the preview draws the system UI over the app, in logical points.
#[derive(Debug, PartialEq)]
pub struct SystemOverlay {
    pub status_bar: Option<Rect>,
    /// The Dynamic Island, which sits at the top in portrait and on the left
    /// in landscape (the device rotated with its top to the left). The
    /// device layer draws it with the other cutouts.
    pub island: Option<Rect>,
    pub home_indicator: Option<Rect>,
}

impl SystemOverlay {
    pub fn layout(profile: DeviceProfile, orientation: DeviceOrientation) -> Self {
        let [width, height] = orientation.logical_size(profile).map(|value| value as f32);
        let bar = profile.status_bar_height(orientation) as f32;
        let status_bar = (bar > 0.0).then(|| Rect::from_min_size(Pos2::ZERO, vec2(width, bar)));
        let island = cutout_rect(profile)
            .filter(|_| profile.has_dynamic_island())
            .map(|rect| match orientation {
                DeviceOrientation::Portrait => rect,
                DeviceOrientation::Landscape => rotate_rect(rect, height),
            });
        // An approximation of the home indicator: 5 points tall, 8 points
        // above the bottom edge, and wider in landscape and on iPad.
        let home_indicator = profile.has_home_indicator().then(|| {
            let length = if profile.idiom() == IDIOM_PAD {
                315.0
            } else if orientation == DeviceOrientation::Landscape {
                214.0
            } else {
                134.0
            };
            Rect::from_center_size(pos2(width / 2.0, height - 10.5), vec2(length, 5.0))
        });
        Self {
            status_bar,
            island,
            home_indicator,
        }
    }

    /// Paints the status bar and home indicator; `transform` maps logical
    /// points to image pixels.
    fn paint(&self, pixmap: &mut Pixmap, transform: Transform, profile: DeviceProfile, light: bool) {
        // Dark content, the default style on the light appearance Ycode
        // reports, or light content over the home screen.
        let shade = if light { 255 } else { 10 };
        let ink: Rgba = [shade, shade, shade.saturating_add(2), 255];
        let faint: Rgba = [shade, shade, shade.saturating_add(2), 115];
        if let Some(bar) = self.status_bar {
            let center_y = self.island.map_or(bar.height() / 2.0, |island| island.center().y);
            let pad = profile.idiom() == IDIOM_PAD;
            // The time and indicators sit in the "ears" beside the island or
            // notch, centered on a home-button iPhone, and at the edges of an
            // iPad's status bar.
            let cutout_half = cutout_rect(profile).map_or(63.0, |rect| rect.width() / 2.0);
            let notched = bar.height() > 40.0;
            let font = (bar.height() * 0.6).min(17.0);
            let (time_pos, time_align, right_edge) = if pad {
                (pos2(20.0, center_y), TextAlign::Left, bar.width() - 20.0)
            } else if notched {
                let ear = (bar.width() / 2.0 - cutout_half) / 2.0;
                (pos2(ear, center_y), TextAlign::Center, bar.width() - ear + 36.0)
            } else {
                (pos2(bar.width() / 2.0, center_y), TextAlign::Center, bar.width() - 6.0)
            };
            fill_text(pixmap, "9:41", time_pos, time_align, font, ink, transform);
            let scale = font / 17.0;
            // Battery: a rounded outline with a full charge and a nub.
            let battery = Rect::from_min_size(
                pos2(right_edge - 27.0 * scale, center_y - 6.5 * scale),
                vec2(25.0 * scale, 13.0 * scale),
            );
            if let Some(path) = round_rect_path(battery.shrink(scale / 2.0), 3.5 * scale) {
                stroke(pixmap, &path, faint, scale, transform);
            }
            if let Some(path) = round_rect_path(battery.shrink(2.0 * scale), 2.5 * scale) {
                fill(pixmap, &path, ink, FillRule::Winding, transform);
            }
            let nub = Rect::from_min_size(
                pos2(battery.max.x + scale, center_y - 2.0 * scale),
                vec2(1.5 * scale, 4.0 * scale),
            );
            if let Some(path) = round_rect_path(nub, 0.75 * scale) {
                fill(pixmap, &path, faint, FillRule::Winding, transform);
            }
            // Wi-Fi: three arcs above a dot, opening upward.
            let wifi = pos2(battery.min.x - 13.0 * scale, center_y + 5.0 * scale);
            if let Some(path) = PathBuilder::from_circle(wifi.x, wifi.y, 1.6 * scale) {
                fill(pixmap, &path, ink, FillRule::Winding, transform);
            }
            for ring in 1..=3 {
                let radius = (1.6 + 3.3 * ring as f32) * scale;
                let mut arc = PathBuilder::new();
                for step in 0..=12 {
                    let angle = std::f32::consts::PI * (1.25 + 0.5 * step as f32 / 12.0);
                    let point = wifi + Vec2::angled(angle) * radius;
                    if step == 0 {
                        arc.move_to(point.x, point.y);
                    } else {
                        arc.line_to(point.x, point.y);
                    }
                }
                if let Some(path) = arc.finish() {
                    stroke(pixmap, &path, ink, 2.0 * scale, transform);
                }
            }
            // Cellular signal: four bars of increasing height. iPads show
            // only Wi-Fi.
            if !pad {
                for bar_index in 0..4 {
                    let bar_height = (4.0 + 2.6 * bar_index as f32) * scale;
                    let x = wifi.x - 30.0 * scale + 4.8 * scale * bar_index as f32;
                    let rect = Rect::from_min_max(
                        pos2(x, center_y + 5.5 * scale - bar_height),
                        pos2(x + 3.2 * scale, center_y + 5.5 * scale),
                    );
                    if let Some(path) = round_rect_path(rect, scale) {
                        fill(pixmap, &path, ink, FillRule::Winding, transform);
                    }
                }
            }
        }
        if let Some(indicator) = self.home_indicator
            && let Some(path) = round_rect_path(indicator, indicator.height() / 2.0)
        {
            fill(pixmap, &path, ink, FillRule::Winding, transform);
        }
    }
}

/// The app's frame inside the device, as the preview shows it, at the
/// frame's own resolution. Pixels outside the device are transparent.
pub fn compose(
    frame: &RenderedFrame,
    profile: DeviceProfile,
    bezel: bool,
    system_ui: bool,
) -> Result<RenderedFrame, String> {
    compose_styled(frame, profile, bezel, system_ui, false)
}

/// [`compose`] with light status bar content when `light_content` is set.
pub fn compose_styled(
    frame: &RenderedFrame,
    profile: DeviceProfile,
    bezel: bool,
    system_ui: bool,
    light_content: bool,
) -> Result<RenderedFrame, String> {
    let failed = || "Could not compose the device frame.".to_owned();
    let orientation = DeviceOrientation::from_frame(frame);
    let layout = FrameLayout::new(profile, orientation, bezel);
    let px_per_pt = (f64::from(frame.width) / orientation.logical_size(profile)[0]) as f32;
    let style = LayerStyle {
        system_ui,
        background: [0; 4],
        light_content,
    };
    let layer = render_layer(&layout, px_per_pt, &style).ok_or_else(failed)?;
    let mut canvas = Pixmap::new(layer.width(), layer.height()).ok_or_else(failed)?;
    let mut app = Pixmap::new(frame.width, frame.height).ok_or_else(failed)?;
    for (out, pixel) in app.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(frame.pixels.as_chunks::<4>().0) {
        let alpha = u16::from(pixel[3]);
        for channel in 0..3 {
            out[channel] = ((u16::from(pixel[channel]) * alpha + 127) / 255) as u8;
        }
        out[3] = pixel[3];
    }
    // Clip the frame to the screen's rounded corners.
    let mut mask = Mask::new(layer.width(), layer.height()).ok_or_else(failed)?;
    let screen = portrait_screen(profile, bezel);
    let screen_path =
        round_rect_path(screen, profile.hardware().screen_corner_radius as f32).ok_or_else(failed)?;
    mask.fill_path(
        &screen_path,
        FillRule::Winding,
        true,
        layout.rotation().post_scale(px_per_pt, px_per_pt),
    );
    canvas.draw_pixmap(
        (layout.screen.min.x * px_per_pt).round() as i32,
        (layout.screen.min.y * px_per_pt).round() as i32,
        app.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        Some(&mask),
    );
    canvas.draw_pixmap(0, 0, layer.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    let pixels = canvas
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    Ok(RenderedFrame {
        width: canvas.width(),
        height: canvas.height(),
        pixels,
        frame_number: frame.frame_number,
        draw_ops: frame.draw_ops,
        text_glyphs: frame.text_glyphs,
    })
}

/// Whether an environment switch such as `YCODE_PREVIEW_BEZEL` is on; it is
/// on unless set to `off`, `0`, or `false`.
pub fn env_switch(name: &str) -> bool {
    std::env::var(name).map_or(true, |value| !matches!(value.as_str(), "off" | "0" | "false"))
}

/// [`compose`] for `YCODE_DEVICE_PROFILE`, with the bezel unless
/// `YCODE_PREVIEW_BEZEL=off` and the status bar unless
/// `YCODE_PREVIEW_STATUS_BAR=off`, as the preview window starts.
pub fn compose_from_env(frame: &RenderedFrame) -> Result<RenderedFrame, String> {
    compose(
        frame,
        DeviceProfile::from_env()?,
        env_switch("YCODE_PREVIEW_BEZEL"),
        env_switch("YCODE_PREVIEW_STATUS_BAR"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeviceOrientation::{Landscape, Portrait};

    const ORIENTATIONS: [DeviceOrientation; 2] = [Portrait, Landscape];

    #[test]
    fn screens_and_cutouts_fit_inside_the_device() {
        for profile in DeviceProfile::ALL {
            let hardware = profile.hardware();
            let [width, height] = profile.logical_size().map(|value| value as f32);
            assert!(hardware.screen_corner_radius >= 0.0, "{profile:?}");
            assert!(
                (hardware.screen_corner_radius as f32) < width.min(height) / 4.0,
                "{profile:?}"
            );
            // The body's corners are at least as round as the screen's.
            assert!(hardware.body_corner_radius >= hardware.screen_corner_radius, "{profile:?}");
            assert!(hardware.bezel.iter().all(|&bezel| bezel > 0.0), "{profile:?}");
            if let Some(cutout) = cutout_rect(profile) {
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
                assert!(screen.contains_rect(cutout), "{profile:?}");
                // The cutout stays inside the top safe-area inset.
                let top = profile.safe_area_insets(Portrait)[0] as f32;
                assert!(cutout.max.y <= top, "{profile:?}");
                assert!((cutout.center().x - width / 2.0).abs() < 0.001);
            }
            if let Some(diameter) = hardware.home_button {
                assert!(diameter < hardware.bezel[2], "{profile:?}");
            }
            for orientation in ORIENTATIONS {
                for bezel in [true, false] {
                    let layout = FrameLayout::new(profile, orientation, bezel);
                    let [logical_width, logical_height] = orientation.logical_size(profile);
                    assert_eq!(layout.screen.width(), logical_width as f32);
                    assert_eq!(layout.screen.height(), logical_height as f32);
                    let canvas = Rect::from_min_size(Pos2::ZERO, layout.size);
                    assert!(canvas.contains_rect(layout.screen), "{profile:?}");
                    if bezel {
                        // Buttons stay inside the drawing.
                        let body = layout.portrait_body();
                        for button in hardware.buttons {
                            let along = match button.edge {
                                ButtonEdge::Top => body.width(),
                                _ => body.height(),
                            };
                            let end = (button.start + button.length) as f32;
                            assert!(button.start > 0.0 && end < along, "{profile:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn devices_have_their_cutout_or_home_button() {
        use ScreenCutout::{DynamicIsland, None as NoCutout, Notch};
        let kind = |profile: DeviceProfile| match profile.hardware().cutout {
            NoCutout => "none",
            Notch { .. } => "notch",
            DynamicIsland { .. } => "island",
        };
        assert_eq!(kind(DeviceProfile::StandardPhone), "notch");
        assert_eq!(kind(DeviceProfile::Iphone16e), "notch");
        assert_eq!(kind(DeviceProfile::Iphone16Pro), "island");
        assert_eq!(kind(DeviceProfile::IpadPro11M4), "none");
        for profile in DeviceProfile::ALL {
            // Dynamic Island iPhones have the 54-point status bar beside it.
            let island_status_bar =
                profile.idiom() == crate::simulator_device::IDIOM_PHONE && profile.status_bar_height(Portrait) == 54.0;
            assert_eq!(kind(profile) == "island", island_status_bar, "{profile:?}");
            assert_eq!(
                profile.hardware().home_button.is_some(),
                !profile.has_home_indicator(),
                "{profile:?}"
            );
        }
        assert_eq!(DeviceProfile::Iphone16Pro.hardware().screen_corner_radius, 62.0);
        assert_eq!(DeviceProfile::IphoneSe.hardware().screen_corner_radius, 0.0);
    }

    #[test]
    fn landscape_turns_the_device_top_to_the_left() {
        let profile = DeviceProfile::Iphone16Pro;
        let portrait = FrameLayout::new(profile, Portrait, true);
        let landscape = FrameLayout::new(profile, Landscape, true);
        assert_eq!(landscape.size, vec2(portrait.size.y, portrait.size.x));
        // The top bezel becomes the left one, and the right side (with the
        // side button) the top.
        assert_eq!(landscape.screen.min.x, portrait.screen.min.y);
        assert_eq!(landscape.screen.min.y, portrait.size.x - portrait.screen.max.x);
        let mut top_center = tiny_skia::Point::from_xy(portrait.size.x / 2.0, 0.0);
        landscape.rotation().map_point(&mut top_center);
        assert_eq!((top_center.x, top_center.y), (0.0, portrait.size.x / 2.0));
        let overlay = SystemOverlay::layout(profile, Landscape);
        assert!(overlay.island.unwrap().center().x < 62.0);
    }

    #[test]
    fn maps_pointer_positions_through_the_bezel_scale_and_rotation() {
        for profile in [DeviceProfile::StandardPhone, DeviceProfile::IphoneSe, DeviceProfile::IpadPro11M4] {
            for orientation in ORIENTATIONS {
                for bezel in [true, false] {
                    let layout = FrameLayout::new(profile, orientation, bezel);
                    let [width, height] = orientation.logical_size(profile);
                    for factor in [0.5_f32, 0.75, 1.0, 2.0] {
                        let canvas = Rect::from_min_size(pos2(30.0, 50.0), layout.size * factor);
                        let screen = layout.screen_in(canvas);
                        let center = layout.canvas_point_to_logical(canvas, screen.center()).unwrap();
                        assert!((center.0 - width / 2.0).abs() < 0.01 && (center.1 - height / 2.0).abs() < 0.01);
                        let corner = layout.canvas_point_to_logical(canvas, screen.min).unwrap();
                        assert_eq!(corner, (0.0, 0.0));
                        let quarter = screen.min + screen.size() * 0.25;
                        let (x, y) = layout.canvas_point_to_logical(canvas, quarter).unwrap();
                        assert!((x - width / 4.0).abs() < 0.01 && (y - height / 4.0).abs() < 0.01);
                        if bezel {
                            // Taps on the bezel miss the screen.
                            let on_bezel = pos2(canvas.min.x + 2.0 * factor + 4.0, screen.center().y);
                            assert_eq!(layout.canvas_point_to_logical(canvas, on_bezel), None);
                            let above = pos2(screen.center().x, screen.min.y - 1.0);
                            assert_eq!(layout.canvas_point_to_logical(canvas, above), None);
                        } else {
                            assert_eq!(screen, canvas);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn scale_modes_size_the_device() {
        let phone = DeviceProfile::Iphone16Pro;
        assert_eq!(WindowScale::PointAccurate.factor(phone, 2.0, 96.0), Some(1.0));
        // One device pixel per host pixel: 3 device pixels per point on a
        // 2× host is 1.5 window points per device point.
        assert_eq!(WindowScale::PixelAccurate.factor(phone, 2.0, 96.0), Some(1.5));
        assert_eq!(WindowScale::PixelAccurate.factor(DeviceProfile::IphoneSe, 1.0, 96.0), Some(2.0));
        // 460 ppi at 3× is 153.3 points per inch, so the 402-point screen is
        // about 2.62 inches wide, or 252 window points at 96 per inch.
        let physical = WindowScale::PhysicalSize.factor(phone, 1.0, 96.0).unwrap();
        assert!((402.0 * physical - 251.7).abs() < 0.5);
        assert_eq!(WindowScale::Fit.factor(phone, 1.0, 96.0), None);
        assert_eq!(WindowScale::Zoom(0.5).factor(phone, 1.0, 96.0), Some(0.5));
        assert_eq!(fit_factor(vec2(400.0, 800.0), vec2(300.0, 400.0)), 0.5);
    }

    #[test]
    fn composes_the_frame_inside_the_device() {
        let profile = DeviceProfile::Iphone16Pro;
        let [width, height] = profile.logical_size().map(|value| (value * 3.0) as u32);
        let frame = RenderedFrame {
            width,
            height,
            pixels: [200, 40, 40, 255].repeat((width * height) as usize),
            frame_number: 7,
            draw_ops: 0,
            text_glyphs: 0,
        };
        let framed = compose(&frame, profile, true, false).unwrap();
        let layout = FrameLayout::new(profile, Portrait, true);
        assert_eq!(framed.width, (layout.size.x * 3.0).round() as u32);
        let pixel = |x: f32, y: f32| framed.pixel(x as u32, y as u32).unwrap();
        // The app shows in the middle of the screen, the island and the
        // body cover the rest, and the corners outside the body are clear.
        let screen = layout.screen;
        assert_eq!(pixel(screen.center().x * 3.0, screen.center().y * 3.0), [200, 40, 40, 255]);
        assert_eq!(pixel(screen.center().x * 3.0, (screen.min.y + 29.5) * 3.0), [0, 0, 0, 255]);
        // Inside the body's corner but outside the screen's rounded corner.
        assert_eq!(pixel((screen.min.x + 12.0) * 3.0, (screen.min.y + 12.0) * 3.0), FRONT);
        assert_eq!(pixel(1.0, 1.0)[3], 0);
        let screen_only = compose(&frame, profile, false, false).unwrap();
        assert_eq!((screen_only.width, screen_only.height), (width, height));
        assert_eq!(screen_only.pixel(0, 0).unwrap()[3], 0);
        assert_eq!(screen_only.pixel(width / 2, height / 2), Some([200, 40, 40, 255]));
    }
}
