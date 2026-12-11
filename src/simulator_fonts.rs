//! Portable CoreText font discovery backed by host and open-licensed fonts.
//!
//! The catalog starts with Inter (SIL Open Font License 1.1, fetched by
//! `tools/fetch-inter-font.sh`), Ycode's stand-in for Apple's system font: a
//! variable font whose `wght` axis covers 100–900 and whose `opsz` axis
//! covers 14–32 points, as the system font's do. It is embedded, so text
//! looks the same on every host.

use std::{borrow::Cow, collections::BTreeSet, fs, path::PathBuf};

const MAX_FACES: usize = 128;
const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct FontDescriptor {
    pub family: String,
    pub full_name: String,
    pub postscript_name: String,
    pub axes: Vec<ttf_parser::VariationAxis>,
    /// The face's own weight class (OS/2 `usWeightClass`, 100–900).
    pub weight: u16,
    source: FontSource,
    face_index: u32,
}

#[derive(Clone, Debug)]
enum FontSource {
    Embedded(&'static [u8]),
    File(PathBuf),
    Owned(std::sync::Arc<[u8]>),
}

impl FontDescriptor {
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        let shared: std::sync::Arc<[u8]> = bytes.into();
        let copy = shared.clone();
        font_names(&copy, 0, FontSource::Owned(shared))
    }

    pub fn with_face<T>(
        &self,
        variations: &std::collections::BTreeMap<u32, f64>,
        use_face: impl FnOnce(&ttf_parser::Face<'_>) -> T,
    ) -> Result<T, String> {
        let bytes = match &self.source {
            FontSource::Embedded(bytes) => Cow::Borrowed(*bytes),
            FontSource::File(path) => {
                Cow::Owned(read_font_file(path).ok_or("Installed font is unavailable.")?)
            }
            FontSource::Owned(bytes) => Cow::Borrowed(bytes.as_ref()),
        };
        let mut face = ttf_parser::Face::parse(&bytes, self.face_index)
            .map_err(|error| format!("Could not parse the selected font: {error}."))?;
        let substitute = self.is_system_font_substitute();
        for (&tag, &value) in variations {
            let value = if substitute && tag == WEIGHT_AXIS { inter_weight(value) } else { value };
            face.set_variation(ttf_parser::Tag(tag), value as f32);
        }
        Ok(use_face(&face))
    }
}

/// The `wght` variation axis tag.
pub const WEIGHT_AXIS: u32 = u32::from_be_bytes(*b"wght");
/// The `opsz` (optical size) variation axis tag.
pub const OPTICAL_SIZE_AXIS: u32 = u32::from_be_bytes(*b"opsz");

/// Inter 4.1, upright and italic: the system font's substitute.
/// Statics, not consts: LLVM specializes the font parser for constant
/// data, which made the binary 2.6 MB larger.
static INTER_VARIABLE: &[u8] = include_bytes!("../assets/fonts/InterVariable.ttf");
static INTER_VARIABLE_ITALIC: &[u8] = include_bytes!("../assets/fonts/InterVariable-Italic.ttf");
/// Inter's upright variable face, which the status bar also draws with.
pub(crate) fn inter_variable() -> &'static [u8] {
    INTER_VARIABLE
}
/// Catalog index of the system font's upright face.
pub const SYSTEM_FONT: usize = 0;

/// Apple's `UIFontWeight` values for the CSS weights 0, 100, ..., 1000,
/// which Core Text reports as a font's weight trait.
const UI_FONT_WEIGHTS: [f64; 11] = [-1.0, -0.8, -0.6, -0.4, 0.0, 0.23, 0.3, 0.4, 0.56, 0.62, 1.0];

/// Inter's `wght` coordinates whose stems are as thick as the system font's
/// at the weights 100, 200, ..., 900, measured on the "l" of the
/// text-compare fixture at 17 and 34 points against Apple's Simulator
/// (iOS 18.5). Inter's ExtraLight (200) is much heavier than the system
/// font's Thin, and its Regular, SemiBold, and Bold are a few percent heavier.
const INTER_WEIGHTS: [f64; 9] = [105.0, 165.0, 285.0, 385.0, 495.0, 565.0, 680.0, 810.0, 900.0];

