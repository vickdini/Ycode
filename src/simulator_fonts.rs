//! Portable CoreText font discovery backed by host and open-licensed fonts.

use std::{collections::BTreeSet, fs, path::PathBuf};

const MAX_FACES: usize = 128;
const MAX_FONT_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct FontDescriptor {
    pub family: String,
    pub full_name: String,
    pub postscript_name: String,
}

fn font_names(bytes: &[u8], face_index: u32) -> Option<FontDescriptor> {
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
    })
}

pub fn discover() -> Vec<FontDescriptor> {
    let mut catalog = Vec::new();
    let mut seen = BTreeSet::new();
    let append = |bytes: &[u8], catalog: &mut Vec<FontDescriptor>, seen: &mut BTreeSet<String>| {
        for face in 0..ttf_parser::fonts_in_collection(bytes).unwrap_or(1).min(64) {
            if catalog.len() >= MAX_FACES {
                break;
            }
            if let Some(font) = font_names(bytes, face)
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
        append(bytes, &mut catalog, &mut seen);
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
                && entry
                    .metadata()
                    .is_ok_and(|metadata| metadata.len() <= MAX_FONT_BYTES)
                && let Ok(bytes) = fs::read(path)
                && bytes.len() as u64 <= MAX_FONT_BYTES
            {
                append(&bytes, &mut catalog, &mut seen);
            }
        }
    }
    catalog
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_metadata_from_a_real_open_font() {
        let font = font_names(epaint_default_fonts::UBUNTU_LIGHT, 0).unwrap();
        assert!(font.family.contains("Ubuntu"));
        assert!(font.postscript_name.contains("Ubuntu"));
    }
}
