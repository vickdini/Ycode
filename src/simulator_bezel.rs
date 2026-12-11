//! The device drawn around the preview screen: the body, side buttons,
//! cutouts, and the system UI overlay, rasterized with vector shapes from
//! each profile's [`DeviceHardware`](crate::simulator_device::DeviceHardware).
//! The preview window shows the result as a texture over the app's frame, and
//! `simulate --screenshot-with-frame` composes it with the final frame into a
//! PNG, so both draw the same pixels. Ycode draws its own approximate device
//! shapes; it uses no device artwork.

use crate::{
    simulator_canvas::RenderedFrame,
    simulator_status_bar::{self, Cellular, Look},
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
    /// Whether the content behind the home indicator is dark.
    pub indicator_on_dark: bool,
    /// [`simulator_status_bar::Look::key`] of the status bar to draw, so
    /// that a cached layer is drawn again when it changes.
    pub status_bar_key: u64,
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
        let mut look = status_bar_look(layout.profile);
        look.light_content |= style.light_content;
        SystemOverlay::layout(layout.profile, layout.orientation).paint(
            &mut pixmap,
            overlay,
            layout.profile,
            &look,
            style.indicator_on_dark,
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

/// The status bar's look now on `profile`: iPads in the simulator have no
/// cellular radio unless an override turns it on.
pub fn status_bar_look(profile: DeviceProfile) -> Look {
    let pad = profile.idiom() == IDIOM_PAD;
    let radio = !pad || simulator_status_bar::overrides().cellular_mode.is_some_and(|mode| mode != "notSupported");
    simulator_status_bar::look_now(radio)
}

/// How [`fill_text`] places text horizontally.
#[derive(Clone, Copy)]
pub(crate) enum TextAlign {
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
        // The home indicator as Apple's Simulator draws it (iOS 18.5): 140
        // by 5 points on an iPhone in portrait and 219 in landscape, 8
        // points above the bottom edge; 273 by 5.5 points on an iPad in
        // portrait and 315 in landscape, 7.5 above the edge.
        let home_indicator = profile.has_home_indicator().then(|| {
            let (length, thickness, gap) = if profile.idiom() == IDIOM_PAD {
                let length = if orientation == DeviceOrientation::Landscape { 315.0 } else { 273.0 };
                (length, 5.5, 7.5)
            } else if orientation == DeviceOrientation::Landscape {
                (219.0, 5.0, 8.0)
            } else {
                (140.0, 5.0, 8.0)
            };
            Rect::from_center_size(pos2(width / 2.0, height - gap - thickness / 2.0), vec2(length, thickness))
        });
        Self {
            status_bar,
            island,
            home_indicator,
        }
    }

    /// Paints the status bar and home indicator; `transform` maps logical
    /// points to image pixels. `indicator_on_dark` says whether the app's
    /// content behind the home indicator is dark.
    fn paint(
        &self,
        pixmap: &mut Pixmap,
        transform: Transform,
        profile: DeviceProfile,
        look: &Look,
        indicator_on_dark: bool,
    ) {
        if let Some(bar) = self.status_bar
            && !look.hidden
        {
            let shade = if look.light_content { 255 } else { 0 };
            let ink: Rgba = [shade, shade, shade, 255];
            let painter = BarPainter { pixmap, transform, ink };
            match BarKind::of(profile) {
                BarKind::Ears => painter.ears(bar, profile, self.island, look),
                BarKind::Classic => painter.classic(bar, look),
                BarKind::Pad => painter.pad(bar, profile, look),
            }
        }
        if let Some(indicator) = self.home_indicator
            && let Some(path) = round_rect_path(indicator, indicator.height() / 2.0)
        {
            // Black over light content; over dark content, white at 30%,
            // as Apple's Simulator shows it over black.
            let color = if indicator_on_dark { [255, 255, 255, 77] } else { [0, 0, 0, 255] };
            fill(pixmap, &path, color, FillRule::Winding, transform);
        }
    }
}

/// The three status bar layouts of iOS 18.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarKind {
    /// iPhones with a Dynamic Island or a notch: the time in the left ear,
    /// the icons in the right one.
    Ears,
    /// Home button iPhones: signal, carrier, and Wi-Fi on the left, the time
    /// with AM or PM in the middle, and the battery on the right.
    Classic,
    /// iPads: the time and date on the left, the multitasking dots in the
    /// middle, and the icons on the right.
    Pad,
}