/// The `wght` coordinate Inter draws a requested system-font weight with.
/// Fonts report the requested weight; only the outlines and advances use
/// this one.
pub fn inter_weight(weight: f64) -> f64 {
    if !weight.is_finite() {
        return weight;
    }
    let step = (weight / 100.0).clamp(1.0, 9.0) - 1.0;
    let low = (step.floor() as usize).min(7);
    let mapped = INTER_WEIGHTS[low] + (INTER_WEIGHTS[low + 1] - INTER_WEIGHTS[low]) * (step - low as f64);
    // Outside 100–900 keep the requested distance from the ends.
    mapped + (weight - weight.clamp(100.0, 900.0))
}

/// The `UIFontWeight` (Core Text weight trait, −1…1) for a CSS weight.
pub fn ui_font_weight(weight: f64) -> f64 {
    let weight = weight.clamp(0.0, 1000.0) / 100.0;
    let low = (weight.floor() as usize).min(9);
    let fraction = weight - low as f64;
    UI_FONT_WEIGHTS[low] + (UI_FONT_WEIGHTS[low + 1] - UI_FONT_WEIGHTS[low]) * fraction
}

/// The CSS weight (0–1000) for a `UIFontWeight`.
pub fn css_weight(ui_weight: f64) -> f64 {
    if !ui_weight.is_finite() {
        return 400.0;
    }
    let ui_weight = ui_weight.clamp(-1.0, 1.0);
    let high = UI_FONT_WEIGHTS.iter().position(|&w| w >= ui_weight).unwrap_or(10).max(1);
    let (a, b) = (UI_FONT_WEIGHTS[high - 1], UI_FONT_WEIGHTS[high]);
    ((high - 1) as f64 + (ui_weight - a) / (b - a)) * 100.0
}

impl FontDescriptor {
    pub fn has_axis(&self, tag: u32) -> bool {
        self.axes.iter().any(|axis| axis.tag.0 == tag)
    }

