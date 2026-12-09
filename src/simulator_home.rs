//! The home screen Ycode shows while the app is in the background: an original
//! gradient wallpaper, the app's icon and name from its bundle, and its badge.
//!
//! It renders at the screen's own resolution into a [`RenderedFrame`], so the
//! preview shows it, composes the device layer over it, and saves it exactly
//! like an app frame. The status bar over it uses light content.
//!
//! The icon comes from the PNG files `CFBundleIcons` names (the
//! `AppIcon60x60@2x.png` files Xcode copies into the bundle), or any
//! `AppIcon*.png` in the bundle. Ycode doesn't read compiled asset catalogs
//! (`Assets.car`); without a PNG it draws the app's initials.
//!
//! On a named device (`ycode device`), the device's other installed apps
//! follow the running app's icon in the grid. Only the running app opens.

use std::path::Path;

use eframe::egui::{Pos2, Rect, pos2, vec2};
use tiny_skia::{
    FillRule, FilterQuality, GradientStop, LinearGradient, Mask, Paint, PathBuilder, Pixmap,
    PixmapPaint, Point, RadialGradient, SpreadMode, Transform,
};

use crate::{
    simulator_bezel::{self, TextAlign, fill, fill_text, round_rect_path},
    simulator_canvas::RenderedFrame,
    simulator_device::{DeviceOrientation, DeviceProfile, IDIOM_PAD},
};

/// An app as the home screen shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HomeApp {
    pub name: String,
    pub bundle_id: Option<String>,
    /// The icon's RGBA pixels and size.
    pub icon: Option<(u32, u32, Vec<u8>)>,
}

impl HomeApp {
    /// The name and icon from the app bundle at `dir`.
    pub fn from_bundle(dir: Option<&Path>) -> Self {
        let Some(dir) = dir else {
            return Self {
                name: "App".into(),
                ..Self::default()
            };
        };
        let info = plist::Value::from_file(dir.join("Info.plist"))
            .ok()
            .and_then(plist::Value::into_dictionary)
            .unwrap_or_default();
        let string = |key: &str| {
            info.get(key)
                .and_then(plist::Value::as_string)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
        };
        let name = string("CFBundleDisplayName")
            .or_else(|| string("CFBundleName"))
            .or_else(|| {
                dir.file_stem()
                    .and_then(|stem| stem.to_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "App".into());
        Self {
            name,
            bundle_id: string("CFBundleIdentifier"),
            icon: icon_candidates(dir, &info)
                .into_iter()
                .filter_map(|path| decode_png(&path))
                .max_by_key(|(width, _, _)| *width),
        }
    }

    /// One or two letters for the placeholder icon.
    fn initials(&self) -> String {
        let words: Vec<&str> = self
            .name
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let first = |word: &str| word.chars().next().into_iter().flat_map(char::to_uppercase);
        match words.as_slice() {
            [] => "?".into(),
            // "counter" becomes "Co"; "Deep Links" becomes "DL".
            [word] => first(word).chain(word.chars().skip(1).take(1).flat_map(char::to_lowercase)).collect(),
            [one, two, ..] => first(one).chain(first(two)).collect(),
        }
    }
}

/// PNG files that may hold the app's icon: those `CFBundleIcons` names in
/// each scale, then any `AppIcon*.png` in the bundle.
fn icon_candidates(dir: &Path, info: &plist::Dictionary) -> Vec<std::path::PathBuf> {
    let mut names = Vec::new();
    for key in ["CFBundleIcons", "CFBundleIcons~ipad"] {
        let files = info
            .get(key)
            .and_then(plist::Value::as_dictionary)
            .and_then(|icons| icons.get("CFBundlePrimaryIcon"))
            .and_then(plist::Value::as_dictionary)
            .and_then(|primary| primary.get("CFBundleIconFiles"))
            .and_then(plist::Value::as_array);
        for base in files.into_iter().flatten().filter_map(plist::Value::as_string) {
            // Names are file names in the bundle, never paths.
            if base.contains('/') || base.contains('\\') || base.starts_with('.') {
                continue;
            }
            for suffix in ["@3x.png", "@2x.png", ".png", "@2x~ipad.png", "~ipad.png"] {
                names.push(format!("{base}{suffix}"));
            }
        }
    }
    if let Some(file) = info.get("CFBundleIconFile").and_then(plist::Value::as_string)
        && !file.contains('/')
    {
        names.push(file.to_owned());
    }
    let mut paths: Vec<_> = names.iter().map(|name| dir.join(name)).filter(|path| path.is_file()).collect();
    if paths.is_empty()
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        paths = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("AppIcon") && name.ends_with(".png"))
            })
            .collect();
        paths.sort();
    }
    paths
}