impl BarKind {
    fn of(profile: DeviceProfile) -> Self {
        if profile.idiom() == IDIOM_PAD {
            Self::Pad
        } else if profile.status_bar_height(DeviceOrientation::Portrait) > 20.0 {
            Self::Ears
        } else {
            Self::Classic
        }
    }
}

/// The sizes of a status bar's icons, in points, measured on Apple's
/// Simulator (iOS 18.5) screenshots: Ycode draws its own shapes to them.
struct IconMetrics {
    /// Signal bars: width, pitch, and heights, standing on the baseline.
    bar_width: f32,
    bar_pitch: f32,
    bar_heights: [f32; 4],
    /// The Wi-Fi fan's width and height, standing on the baseline.
    wifi: [f32; 2],
    /// The battery's body (without the nub), and its corner radius.
    battery: [f32; 2],
    battery_radius: f32,
    /// The nub's width and height, and its gap from the body.
    nub: [f32; 3],
    /// The space between icons.
    gap: f32,
    /// The time's digit height and weight, and its letter spacing.
    time_height: f32,
    time_weight: f32,
    tracking: f32,
}

/// iPhone 16 (and the other Dynamic Island and notched iPhones).
const EARS_ICONS: IconMetrics = IconMetrics {
    bar_width: 3.33,
    bar_pitch: 5.33,
    bar_heights: [4.67, 7.0, 9.67, 12.33],
    wifi: [17.0, 12.33],
    battery: [25.0, 13.0],
    battery_radius: 4.3,
    nub: [1.33, 3.67, 1.0],
    gap: 7.33,
    time_height: 12.0,
    time_weight: 600.0,
    tracking: 0.0,
};

/// iPhone SE.
const CLASSIC_ICONS: IconMetrics = IconMetrics {
    bar_width: 3.0,
    bar_pitch: 4.5,
    bar_heights: [4.0, 6.0, 8.5, 10.5],
    wifi: [14.5, 10.5],
    battery: [22.5, 11.0],
    battery_radius: 3.3,
    nub: [1.0, 3.5, 1.0],
    gap: 4.5,
    time_height: 8.5,
    time_weight: 600.0,
    tracking: 0.0,
};

/// iPads.
const PAD_ICONS: IconMetrics = IconMetrics {
    bar_width: 3.0,
    bar_pitch: 4.5,
    bar_heights: [4.5, 6.0, 8.0, 10.0],
    wifi: [14.0, 10.0],
    battery: [23.5, 12.0],
    battery_radius: 3.6,
    nub: [1.5, 4.0, 1.5],
    gap: 4.0,
    time_height: 8.5,
    time_weight: 560.0,
    tracking: 0.0,
};

/// Draws status bar items in one ink.
struct BarPainter<'a> {
    pixmap: &'a mut Pixmap,
    transform: Transform,
    ink: Rgba,
}