    /// `variations` with the optical size Core Text picks for `size` points
    /// when a font with an `opsz` axis doesn't ask for one.
    pub fn at_size<'a>(
        &self,
        variations: &'a std::collections::BTreeMap<u32, f64>,
        size: f64,
    ) -> Cow<'a, std::collections::BTreeMap<u32, f64>> {
        match self.axes.iter().find(|axis| axis.tag.0 == OPTICAL_SIZE_AXIS) {
            Some(axis) if size.is_finite() && !variations.contains_key(&OPTICAL_SIZE_AXIS) => {
                let mut sized = variations.clone();
                sized.insert(
                    OPTICAL_SIZE_AXIS,
                    size.clamp(f64::from(axis.min_value), f64::from(axis.max_value)),
                );
                Cow::Owned(sized)
            }
            _ => Cow::Borrowed(variations),
        }
    }

    /// Whether this is one of the embedded Inter faces standing in for
    /// Apple's system font.
    pub fn is_system_font_substitute(&self) -> bool {
        matches!(self.source, FontSource::Embedded(bytes)
            if std::ptr::eq(bytes, INTER_VARIABLE) || std::ptr::eq(bytes, INTER_VARIABLE_ITALIC))
    }

    /// The tracking, in ems, added to every advance of the system font's
    /// substitute under `variations` (with the optical size already set, as
    /// `at_size` sets it), so that text takes the system font's width.
    ///
    /// Measured against Apple's Simulator (iOS 18.5) with the text-compare
    /// fixture, two strings at 12–48 points: Flutter draws its
    /// `CupertinoSystemText` family at a fixed optical size of 17 and
    /// `CupertinoSystemDisplay` at 29 (the size it creates that font at), and
    /// neither changes with the point size, so Apple's per-size tracking
    /// table doesn't apply to Flutter text. At 17 Inter is as wide as the
    /// system font at weight 400; at 29 the system font's display design is
    /// 2.8% of an em a glyph tighter than Inter's, while Inter tightens much
    /// less along its `opsz` axis. Apple's heavier weights are also wider
    /// than Inter's (about 1.2% of an em a glyph at 700, 2.7% at 900), and its
    /// lightest a little wider too.
    pub fn tracking(&self, variations: &std::collections::BTreeMap<u32, f64>) -> f64 {
        if !self.is_system_font_substitute() {
            return 0.0;
        }
        // Measured at 100, 200, ..., 900 (34 points, optical size 17).
        const BY_WEIGHT: [f64; 9] = [0.008, 0.005, 0.002, -0.001, 0.004, 0.008, 0.012, 0.020, 0.027];
        let weight = (self.effective_weight(variations) / 100.0).clamp(1.0, 9.0) - 1.0;
        let low = (weight.floor() as usize).min(7);
        let by_weight = BY_WEIGHT[low] + (BY_WEIGHT[low + 1] - BY_WEIGHT[low]) * (weight - low as f64);
        // Tighter from optical size 17 on, by 0.028 em at 29.
        let optical_size = variations.get(&OPTICAL_SIZE_AXIS).copied().filter(|size| size.is_finite());
        let by_size = optical_size.map_or(0.0, |size| -0.028 * ((size - 17.0) / 12.0).max(0.0));
        by_weight + by_size
    }

    /// The variations of the weights Core Text lists for this face, as it
    /// lists a variable font's named instances: 100, 200, ..., 900 within the
    /// `wght` axis, or the face alone when it has no such axis.
    pub fn weight_instances(&self) -> Vec<std::collections::BTreeMap<u32, f64>> {
        let Some(axis) = self.axes.iter().find(|axis| axis.tag.0 == WEIGHT_AXIS) else {
            return vec![std::collections::BTreeMap::new()];
        };
        let (min, max) = (f64::from(axis.min_value), f64::from(axis.max_value));
        let instances: Vec<_> = (1..=9)
            .map(|step| f64::from(step) * 100.0)
            .filter(|weight| (min..=max).contains(weight))
            .map(|weight| std::collections::BTreeMap::from([(WEIGHT_AXIS, weight)]))
            .collect();
        if instances.is_empty() { vec![std::collections::BTreeMap::new()] } else { instances }
    }

    /// Core Text's bold symbolic trait: a weight of 700 or more for a face
    /// that varies its weight, otherwise the face's own bold flag.
    pub fn is_bold(&self, face: &ttf_parser::Face<'_>, variations: &std::collections::BTreeMap<u32, f64>) -> bool {
        if self.has_axis(WEIGHT_AXIS) {
            self.effective_weight(variations) >= 700.0
        } else {
            face.is_bold()
        }
    }

    pub fn is_italic(&self) -> bool {
        self.postscript_name.to_ascii_lowercase().contains("italic")
    }

    /// The weight the face draws with under `variations`: its `wght`
    /// coordinate when it has that axis, otherwise its own weight class.
    pub fn effective_weight(&self, variations: &std::collections::BTreeMap<u32, f64>) -> f64 {
        match (self.axes.iter().find(|axis| axis.tag.0 == WEIGHT_AXIS), variations.get(&WEIGHT_AXIS)) {
            (Some(axis), Some(&weight)) if weight.is_finite() => {
                weight.clamp(f64::from(axis.min_value), f64::from(axis.max_value))
            }
            (Some(axis), _) => f64::from(axis.def_value),
            _ => f64::from(self.weight),
        }
    }

    /// The weight `variations` ask this face for when it can't vary its own
    /// weight: Core Text clients such as Flutter ask for weights through the
    /// `wght` axis of Apple's variable system font.
    pub fn missing_weight(&self, variations: &std::collections::BTreeMap<u32, f64>) -> Option<f64> {
        if self.has_axis(WEIGHT_AXIS) {
            return None;
        }
        variations.get(&WEIGHT_AXIS).copied().filter(|weight| weight.is_finite())
    }
}