fn decode_png(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    // Icons are small; skip anything that isn't.
    if std::fs::metadata(path).ok()?.len() > 8 << 20 {
        return None;
    }
    let image = image::open(path).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    (width > 0 && height > 0 && width <= 2048 && height <= 2048)
        .then(|| (width, height, image.into_raw()))
}

/// Where the home screen puts the app's icon, in logical points.
pub fn icon_rect(profile: DeviceProfile, orientation: DeviceOrientation) -> Rect {
    let [width, _] = orientation.logical_size(profile).map(|value| value as f32);
    let pad = profile.idiom() == IDIOM_PAD;
    let icon = if pad { 74.0 } else { 60.0 };
    let [top, left, _, _] = profile.safe_area_insets(orientation).map(|value| value as f32);
    // The first slot of the grid: iOS leaves about 27 points beside a
    // phone's first column of four 60-point icons.
    let margin = if pad { 40.0 } else { (width - left * 2.0 - 4.0 * icon) / 8.0 };
    let top = top.max(profile.status_bar_height(orientation) as f32) + if pad { 36.0 } else { 18.0 };
    Rect::from_min_size(pos2(left + margin, top), vec2(icon, icon))
}

/// Where the home screen puts the icon in grid slot `index` (0 is
/// [`icon_rect`]), or `None` when the slot is below the first page.
pub fn slot_rect(profile: DeviceProfile, orientation: DeviceOrientation, index: usize) -> Option<Rect> {
    let first = icon_rect(profile, orientation);
    let [width, height] = orientation.logical_size(profile).map(|value| value as f32);
    let [_, left, bottom, right] = profile.safe_area_insets(orientation).map(|value| value as f32);
    let pad = profile.idiom() == IDIOM_PAD;
    let margin = first.min.x - left;
    let stride = first.width() + 2.0 * margin;
    let columns = (((width - left - right) / stride).floor() as usize).max(1);
    let row_height = first.height() + if pad { 50.0 } else { 38.0 };
    let (row, column) = (index / columns, index % columns);
    let rect = first.translate(vec2(column as f32 * stride, row as f32 * row_height));
    // Above the label room and the page dots.
    (rect.max.y + 24.0 < height - bottom.max(8.0) - 130.0).then_some(rect)
}

/// The other apps installed on the device this process runs on, read once.
fn device_apps() -> &'static [HomeApp] {
    static APPS: std::sync::OnceLock<Vec<HomeApp>> = std::sync::OnceLock::new();
    APPS.get_or_init(|| {
        crate::devices::home_screen_apps()
            .into_iter()
            .map(|(id, bundle)| HomeApp {
                bundle_id: Some(id),
                ..HomeApp::from_bundle(Some(&bundle))
            })
            .collect()
    })
}

/// The continuous-corner radius of an icon `size` points wide.
fn icon_radius(size: f32) -> f32 {
    size * 0.2237
}

fn color(r: u8, g: u8, b: u8, a: u8) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(r, g, b, a)
}