impl BarPainter<'_> {
    fn faded(&self, alpha: f32) -> Rgba {
        let [r, g, b, a] = self.ink;
        [r, g, b, (f32::from(a) * alpha).round() as u8]
    }

    fn fill_path(&mut self, path: Option<Path>, color: Rgba) {
        if let Some(path) = path {
            fill(self.pixmap, &path, color, FillRule::Winding, self.transform);
        }
    }

    /// The four signal bars standing on `baseline` from `x`; returns the
    /// right edge.
    fn signal(&mut self, m: &IconMetrics, x: f32, baseline: f32, filled: u8) -> f32 {
        for (index, height) in m.bar_heights.iter().enumerate() {
            let left = x + m.bar_pitch * index as f32;
            let rect = Rect::from_min_max(pos2(left, baseline - height), pos2(left + m.bar_width, baseline));
            let color = if index < usize::from(filled) { self.ink } else { self.faded(0.3) };
            self.fill_path(round_rect_path(rect, m.bar_width * 0.3), color);
        }
        x + m.bar_pitch * 3.0 + m.bar_width
    }

    /// No SIM: four faint round dots on the bars' baseline.
    fn no_sim(&mut self, m: &IconMetrics, x: f32, baseline: f32) -> f32 {
        let color = self.faded(0.2);
        for index in 0..4 {
            let left = x + m.bar_pitch * index as f32;
            let rect = Rect::from_min_max(pos2(left, baseline - m.bar_width), pos2(left + m.bar_width, baseline));
            self.fill_path(round_rect_path(rect, m.bar_width / 2.0), color);
        }
        x + m.bar_pitch * 3.0 + m.bar_width
    }

    /// The Wi-Fi fan, three bands and a wedge opening upward from a point
    /// on `baseline`, from `x`; returns the right edge.
    fn wifi(&mut self, m: &IconMetrics, x: f32, baseline: f32, bars: u8) -> f32 {
        let [width, height] = m.wifi;
        // The fan opens 45 degrees each side of upright, and is rounded by
        // a thin stroke, so the shapes are inset by half of it.
        let rounding = height * 0.05;
        let apex = pos2(x + width / 2.0, baseline - rounding / 2.0);
        let height = height - rounding;
        // Radii as fractions of the height, from Apple's iPhone 16 icon.
        let bands = [(0.0, 0.31), (0.47, 0.665), (0.81, 1.0)];
        let spread = std::f32::consts::FRAC_PI_4 * 0.98;
        for (index, (inner, outer)) in bands.into_iter().enumerate() {
            let (inner, outer) = (inner * height, outer * height);
            let mut path = PathBuilder::new();
            let steps = 16;
            for step in 0..=steps {
                let angle = -std::f32::consts::FRAC_PI_2 - spread + 2.0 * spread * step as f32 / steps as f32;
                let point = apex + Vec2::angled(angle) * outer;
                if step == 0 {
                    path.move_to(point.x, point.y);
                } else {
                    path.line_to(point.x, point.y);
                }
            }
            for step in (0..=steps).rev() {
                let angle = -std::f32::consts::FRAC_PI_2 - spread + 2.0 * spread * step as f32 / steps as f32;
                let point = apex + Vec2::angled(angle) * inner;
                path.line_to(point.x, point.y);
                if inner == 0.0 {
                    break;
                }
            }
            path.close();
            let color = if index < usize::from(bars) { self.ink } else { self.faded(0.3) };
            if let Some(path) = path.finish() {
                fill(self.pixmap, &path, color, FillRule::Winding, self.transform);
                // Round the bands' corners a little.
                stroke(self.pixmap, &path, color, rounding, self.transform);
            }
        }
        x + width
    }

    /// The battery: a faint outline, the charge, and the nub, its body's
    /// left edge at `x`, centred on `center_y`; returns the nub's right edge.
    fn battery(&mut self, m: &IconMetrics, x: f32, center_y: f32, level: u8, charging: bool) -> f32 {
        let [width, height] = m.battery;
        let body = Rect::from_min_size(pos2(x, center_y - height / 2.0), vec2(width, height));
        let outline = self.faded(0.4);
        if let Some(path) = round_rect_path(body.shrink(0.5), m.battery_radius - 0.5) {
            stroke(self.pixmap, &path, outline, 1.0, self.transform);
        }
        let inner = body.shrink(2.0);
        let charge = Rect::from_min_size(inner.min, vec2(inner.width() * f32::from(level.min(100)) / 100.0, inner.height()));
        let color = if charging {
            [52, 199, 89, 255]
        } else if level <= 20 {
            [255, 59, 48, 255]
        } else {
            self.ink
        };
        if charge.width() > 0.0 {
            self.fill_path(round_rect_path(charge, (m.battery_radius - 2.0).max(1.0)), color);
        }
        let [nub_width, nub_height, nub_gap] = m.nub;
        let nub = Rect::from_min_size(
            pos2(body.max.x + nub_gap, center_y - nub_height / 2.0),
            vec2(nub_width, nub_height),
        );
        let faint = self.faded(0.5);
        self.fill_path(round_rect_path(nub, nub_width / 2.0), faint);
        if charging {
            // A bolt across the middle of the body.
            let c = body.center();
            let h = height * 0.42;
            let mut bolt = PathBuilder::new();
            bolt.move_to(c.x + h * 0.15, c.y - h);
            bolt.line_to(c.x - h * 0.45, c.y + h * 0.12);
            bolt.line_to(c.x - h * 0.02, c.y + h * 0.12);
            bolt.line_to(c.x - h * 0.15, c.y + h);
            bolt.line_to(c.x + h * 0.45, c.y - h * 0.12);
            bolt.line_to(c.x + h * 0.02, c.y - h * 0.12);
            bolt.close();
            let shade = 255 - self.ink[0];
            self.fill_path(bolt.finish(), [shade, shade, shade, 255]);
        }
        nub.max.x
    }

    fn text(&mut self, text: &str, x: f32, baseline: f32, digit_height: f32, weight: f32, tracking: f32) -> f32 {
        fill_inter(self.pixmap, text, x, baseline, digit_height, weight, tracking, self.ink, self.transform)
    }

    /// The right-hand icons ending at `right` (the battery nub's edge):
    /// cellular bars or text, a network type or Wi-Fi, and the battery.
    fn icons_width(&self, m: &IconMetrics, look: &Look) -> f32 {
        let mut width = m.battery[0] + m.nub[2] + m.nub[0];
        if look.wifi_bars.is_some() {
            width += m.wifi[0] + m.gap;
        }
        if let Some(label) = &look.data_label {
            width += inter_width(label, m.time_height, m.time_weight, 0.0) + m.gap;
        }
        match &look.cellular {
            Cellular::Bars { .. } | Cellular::NoSim => width += m.bar_pitch * 3.0 + m.bar_width + m.gap,
            Cellular::Text(text) => width += inter_width(text, m.time_height, 400.0, 0.0) + m.gap,
            Cellular::None => {}
        }
        width
    }

    fn icons(&mut self, m: &IconMetrics, x: f32, center_y: f32, baseline: f32, look: &Look) {
        let mut x = x;
        match &look.cellular {
            Cellular::Bars { filled } => x = self.signal(m, x, baseline, *filled) + m.gap,
            Cellular::NoSim => x = self.no_sim(m, x, baseline) + m.gap,
            Cellular::Text(text) => x = self.text(text, x, baseline, m.time_height, 400.0, 0.0) + m.gap,
            Cellular::None => {}
        }
        if let Some(label) = &look.data_label {
            x = self.text(label, x, baseline, m.time_height, m.time_weight, 0.0) + m.gap;
        }
        if let Some(bars) = look.wifi_bars {
            x = self.wifi(m, x, baseline, bars) + m.gap;
        }
        self.battery(m, x, center_y, look.battery_level, look.charging);
    }

    fn ears(mut self, bar: Rect, profile: DeviceProfile, island: Option<Rect>, look: &Look) {
        let m = &EARS_ICONS;
        // On the iPhone 16 the items' centre is 29.17 points down a 54-point
        // bar, beside the 37-point island 11 points from the top; on notched
        // phones, centre them on the notch.
        let center_y = match island {
            Some(island) => island.center().y - 0.33,
            None => cutout_rect(profile).map_or(bar.height() / 2.0, |notch| notch.center().y + 1.5),
        };
        let baseline = center_y + 6.17;
        let cutout_half = cutout_rect(profile).map_or(63.0, |rect| rect.width() / 2.0);
        let ear = (bar.width() / 2.0 - cutout_half) / 2.0;
        // The time sits 3.6 points right of the left ear's centre, and the
        // icons' middle 5.1 points left of the right ear's.
        let time_width = inter_width(&look.time, m.time_height, m.time_weight, m.tracking);
        self.text(&look.time, ear + 3.58 - time_width / 2.0, baseline, m.time_height, m.time_weight, m.tracking);
        let icons = self.icons_width(m, look);
        let start = bar.width() - ear - 5.08 - icons / 2.0;
        self.icons(m, start, center_y, baseline, look);
    }

    fn classic(mut self, bar: Rect, look: &Look) {
        let m = &CLASSIC_ICONS;
        let center_y = 9.75;
        let baseline = 14.75;
        let mut x = 6.5;
        match &look.cellular {
            Cellular::Bars { filled } => x = self.signal(m, x, baseline, *filled) + m.gap,
            Cellular::NoSim => x = self.no_sim(m, x, baseline) + m.gap,
            Cellular::Text(text) => x = self.text(text, x, baseline, m.time_height, 400.0, 0.0) + m.gap,
            Cellular::None => {}
        }
        if matches!(look.cellular, Cellular::Bars { .. }) {
            let operator = look.operator.as_deref().unwrap_or("Carrier");
            x = self.text(operator, x, baseline, m.time_height, 400.0, 0.0) + m.gap;
        }
        if let Some(label) = &look.data_label {
            x = self.text(label, x, baseline, m.time_height, m.time_weight, 0.0) + m.gap;
        }
        if let Some(bars) = look.wifi_bars {
            self.wifi(m, x, baseline + 0.5, bars);
        }
        let time = twelve_hour_suffix(&look.time);
        let width = inter_width(&time, m.time_height, m.time_weight, m.tracking);
        self.text(&time, (bar.width() - width) / 2.0, baseline - 0.25, m.time_height, m.time_weight, m.tracking);
        let right = bar.width() - 5.0;
        let battery = m.battery[0] + m.nub[2] + m.nub[0];
        self.battery(m, right - battery, center_y, look.battery_level, look.charging);
    }

    fn pad(mut self, bar: Rect, profile: DeviceProfile, look: &Look) {
        let m = &PAD_ICONS;
        // The items' centre, 12 points down the 24-point bar (10 down the
        // 20-point bar of the home button iPad), and their distance from the
        // screen's sides, which follows the screen's corner radius.
        let center_y = bar.height() / 2.0;
        let baseline = center_y + 5.0;
        let (left, right) = match profile {
            DeviceProfile::IpadPro11M4 => (25.0, 26.0),
            DeviceProfile::Ipad9thGeneration => (6.0, 5.0),
            _ => (16.0, 15.0),
        };
        let time = twelve_hour_suffix(&look.time);
        let x = self.text(&time, left, center_y + 4.0, m.time_height, m.time_weight, m.tracking);
        self.text(&look.date, x + 11.0, center_y + 4.0, m.time_height, m.time_weight, m.tracking);
        // The multitasking dots: three 5-point dots, 8 points apart, unless
        // the app requires full screen and so can't multitask.
        if look.multitasking {
            let dots = self.faded(0.36);
            for index in -1..=1 {
                let center = pos2(bar.width() / 2.0 + 8.0 * index as f32, center_y);
                self.fill_path(PathBuilder::from_circle(center.x, center.y, 2.5), dots);
            }
        }
        let icons = self.icons_width(m, look);
        self.icons(m, bar.width() - right - icons, center_y, baseline, look);
    }
}

