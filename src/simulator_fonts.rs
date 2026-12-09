//! Portable CoreText font discovery backed by host and open-licensed fonts.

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
        for (&tag, &value) in variations {
            face.set_variation(ttf_parser::Tag(tag), value as f32);
        }
        Ok(use_face(&face))
    }
}

/// The `wght` variation axis tag.
pub const WEIGHT_AXIS: u32 = u32::from_be_bytes(*b"wght");

impl FontDescriptor {
    pub fn has_axis(&self, tag: u32) -> bool {
        self.axes.iter().any(|axis| axis.tag.0 == tag)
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
        .filter(|(_, face)| face.postscript_name.to_ascii_lowercase().contains("italic") == chosen.postscript_name.to_ascii_lowercase().contains("italic"))
        .min_by(|(_, a), (_, b)| {
            let distance = |face: &FontDescriptor| (f64::from(face.weight) - weight).abs();
            distance(a).total_cmp(&distance(b)).then(b.weight.cmp(&a.weight))
        })
        .map_or(index, |(found, _)| found)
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
    // These fonts are already embedded in Ycode by its eframe dependency.
    for bytes in [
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
    fn extracts_metadata_from_a_real_open_font() {
        let bytes = epaint_default_fonts::UBUNTU_LIGHT;
        let font = font_names(bytes, 0, FontSource::Embedded(bytes)).unwrap();
        assert!(font.family.contains("Ubuntu"));
        assert!(font.postscript_name.contains("Ubuntu"));
    }
}