/// The face of `catalog[index]`'s family whose weight is closest to `weight`,
/// heavier on a tie, for a font whose face can't vary its weight.
pub fn closest_weight(catalog: &[FontDescriptor], index: usize, weight: f64) -> usize {
    let Some(chosen) = catalog.get(index) else {
        return index;
    };
    if chosen.has_axis(WEIGHT_AXIS) {
        return index;
    }
    catalog
        .iter()
        .enumerate()
        .filter(|(_, face)| face.family.eq_ignore_ascii_case(&chosen.family) && !face.has_axis(WEIGHT_AXIS))
        // Keep upright and italic faces apart.
        .filter(|(_, face)| face.is_italic() == chosen.is_italic())
        .min_by(|(_, a), (_, b)| {
            let distance = |face: &FontDescriptor| (f64::from(face.weight) - weight).abs();
            distance(a).total_cmp(&distance(b)).then(b.weight.cmp(&a.weight))
        })
        .map_or(index, |(found, _)| found)
}

/// The italic (or upright) face of `catalog[index]`'s family, preferring one
/// that varies its weight as the chosen face does; `index` itself when the
/// family has none.
pub fn with_slant(catalog: &[FontDescriptor], index: usize, italic: bool) -> usize {
    let Some(chosen) = catalog.get(index) else {
        return index;
    };
    if chosen.is_italic() == italic {
        return index;
    }
    let variable = chosen.has_axis(WEIGHT_AXIS);
    let mut candidates = catalog.iter().enumerate().filter(|(_, face)| {
        face.family.eq_ignore_ascii_case(&chosen.family) && face.is_italic() == italic
    });
    let first = candidates.clone().next().map(|(found, _)| found);
    candidates
        .find(|(_, face)| face.has_axis(WEIGHT_AXIS) == variable)
        .map(|(found, _)| found)
        .or(first)
        .map_or(index, |found| closest_weight(catalog, found, f64::from(chosen.weight)))
}

fn read_font_file(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    if length > MAX_FONT_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(length as usize);
    file.take(MAX_FONT_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= MAX_FONT_BYTES as usize).then_some(bytes)
}

fn font_names(bytes: &[u8], face_index: u32, source: FontSource) -> Option<FontDescriptor> {
    let face = ttf_parser::Face::parse(bytes, face_index).ok()?;
    let name = |id| {
        face.names()
            .into_iter()
            .filter(|record| record.name_id == id)
            .find_map(|record| record.to_string())
    };
    let family = name(ttf_parser::name_id::TYPOGRAPHIC_FAMILY)
        .or_else(|| name(ttf_parser::name_id::FAMILY))?;
    Some(FontDescriptor {
        full_name: name(ttf_parser::name_id::FULL_NAME).unwrap_or_else(|| family.clone()),
        postscript_name: name(ttf_parser::name_id::POST_SCRIPT_NAME)
            .unwrap_or_else(|| family.clone()),
        family,
        axes: face.variation_axes().into_iter().collect(),
        weight: face.weight().to_number(),
        source,
        face_index,
    })
}