/// `9:41` as an iPad or a home button iPhone shows it, `9:41 AM`; other
/// times as they are.
fn twelve_hour_suffix(time: &str) -> String {
    let twelve_hour = time
        .split_once(':')
        .and_then(|(hour, minute)| Some((hour.parse::<u32>().ok()?, minute.len() == 2 && minute.parse::<u32>().is_ok())))
        .is_some_and(|(hour, minute)| (1..=12).contains(&hour) && minute && !time.starts_with('0'));
    if twelve_hour { format!("{time} AM") } else { time.to_owned() }
}

/// Inter at `weight`, scaled so that its digits are `digit_height` points
/// tall, as the system font's are in the status bar.
fn inter_face(weight: f32) -> Option<ttf_parser::Face<'static>> {
    let mut face = ttf_parser::Face::parse(crate::simulator_fonts::inter_variable(), 0).ok()?;
    face.set_variation(ttf_parser::Tag::from_bytes(b"wght"), weight);
    Some(face)
}

fn inter_scale(face: &ttf_parser::Face<'_>, digit_height: f32) -> f32 {
    let digits = face
        .glyph_index('4')
        .and_then(|glyph| face.glyph_bounding_box(glyph))
        .map_or(f32::from(face.capital_height().unwrap_or(1490)), |bounds| f32::from(bounds.y_max - bounds.y_min));
    digit_height / digits
}