/// Paints Ycode's wallpaper: a deep blue to teal diagonal with a warm glow
/// low on the screen and a cool one near the top.
fn paint_wallpaper(pixmap: &mut Pixmap, size: [f32; 2], transform: Transform) -> Option<()> {
    let [width, height] = size;
    let screen = tiny_skia::Rect::from_xywh(0.0, 0.0, width, height)?;
    let base = LinearGradient::new(
        Point::from_xy(0.0, 0.0),
        Point::from_xy(width * 0.6, height),
        vec![
            GradientStop::new(0.0, color(24, 32, 88, 255)),
            GradientStop::new(0.45, color(28, 86, 128, 255)),
            GradientStop::new(1.0, color(18, 128, 132, 255)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    )?;
    let mut paint = Paint {
        shader: base,
        anti_alias: false,
        ..Paint::default()
    };
    pixmap.fill_rect(screen, &paint, transform, None);
    let glows = [
        // A warm coral glow at the lower right.
        (pos2(width * 0.85, height * 0.78), width * 0.95, color(250, 140, 110, 150)),
        // A violet glow near the top left.
        (pos2(width * 0.1, height * 0.12), width * 0.8, color(150, 110, 230, 110)),
        // A soft light band across the middle.
        (pos2(width * 0.35, height * 0.5), width * 0.55, color(120, 210, 220, 60)),
    ];
    for (center, radius, glow) in glows {
        let mut transparent = glow;
        transparent.set_alpha(0.0);
        paint.shader = RadialGradient::new(
            Point::from_xy(center.x, center.y),
            Point::from_xy(center.x, center.y),
            radius,
            vec![GradientStop::new(0.0, glow), GradientStop::new(1.0, transparent)],
            SpreadMode::Pad,
            Transform::identity(),
        )?;
        pixmap.fill_rect(screen, &paint, transform, None);
    }
    Some(())
}

/// Paints the app's icon, or its initials on a gradient, into `rect`.
fn paint_icon(pixmap: &mut Pixmap, app: &HomeApp, rect: Rect, px_per_pt: f32) -> Option<()> {
    let transform = Transform::from_scale(px_per_pt, px_per_pt);
    let path = round_rect_path(rect, icon_radius(rect.width()))?;
    // A soft shadow under the icon.
    let shadow = round_rect_path(rect.translate(vec2(0.0, 1.5)).expand(0.5), icon_radius(rect.width()))?;
    fill(pixmap, &shadow, [0, 0, 0, 50], FillRule::Winding, transform);
    let mut mask = Mask::new(pixmap.width(), pixmap.height())?;
    mask.fill_path(&path, FillRule::Winding, true, transform);
    match &app.icon {
        Some((width, height, pixels)) => {
            let source = premultiplied(*width, *height, pixels)?;
            // Icons are opaque; white shows through any transparent pixels.
            fill(pixmap, &path, [255, 255, 255, 255], FillRule::Winding, transform);
            let scale_x = rect.width() * px_per_pt / *width as f32;
            let scale_y = rect.height() * px_per_pt / *height as f32;
            pixmap.draw_pixmap(
                0,
                0,
                source.as_ref(),
                &PixmapPaint {
                    quality: FilterQuality::Bicubic,
                    ..PixmapPaint::default()
                },
                Transform::from_scale(scale_x, scale_y)
                    .post_translate(rect.min.x * px_per_pt, rect.min.y * px_per_pt),
                Some(&mask),
            );
        }
        None => {
            let shader = LinearGradient::new(
                Point::from_xy(rect.min.x, rect.min.y),
                Point::from_xy(rect.max.x, rect.max.y),
                vec![
                    GradientStop::new(0.0, color(255, 179, 71, 255)),
                    GradientStop::new(1.0, color(236, 72, 120, 255)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            )?;
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
            fill_text(
                pixmap,
                &app.initials(),
                rect.center(),
                TextAlign::Center,
                rect.height() * 0.42,
                [255, 255, 255, 255],
                transform,
            );
        }
    }
    Some(())
}

/// A pixmap from straight-alpha RGBA pixels.
fn premultiplied(width: u32, height: u32, pixels: &[u8]) -> Option<Pixmap> {
    let mut data = Vec::with_capacity(pixels.len());
    for pixel in pixels.as_chunks::<4>().0 {
        let alpha = u16::from(pixel[3]);
        for channel in &pixel[..3] {
            data.push(((u16::from(*channel) * alpha + 127) / 255) as u8);
        }
        data.push(pixel[3]);
    }
    Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(width, height)?)
}

/// Shortens `name` with an ellipsis to fit about `max_chars` characters.
fn label(name: &str, max_chars: usize) -> String {
    if name.chars().count() <= max_chars {
        return name.to_owned();
    }
    let kept: String = name.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

/// Draws the home screen for `app` with `badge` on its icon.
pub fn render(
    profile: DeviceProfile,
    orientation: DeviceOrientation,
    app: &HomeApp,
    badge: i64,
) -> Result<RenderedFrame, String> {
    let failed = || "Could not draw the home screen.".to_owned();
    let size = orientation.logical_size(profile).map(|value| value as f32);
    let px_per_pt = profile.display_scale() as f32;
    let width = (size[0] * px_per_pt).round() as u32;
    let height = (size[1] * px_per_pt).round() as u32;
    let mut pixmap = Pixmap::new(width, height).ok_or_else(failed)?;
    let transform = Transform::from_scale(px_per_pt, px_per_pt);
    paint_wallpaper(&mut pixmap, size, transform).ok_or_else(failed)?;
    let icon = icon_rect(profile, orientation);
    let others = device_apps()
        .iter()
        .filter(|other| other.bundle_id.is_none() || other.bundle_id != app.bundle_id);
    let slots = std::iter::once((app, Some(icon)))
        .chain(others.enumerate().map(|(index, other)| (other, slot_rect(profile, orientation, index + 1))));
    for (shown, slot) in slots {
        let Some(slot) = slot else { break };
        paint_icon(&mut pixmap, shown, slot, px_per_pt).ok_or_else(failed)?;
        // The name below the icon in white, over a faint shadow.
        let label_center = pos2(slot.center().x, slot.max.y + 13.0);
        let text = label(&shown.name, 12);
        for (offset, ink) in [(0.6, [0, 0, 0, 90]), (0.0, [255, 255, 255, 255])] {
            fill_text(
                &mut pixmap,
                &text,
                label_center + vec2(0.0, offset),
                TextAlign::Center,
                12.0,
                ink,
                transform,
            );
        }
    }
    if badge > 0 {
        paint_badge(&mut pixmap, icon, badge, transform).ok_or_else(failed)?;
    }
    paint_page_dots(&mut pixmap, profile, orientation, size, transform).ok_or_else(failed)?;
    let pixels = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    Ok(RenderedFrame {
        width,
        height,
        pixels,
        frame_number: 0,
        draw_ops: 0,
        text_glyphs: 0,
    })
}

/// The red badge at the icon's top right corner.
fn paint_badge(pixmap: &mut Pixmap, icon: Rect, badge: i64, transform: Transform) -> Option<()> {
    let text = if badge > 99_999 { "99999+".to_owned() } else { badge.to_string() };
    let height = 24.0;
    let width = (height + (text.chars().count().saturating_sub(1)) as f32 * 8.5).max(height);
    let center = pos2(icon.max.x - 4.0, icon.min.y + 4.0);
    let rect = Rect::from_center_size(center, vec2(width, height));
    fill(pixmap, &round_rect_path(rect, height / 2.0)?, [255, 59, 48, 255], FillRule::Winding, transform);
    fill_text(pixmap, &text, rect.center(), TextAlign::Center, 15.0, [255, 255, 255, 255], transform)
}

/// The page indicator above the bottom edge: one page.
fn paint_page_dots(
    pixmap: &mut Pixmap,
    profile: DeviceProfile,
    orientation: DeviceOrientation,
    size: [f32; 2],
    transform: Transform,
) -> Option<()> {
    let bottom = profile.safe_area_insets(orientation)[2] as f32;
    let center = pos2(size[0] / 2.0, size[1] - bottom.max(8.0) - 120.0);
    let pill = Rect::from_center_size(center, vec2(26.0, 14.0));
    fill(pixmap, &round_rect_path(pill, 7.0)?, [255, 255, 255, 60], FillRule::Winding, transform);
    let mut dot = PathBuilder::new();
    dot.push_circle(center.x, center.y, 3.0);
    fill(pixmap, &dot.finish()?, [255, 255, 255, 230], FillRule::Winding, transform);
    Some(())
}

/// A frame of the launch animation: the app's frame grows out of its icon
/// over the home screen as `t` goes from 0 to 1. Going home plays it
/// backwards. Both frames must be the same size.
pub fn launch_frame(
    home: &RenderedFrame,
    app: &RenderedFrame,
    icon: Rect,
    px_per_pt: f32,
    t: f32,
) -> Option<RenderedFrame> {
    if (home.width, home.height) != (app.width, app.height) {
        return None;
    }
    let t = t.clamp(0.0, 1.0);
    // Ease out: fast at first, settling at the end.
    let eased = 1.0 - (1.0 - t).powi(3);
    let to_pixmap = |frame: &RenderedFrame| premultiplied(frame.width, frame.height, &frame.pixels);
    let mut canvas = to_pixmap(home)?;
    let source = to_pixmap(app)?;
    let full = Rect::from_min_size(Pos2::ZERO, vec2(app.width as f32, app.height as f32));
    let icon = Rect::from_min_max(
        (icon.min.to_vec2() * px_per_pt).to_pos2(),
        (icon.max.to_vec2() * px_per_pt).to_pos2(),
    );
    let rect = Rect::from_min_max(
        icon.min + (full.min - icon.min) * eased,
        icon.max + (full.max - icon.max) * eased,
    );
    let radius = icon_radius(icon.width()) * (1.0 - eased) + 40.0 * eased;
    let mut mask = Mask::new(canvas.width(), canvas.height())?;
    mask.fill_path(&round_rect_path(rect, radius)?, FillRule::Winding, true, Transform::identity());
    canvas.draw_pixmap(
        0,
        0,
        source.as_ref(),
        &PixmapPaint {
            opacity: (t * 2.5).min(1.0),
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        },
        Transform::from_scale(rect.width() / full.width(), rect.height() / full.height())
            .post_translate(rect.min.x, rect.min.y),
        Some(&mask),
    );
    Some(RenderedFrame {
        width: canvas.width(),
        height: canvas.height(),
        pixels: canvas
            .pixels()
            .iter()
            .flat_map(|pixel| {
                let color = pixel.demultiply();
                [color.red(), color.green(), color.blue(), color.alpha()]
            })
            .collect(),
        frame_number: app.frame_number,
        draw_ops: 0,
        text_glyphs: 0,
    })
}

/// [`simulator_bezel::compose_from_env`] for the home screen, with light
/// status bar content.
pub fn compose_from_env(frame: &RenderedFrame) -> Result<RenderedFrame, String> {
    simulator_bezel::compose_styled(
        frame,
        DeviceProfile::from_env()?,
        simulator_bezel::env_switch("YCODE_PREVIEW_BEZEL"),
        simulator_bezel::env_switch("YCODE_PREVIEW_STATUS_BAR"),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_initials_for_the_placeholder_icon() {
        let app = |name: &str| HomeApp { name: name.into(), ..HomeApp::default() };
        assert_eq!(app("counter").initials(), "Co");
        assert_eq!(app("Deep Links").initials(), "DL");
        assert_eq!(app("my_app").initials(), "MA");
        assert_eq!(app("").initials(), "?");
    }

    #[test]
    fn keeps_the_icon_on_the_screen() {
        for profile in DeviceProfile::ALL {
            for orientation in [DeviceOrientation::Portrait, DeviceOrientation::Landscape] {
                let [width, height] = orientation.logical_size(profile).map(|value| value as f32);
                let icon = icon_rect(profile, orientation);
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
                assert!(screen.contains_rect(icon.expand(12.0)), "{profile:?} {orientation:?}");
                assert!(icon.min.y >= profile.status_bar_height(orientation) as f32);
                // The other installed apps' slots stay on screen, apart.
                assert_eq!(slot_rect(profile, orientation, 0), Some(icon));
                let slots: Vec<_> = (0..40).map_while(|index| slot_rect(profile, orientation, index)).collect();
                assert!(slots.len() >= 4, "{profile:?} {orientation:?}");
                for (index, slot) in slots.iter().enumerate() {
                    assert!(screen.contains_rect(slot.expand(8.0)), "{profile:?} {orientation:?} {index}");
                    for other in &slots[..index] {
                        assert!(!other.expand(4.0).intersects(*slot), "{profile:?} {orientation:?} {index}");
                    }
                }
            }
        }
        let phone = DeviceProfile::default();
        let row: Vec<_> = (0..5).map(|index| slot_rect(phone, DeviceOrientation::Portrait, index).unwrap()).collect();
        assert!(row[..4].iter().all(|slot| slot.min.y == row[0].min.y), "four icons in a phone row");
        assert!(row[4].min.y > row[0].max.y);
    }

    #[test]
    fn draws_the_icon_badge_and_placeholder() {
        let profile = DeviceProfile::default();
        let orientation = DeviceOrientation::Portrait;
        let red_icon = HomeApp {
            name: "Red".into(),
            icon: Some((2, 2, [220, 0, 0, 255].repeat(4))),
            ..HomeApp::default()
        };
        let frame = render(profile, orientation, &red_icon, 3).unwrap();
        let scale = profile.display_scale() as f32;
        let pixel = |frame: &RenderedFrame, point: Pos2| {
            let (x, y) = ((point.x * scale) as usize, (point.y * scale) as usize);
            let offset = (y * frame.width as usize + x) * 4;
            frame.pixels[offset..offset + 4].to_vec()
        };
        let icon = icon_rect(profile, orientation);
        assert_eq!(pixel(&frame, icon.center()), [220, 0, 0, 255]);
        // The badge is a brighter red at the top right corner.
        let badge = pixel(&frame, icon.right_top() + vec2(-14.0, 4.0));
        assert!(badge[0] > 240 && badge[1] < 80, "{badge:?}");
        let placeholder = render(profile, orientation, &HomeApp { name: "x".into(), ..HomeApp::default() }, 0).unwrap();
        assert_ne!(pixel(&placeholder, icon.min + vec2(6.0, 6.0)), pixel(&frame, icon.min + vec2(6.0, 6.0)));
        // Halfway through launching, the app covers the screen's center.
        let app = RenderedFrame { pixels: [0, 0, 255, 255].repeat(frame.pixels.len() / 4), ..frame.clone() };
        let middle = launch_frame(&frame, &app, icon, scale, 0.6).unwrap();
        let [width, height] = orientation.logical_size(profile).map(|value| value as f32);
        assert_eq!(pixel(&middle, pos2(width / 2.0, height / 2.0)), [0, 0, 255, 255]);
        let start = launch_frame(&frame, &app, icon, scale, 0.0).unwrap();
        assert_eq!(start.pixels, frame.pixels);
    }
}