pub fn discover() -> Vec<FontDescriptor> {
    let mut catalog = Vec::new();
    let mut seen = BTreeSet::new();
    let append = |bytes: &[u8],
                  source: FontSource,
                  catalog: &mut Vec<FontDescriptor>,
                  seen: &mut BTreeSet<String>| {
        for face in 0..ttf_parser::fonts_in_collection(bytes).unwrap_or(1).min(64) {
            if catalog.len() >= MAX_FACES {
                break;
            }
            if let Some(font) = font_names(bytes, face, source.clone())
                && seen.insert(font.postscript_name.clone())
            {
                catalog.push(font);
            }
        }
    };
    // The system font's substitute first, then the fonts already embedded
    // in Ycode by its eframe dependency.
    for bytes in [
        INTER_VARIABLE,
        INTER_VARIABLE_ITALIC,
        epaint_default_fonts::UBUNTU_LIGHT,
        epaint_default_fonts::HACK_REGULAR,
        epaint_default_fonts::NOTO_EMOJI_REGULAR,
    ] {
        append(bytes, FontSource::Embedded(bytes), &mut catalog, &mut seen);
    }
    let mut dirs: Vec<PathBuf> = if cfg!(target_os = "windows") {
        std::env::var_os("WINDIR")
            .map(|path| PathBuf::from(path).join("Fonts"))
            .into_iter()
            .collect()
    } else if cfg!(target_os = "linux") {
        ["/usr/share/fonts", "/usr/local/share/fonts"]
            .into_iter()
            .map(PathBuf::from)
            .collect()
    } else {
        Vec::new()
    };
    let mut visits = 0;
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visits += 1;
            if visits > 4096 || catalog.len() >= MAX_FACES {
                return catalog;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(entry.path());
                continue;
            }
            let path = entry.path();
            if kind.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        ["ttf", "otf", "ttc", "otc"]
                            .iter()
                            .any(|valid| ext.eq_ignore_ascii_case(valid))
                    })
                && let Some(bytes) = read_font_file(&path)
            {
                append(&bytes, FontSource::File(path), &mut catalog, &mut seen);
            }
        }
    }
    catalog
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    fn face(family: &str, name: &str, weight: u16) -> FontDescriptor {
        FontDescriptor {
            family: family.into(),
            full_name: name.into(),
            postscript_name: name.into(),
            axes: Vec::new(),
            weight,
            source: FontSource::Embedded(&[]),
            face_index: 0,
        }
    }

    #[test]
    fn picks_the_closest_weight_in_the_family() {
        let catalog = [
            face("Segoe UI", "SegoeUI", 400),
            face("Segoe UI", "SegoeUI-Bold", 700),
            face("Segoe UI", "SegoeUI-Semibold", 600),
            face("Segoe UI", "SegoeUI-Italic", 400),
            face("Arial", "Arial-Black", 900),
        ];
        assert_eq!(closest_weight(&catalog, 0, 700.0), 1);
        assert_eq!(closest_weight(&catalog, 0, 590.0), 2);
        assert_eq!(closest_weight(&catalog, 1, 350.0), 0);
        assert_eq!(closest_weight(&catalog, 3, 700.0), 3);
        // A tie goes to the heavier face.
        assert_eq!(closest_weight(&catalog, 0, 650.0), 1);
        let mut variations = std::collections::BTreeMap::new();
        variations.insert(WEIGHT_AXIS, 700.0);
        assert_eq!(catalog[0].missing_weight(&variations), Some(700.0));
        let ubuntu = font_names(epaint_default_fonts::UBUNTU_LIGHT, 0, FontSource::Embedded(epaint_default_fonts::UBUNTU_LIGHT)).unwrap();
        assert_eq!(ubuntu.weight, 300);
    }

    #[test]
    fn the_system_font_is_inter_with_weight_and_optical_size_axes() {
        let catalog = discover();
        let system = &catalog[SYSTEM_FONT];
        assert_eq!(system.postscript_name, "InterVariable");
        assert!(system.has_axis(WEIGHT_AXIS) && system.has_axis(OPTICAL_SIZE_AXIS));
        assert_eq!(system.missing_weight(&BTreeMap::from([(WEIGHT_AXIS, 700.0)])), None);
        let italic = with_slant(&catalog, SYSTEM_FONT, true);
        assert_eq!(catalog[italic].postscript_name, "InterVariableItalic");
        assert_eq!(with_slant(&catalog, italic, false), SYSTEM_FONT);
        // Ubuntu stays in the catalog as a fallback.
        assert!(catalog.iter().any(|face| face.family.contains("Ubuntu")));
        let instances = system.weight_instances();
        assert_eq!(instances.len(), 9);
        assert_eq!(instances[6][&WEIGHT_AXIS], 700.0);
        assert_eq!(system.effective_weight(&BTreeMap::from([(WEIGHT_AXIS, 1.0)])), 100.0);
        assert_eq!(system.effective_weight(&BTreeMap::new()), 400.0);
        assert_eq!(system.at_size(&BTreeMap::new(), 24.0)[&OPTICAL_SIZE_AXIS], 24.0);
        assert_eq!(system.at_size(&BTreeMap::new(), 2048.0)[&OPTICAL_SIZE_AXIS], 32.0);
        let fixed = BTreeMap::from([(OPTICAL_SIZE_AXIS, 17.0)]);
        assert_eq!(system.at_size(&fixed, 24.0)[&OPTICAL_SIZE_AXIS], 17.0);
        // Heavier weights draw wider outlines.
        let advance = |weight: f64| {
            system
                .with_face(&BTreeMap::from([(WEIGHT_AXIS, weight)]), |face| {
                    face.glyph_hor_advance(face.glyph_index('H').unwrap()).unwrap()
                })
                .unwrap()
        };
        assert!(advance(900.0) > advance(100.0));
    }

    #[test]
    fn inter_takes_the_system_fonts_stems_and_spacing() {
        // Each weight maps into Inter's axis, in order, and past the ends
        // keeps its distance from them.
        let mapped: Vec<f64> = (1..=9).map(|step| inter_weight(f64::from(step) * 100.0)).collect();
        assert!(mapped.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(inter_weight(400.0), INTER_WEIGHTS[3]);
        assert_eq!(inter_weight(1000.0), 1000.0);
        let catalog = discover();
        let system = &catalog[SYSTEM_FONT];
        assert!(system.is_system_font_substitute());
        assert!(catalog[with_slant(&catalog, SYSTEM_FONT, true)].is_system_font_substitute());
        // Only the substitute is tracked; the display optical size is tighter
        // than the text one, and heavy weights looser than regular.
        let ubuntu = catalog.iter().find(|face| face.family.contains("Ubuntu")).unwrap();
        assert!(!ubuntu.is_system_font_substitute());
        let at = |weight: f64, size: f64| BTreeMap::from([(WEIGHT_AXIS, weight), (OPTICAL_SIZE_AXIS, size)]);
        assert_eq!(ubuntu.tracking(&at(400.0, 29.0)), 0.0);
        assert!(system.tracking(&at(400.0, 29.0)) < system.tracking(&at(400.0, 17.0)) - 0.02);
        assert!(system.tracking(&at(900.0, 17.0)) > system.tracking(&at(400.0, 17.0)) + 0.02);
        // The requested weight is reported, the mapped one drawn.
        assert_eq!(system.effective_weight(&at(700.0, 17.0)), 700.0);
        let stem = |weight: f64| {
            system
                .with_face(&BTreeMap::from([(WEIGHT_AXIS, weight)]), |face| {
                    face.glyph_hor_advance(face.glyph_index('l').unwrap()).unwrap()
                })
                .unwrap()
        };
        let unmapped = system
            .with_face(&BTreeMap::new(), |face| {
                let mut face = face.clone();
                face.set_variation(ttf_parser::Tag(WEIGHT_AXIS), 700.0);
                face.glyph_hor_advance(face.glyph_index('l').unwrap()).unwrap()
            })
            .unwrap();
        assert!(stem(700.0) < unmapped);
    }

    #[test]
    fn converts_between_css_and_ui_font_weights() {
        for (css, ui) in [(100.0, -0.8), (400.0, 0.0), (500.0, 0.23), (700.0, 0.4), (900.0, 0.62)] {
            assert!((ui_font_weight(css) - ui).abs() < 1e-9);
            assert!((css_weight(ui) - css).abs() < 1e-9);
        }
        assert!((css_weight(0.35) - 650.0).abs() < 1e-9);
        assert_eq!(css_weight(f64::NAN), 400.0);
    }

    #[test]
    fn extracts_metadata_from_a_real_open_font() {
        let bytes = epaint_default_fonts::UBUNTU_LIGHT;
        let font = font_names(bytes, 0, FontSource::Embedded(bytes)).unwrap();
        assert!(font.family.contains("Ubuntu"));
        assert!(font.postscript_name.contains("Ubuntu"));
    }
}