/// The advance width of `text` in points.
pub(crate) fn inter_width(text: &str, digit_height: f32, weight: f32, tracking: f32) -> f32 {
    let Some(face) = inter_face(weight) else { return 0.0 };
    let k = inter_scale(&face, digit_height);
    let count = text.chars().count();
    text.chars()
        .filter_map(|ch| face.glyph_index(ch))
        .map(|glyph| f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * k)
        .sum::<f32>()
        + tracking * count.saturating_sub(1) as f32
}

/// Fills `text` in Inter from `x` on `baseline`; returns where it ends.
#[allow(clippy::too_many_arguments)]
fn fill_inter(
    pixmap: &mut Pixmap,
    text: &str,
    x: f32,
    baseline: f32,
    digit_height: f32,
    weight: f32,
    tracking: f32,
    color: Rgba,
    transform: Transform,
) -> f32 {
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
            path.cubic_to(*ox + x1 * *k, *oy - y1 * *k, *ox + x2 * *k, *oy - y2 * *k, *ox + x * *k, *oy - y * *k);
        }
        fn close(&mut self) {
            self.0.close();
        }
    }
    let Some(face) = inter_face(weight) else { return x };
    let k = inter_scale(&face, digit_height);
    let mut pen = x;
    let mut path = PathBuilder::new();
    for (index, ch) in text.chars().enumerate() {
        if index > 0 {
            pen += tracking;
        }
        let Some(glyph) = face.glyph_index(ch) else { continue };
        face.outline_glyph(glyph, &mut Outline(&mut path, pen, baseline, k));
        pen += f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * k;
    }
    if let Some(path) = path.finish() {
        fill(pixmap, &path, color, FillRule::Winding, transform);
    }
    pen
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
    let indicator_on_dark = SystemOverlay::layout(profile, orientation)
        .home_indicator
        .is_some_and(|rect| frame_is_dark(frame, rect.expand(2.0), px_per_pt));
    let style = LayerStyle {
        system_ui,
        background: [0; 4],
        light_content,
        indicator_on_dark,
        status_bar_key: 0,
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

/// Whether the frame's pixels in `rect` (in points) are dark on average.
fn frame_is_dark(frame: &RenderedFrame, rect: Rect, px_per_pt: f32) -> bool {
    let clamp = |value: f32, max: u32| ((value * px_per_pt).round().max(0.0) as u32).min(max);
    let (x0, x1) = (clamp(rect.min.x, frame.width), clamp(rect.max.x, frame.width));
    let (y0, y1) = (clamp(rect.min.y, frame.height), clamp(rect.max.y, frame.height));
    let (mut sum, mut count) = (0.0, 0.0);
    for y in y0..y1 {
        for x in x0..x1 {
            let at = 4 * (y as usize * frame.width as usize + x as usize);
            if let Some([r, g, b, _]) = frame.pixels.get(at..at + 4).map(|p| [p[0], p[1], p[2], p[3]]) {
                sum += 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
                count += 1.0;
            }
        }
    }
    count > 0.0 && sum / count < 128.0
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
