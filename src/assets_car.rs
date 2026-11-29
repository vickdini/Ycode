//! Compiles an iOS app's asset catalog (`Assets.xcassets`) into the
//! `Assets.car` an App Store build carries, without Xcode's `actool`: the app
//! icon set and PNG image sets (such as Flutter's `LaunchImage`).
//!
//! The format is CoreUI's (970, storage version 17): a BOM container, big
//! endian, holding CoreUI's little-endian blocks and trees. Apple doesn't
//! document it. The layout here follows the output of AssetKit
//! (<https://github.com/xtool-org/AssetKit>, MIT License, Copyright (c) 2026
//! the AssetKit contributors), with the changes of its pull requests #3 and #6
//! that App Store Connect accepted: fixed key lengths in tree headers, the key
//! copy in fixed-length leaves, 32-byte bitmap rows, the ten-attribute key
//! format, app icon size records, and actool's `AppIcon` name identifier.
//! App Store Connect can leave a build in processing without an error when it
//! can't read the catalog, so departures from that layout need an upload to
//! check.
//!
//! The app also needs loose icon PNGs next to the catalog and the
//! `CFBundleIcons` keys in its Info.plist, which [`compile`] returns too.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// One compiled catalog and what goes with it in the app bundle.
pub struct CompiledCatalog {
    pub car: Vec<u8>,
    /// Icon PNGs for the bundle's root, named as `CFBundleIconFiles` lists them.
    pub loose_files: Vec<(String, Vec<u8>)>,
    /// `CFBundleIconName`, `CFBundleIcons`, `CFBundleIcons~ipad`, and
    /// `CFBundleIconFiles`, when the catalog has the app icon.
    pub info_plist: plist::Dictionary,
}

const ELEMENT_BITMAP: u16 = 85;
const PART_APP_ICON: u16 = 220;
const PART_IMAGE: u16 = 181;
const PART_ICON_SIZES: u16 = 218;
/// CoreUI's rendition attributes in KEYFORMAT order: appearance,
/// localization, scale, idiom, subtype, dimension2 (an app icon's size
/// index), dimension1, identifier, element, part.
const KEY_FORMAT: [u32; 10] = [7, 13, 12, 15, 16, 9, 8, 17, 1, 2];
const IDIOM_UNIVERSAL: u16 = 0;
const IDIOM_PHONE: u16 = 1;
const IDIOM_PAD: u16 = 2;
const IDIOM_MARKETING: u16 = 6;
const SRGB: u32 = 1;
/// The point sizes and scales actool makes from a single 1024-pixel icon.
const GENERATED_SIZES: [(u16, f64, u32); 17] = [
    (IDIOM_PHONE, 20.0, 2),
    (IDIOM_PHONE, 20.0, 3),
    (IDIOM_PHONE, 29.0, 2),
    (IDIOM_PHONE, 29.0, 3),
    (IDIOM_PHONE, 40.0, 2),
    (IDIOM_PHONE, 40.0, 3),
    (IDIOM_PHONE, 60.0, 2),
    (IDIOM_PHONE, 60.0, 3),
    (IDIOM_PAD, 20.0, 1),
    (IDIOM_PAD, 20.0, 2),
    (IDIOM_PAD, 29.0, 1),
    (IDIOM_PAD, 29.0, 2),
    (IDIOM_PAD, 40.0, 1),
    (IDIOM_PAD, 40.0, 2),
    (IDIOM_PAD, 76.0, 1),
    (IDIOM_PAD, 76.0, 2),
    (IDIOM_PAD, 83.5, 2),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    AppIcon,
    Image,
}

/// One bitmap in the catalog.
#[derive(Clone)]
struct Rendition {
    /// The asset's name, such as `AppIcon`.
    name: String,
    /// The source file's name, which actool stores in the CSI header.
    file_name: String,
    kind: Kind,
    idiom: u16,
    scale: u16,
    width: u32,
    height: u32,
    /// Premultiplied BGRA pixels, rows packed.
    bgra: Vec<u8>,
    /// App icons: 1 to 6 for 20, 29, 40, 60, 76 and 83.5 points, 7 for the
    /// iPhone 60 pt @3x copy, 8 for the store icon.
    icon_index: u16,
    icon_points: f64,
    subtype: u16,
}

/// An app icon file for the bundle: its idiom, size, and PNG bytes.
struct IconFile {
    idiom: u16,
    points: f64,
    scale: u32,
    source_name: String,
    png: Vec<u8>,
}

/// Compiles the catalog at `catalog` with `app_icon` (normally `AppIcon`) as
/// the app icon set, for apps from iOS `deployment_target` on.
pub fn compile(catalog: &Path, app_icon: &str, deployment_target: &str) -> Result<CompiledCatalog, String> {
    let mut renditions = Vec::new();
    let mut info_plist = plist::Dictionary::new();
    let mut loose_files = Vec::new();
    let mut sets = Vec::new();
    find_sets(catalog, &mut sets)?;
    for set in sets {
        let Some(file_name) = set.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if let Some(name) = file_name.strip_suffix(".imageset") {
            renditions.extend(image_set(&set, name)?);
        } else if file_name.strip_suffix(".appiconset") == Some(app_icon) {
            let (icon, files) = icon_set(&set, app_icon)?;
            renditions.extend(icon);
            let (plist, loose) = bundle_icons(app_icon, &files);
            info_plist = plist;
            loose_files = loose;
        }
    }
    Ok(CompiledCatalog {
        car: write_car(&renditions, deployment_target)?,
        loose_files,
        info_plist,
    })
}

/// The `.imageset` and `.appiconset` folders in `dir` and its groups.
fn find_sets(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|error| format!("Could not read {}: {error}", dir.display()))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    entries.sort();
    for path in entries {
        let extension = path.extension().and_then(|ext| ext.to_str());
        match extension {
            Some("imageset" | "appiconset") => out.push(path),
            Some(_) => {}
            None => find_sets(&path, out)?,
        }
    }
    Ok(())
}

fn contents(set: &Path) -> Result<Vec<serde_json::Value>, String> {
    let path = set.join("Contents.json");
    let text = fs::read_to_string(&path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    Ok(json["images"].as_array().cloned().unwrap_or_default())
}

fn idiom(value: &serde_json::Value) -> Option<u16> {
    Some(match value["idiom"].as_str().unwrap_or("universal") {
        "universal" => IDIOM_UNIVERSAL,
        "iphone" => IDIOM_PHONE,
        "ipad" => IDIOM_PAD,
        "ios-marketing" => IDIOM_MARKETING,
        _ => return None,
    })
}

fn scale(value: &serde_json::Value) -> u32 {
    match value["scale"].as_str() {
        Some("2x") => 2,
        Some("3x") => 3,
        _ => 1,
    }
}

/// Dark and tinted variants (`appearances`) aren't compiled: the default image
/// serves every appearance.
fn has_appearance(value: &serde_json::Value) -> bool {
    value["appearances"].as_array().is_some_and(|list| !list.is_empty())
}

/// Premultiplied BGRA pixels of a PNG file, with its size.
fn decode_png(bytes: &[u8], what: &str) -> Result<(u32, u32, Vec<u8>), String> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|error| format!("Could not read {what}: {error}"))?
        .to_rgba8();
    let (width, height) = image.dimensions();
    let mut bgra = image.into_raw();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        let premultiply = |value: u8| ((u16::from(value) * alpha + 127) / 255) as u8;
        let (r, g, b) = (premultiply(pixel[0]), premultiply(pixel[1]), premultiply(pixel[2]));
        pixel[0] = b;
        pixel[1] = g;
        pixel[2] = r;
    }
    Ok((width, height, bgra))
}

fn image_set(set: &Path, name: &str) -> Result<Vec<Rendition>, String> {
    let mut out = Vec::new();
    for image in contents(set)? {
        let Some(file_name) = image["filename"].as_str().filter(|name| !name.is_empty()) else {
            continue;
        };
        if has_appearance(&image) || !file_name.to_ascii_lowercase().ends_with(".png") {
            continue;
        }
        let Some(idiom) = idiom(&image) else { continue };
        let path = set.join(file_name);
        let bytes = fs::read(&path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        let (width, height, bgra) = decode_png(&bytes, &path.display().to_string())?;
        out.push(Rendition {
            name: name.to_owned(),
            file_name: file_name.to_owned(),
            kind: Kind::Image,
            idiom,
            scale: scale(&image) as u16,
            width,
            height,
            bgra,
            icon_index: 0,
            icon_points: 0.0,
            subtype: 0,
        });
    }
    Ok(out)
}

fn icon_index(idiom: u16, points: f64) -> u16 {
    if idiom == IDIOM_MARKETING {
        return 8;
    }
    match points {
        20.0 => 1,
        29.0 => 2,
        40.0 => 3,
        60.0 => 4,
        76.0 => 5,
        83.5 => 6,
        _ => 1,
    }
}

/// The app icon's catalog renditions and the icon files the bundle gets.
/// A single-size icon (one universal 1024-point image) is stored in the
/// catalog once for iPhone and once for iPad, as actool 26 stores it, and its
/// smaller sizes are made for the bundle. A multi-size icon is stored as it
/// is, plus the copy of the iPhone 60 pt @3x icon actool adds for 3x screens
/// shown at 2x.
fn icon_set(set: &Path, name: &str) -> Result<(Vec<Rendition>, Vec<IconFile>), String> {
    let mut files = Vec::new();
    let mut single_size = None;
    for image in contents(set)? {
        if has_appearance(&image) {
            continue;
        }
        if let Some(platform) = image["platform"].as_str().filter(|platform| *platform != "ios") {
            return Err(format!("The {name} icon has an image for {platform}, which Ycode doesn't compile."));
        }
        let Some(file_name) = image["filename"].as_str().filter(|name| !name.is_empty()) else {
            continue;
        };
        let Some(idiom) = idiom(&image) else { continue };
        let points = image["size"]
            .as_str()
            .and_then(|size| size.split('x').next())
            .and_then(|points| points.parse::<f64>().ok())
            .ok_or_else(|| format!("The {name} icon's {file_name} has no size."))?;
        let path = set.join(file_name);
        let png = fs::read(&path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        if idiom == IDIOM_UNIVERSAL && scale(&image) == 1 && points == 1024.0 {
            single_size = Some((file_name.to_owned(), png));
            continue;
        }
        files.push(IconFile {
            idiom,
            points,
            scale: scale(&image),
            source_name: file_name.to_owned(),
            png,
        });
    }
    let mut renditions = Vec::new();
    let mut add = |file: &IconFile, idiom: u16| -> Result<(), String> {
        let (width, height, bgra) = decode_png(&file.png, &file.source_name)?;
        let rendition = Rendition {
            name: name.to_owned(),
            file_name: file.source_name.clone(),
            kind: Kind::AppIcon,
            idiom,
            scale: file.scale as u16,
            width,
            height,
            bgra,
            icon_index: icon_index(idiom, file.points),
            icon_points: file.points,
            subtype: 0,
        };
        if idiom == IDIOM_PHONE && file.points == 60.0 && file.scale == 3 {
            renditions.push(Rendition {
                scale: 2,
                subtype: 1792,
                icon_index: 7,
                icon_points: 90.0,
                ..rendition.clone()
            });
        }
        renditions.push(rendition);
        Ok(())
    };
    if let Some((source_name, png)) = single_size {
        let master = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .map_err(|error| format!("Could not read {source_name}: {error}"))?;
        if (master.width(), master.height()) != (1024, 1024) {
            return Err(format!("The {name} icon {source_name} must be 1024x1024 pixels."));
        }
        let master_file = IconFile {
            idiom: IDIOM_MARKETING,
            points: 1024.0,
            scale: 1,
            source_name,
            png,
        };
        add(&master_file, IDIOM_PHONE)?;
        add(&master_file, IDIOM_PAD)?;
        let mut resized: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        for (idiom, points, scale) in GENERATED_SIZES {
            let pixels = (points * f64::from(scale)).round() as u32;
            if let std::collections::btree_map::Entry::Vacant(slot) = resized.entry(pixels) {
                let image = master.resize_exact(pixels, pixels, image::imageops::FilterType::Lanczos3);
                let mut png = Vec::new();
                image
                    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                    .map_err(|error| format!("Could not make the {pixels}-pixel icon: {error}"))?;
                slot.insert(png);
            }
            let suffix = if scale == 1 { String::new() } else { format!("@{scale}x") };
            files.push(IconFile {
                idiom,
                points,
                scale,
                source_name: format!("{name}-{0}x{0}{suffix}.png", format_points(points)),
                png: resized[&pixels].clone(),
            });
        }
        files.push(master_file);
    } else {
        for file in &files {
            add(file, file.idiom)?;
        }
    }
    if files.is_empty() {
        return Err(format!("The {name} icon set has no images."));
    }
    Ok((renditions, files))
}

/// `83.5` stays `83.5`, `60.0` becomes `60`.
fn format_points(points: f64) -> String {
    if points.fract() == 0.0 {
        format!("{points:.0}")
    } else {
        points.to_string()
    }
}

/// The Info.plist icon keys and the loose icon files, named
/// `<icon><points>x<points>[@<scale>x].png`.
fn bundle_icons(name: &str, files: &[IconFile]) -> (plist::Dictionary, Vec<(String, Vec<u8>)>) {
    let mut phone = Vec::new();
    let mut pad = Vec::new();
    let mut loose = Vec::new();
    let mut seen = BTreeSet::new();
    for file in files {
        let points = format_points(file.points);
        let bundle_name = format!("{name}{points}x{points}");
        let list = match file.idiom {
            IDIOM_PHONE => Some(&mut phone),
            IDIOM_PAD => Some(&mut pad),
            _ => None,
        };
        if let Some(list) = list
            && !list.contains(&bundle_name)
        {
            list.push(bundle_name.clone());
        }
        let suffix = if file.scale == 1 { String::new() } else { format!("@{}x", file.scale) };
        let target = format!("{bundle_name}{suffix}.png");
        if seen.insert(target.clone()) {
            loose.push((target, file.png.clone()));
        }
    }
    let string = |text: &str| plist::Value::String(text.to_owned());
    let strings = |list: &[String]| plist::Value::Array(list.iter().map(|item| string(item)).collect());
    let icons = |list: &[String]| {
        let mut primary = plist::Dictionary::new();
        primary.insert("CFBundleIconName".into(), string(name));
        primary.insert("CFBundleIconFiles".into(), strings(list));
        let mut icons = plist::Dictionary::new();
        icons.insert("CFBundleIconName".into(), string(name));
        icons.insert("CFBundlePrimaryIcon".into(), plist::Value::Dictionary(primary));
        plist::Value::Dictionary(icons)
    };
    let mut info = plist::Dictionary::new();
    info.insert("CFBundleIconName".into(), string(name));
    if !phone.is_empty() {
        info.insert("CFBundleIcons".into(), icons(&phone));
    }
    if !pad.is_empty() {
        info.insert("CFBundleIcons~ipad".into(), icons(&pad));
    }
    let all: BTreeSet<&String> = phone.iter().chain(&pad).collect();
    if !all.is_empty() {
        let all: Vec<String> = all.into_iter().cloned().collect();
        info.insert("CFBundleIconFiles".into(), strings(&all));
    }
    (info, loose)
}

/// The 16-bit name identifier in rendition keys, FACETKEYS and BITMAPKEYS:
/// actool's for `AppIcon`; for other names, whose actool hash isn't known,
/// the low half of their CRC-32, which only has to agree between the trees.
fn identifier(name: &str) -> u16 {
    if name == "AppIcon" {
        return 6849;
    }
    let mut crc = 0xffff_ffff_u32;
    for byte in name.bytes() {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    (!crc & 0xffff) as u16
}

fn le16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn le32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn padded(out: &mut Vec<u8>, text: &str, length: usize) {
    let bytes = &text.as_bytes()[..text.len().min(length)];
    out.extend_from_slice(bytes);
    out.resize(out.len() + length - bytes.len(), 0);
}

/// A rendition key: one little-endian u16 per KEYFORMAT attribute.
#[allow(clippy::too_many_arguments)]
fn rendition_key(scale: u16, idiom: u16, subtype: u16, dimension2: u16, identifier: u16, part: u16) -> Vec<u8> {
    let mut key = Vec::with_capacity(20);
    for value in [0, 0, scale, idiom, subtype, dimension2, 0, identifier, ELEMENT_BITMAP, part] {
        le16(&mut key, value);
    }
    key
}

fn part(kind: Kind) -> u16 {
    match kind {
        Kind::AppIcon => PART_APP_ICON,
        Kind::Image => PART_IMAGE,
    }
}

fn dimension2(rendition: &Rendition) -> u16 {
    match rendition.kind {
        Kind::AppIcon => rendition.icon_index,
        Kind::Image => 0,
    }
}

/// Rows padded to 32 bytes, as actool stores them: App Store Connect never
/// finishes processing a catalog with packed rows of other lengths.
fn bytes_per_row(width: u32) -> u32 {
    (width * 4 + 31) & !31
}

/// The 184-byte CSI rendition header.
#[allow(clippy::too_many_arguments)]
fn csi_header(
    flags: u32,
    width: u32,
    height: u32,
    scale: u32,
    pixel_format: u32,
    color_space: u32,
    layout: u16,
    name: &str,
    tlv_length: usize,
    body_length: usize,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(184);
    for value in [0x4354_5349, 1, flags, width, height, scale, pixel_format, color_space, 0] {
        le32(&mut out, value); // 'CTSI', version, ..., modification time
    }
    le16(&mut out, layout);
    le16(&mut out, 0);
    padded(&mut out, name, 128);
    for value in [tlv_length as u32, 1, 0, body_length as u32] {
        le32(&mut out, value);
    }
    debug_assert_eq!(out.len(), 184);
    out
}

fn tlv(out: &mut Vec<u8>, kind: u32, values: &[u32]) {
    le32(out, kind);
    le32(out, values.len() as u32 * 4);
    for &value in values {
        le32(out, value);
    }
}

/// A bitmap rendition: header, metadata, and the MLEC body of LZFSE-compressed
/// premultiplied BGRA rows, in three chunks when the height divides by three.
fn bitmap_csi(rendition: &Rendition) -> Result<Vec<u8>, String> {
    let (width, height) = (rendition.width, rendition.height);
    let mut tlvs = Vec::new();
    tlv(&mut tlvs, 1001, &[1, 0, 0, width, height]);
    tlv(&mut tlvs, 1003, &[1, 0, 0, 0, 0, width, height]);
    tlv(&mut tlvs, 1004, &[0, 1.0_f32.to_bits()]);
    tlv(&mut tlvs, 1006, &[1]);
    tlv(&mut tlvs, 1007, &[bytes_per_row(width)]);

    let packed = width as usize * 4;
    let stride = bytes_per_row(width) as usize;
    let mut rows = vec![0; stride * height as usize];
    for (row, pixels) in rendition.bgra.chunks_exact(packed).enumerate() {
        rows[row * stride..row * stride + packed].copy_from_slice(pixels);
    }
    let chunks = if height.is_multiple_of(3) { 3 } else { 1 };
    let rows_per_chunk = height / chunks;
    let mut body = b"MLEC".to_vec();
    // 3 makes iOS treat the bitmap as opaque, as actool marks app icons; an
    // image's transparent pixels would come out black.
    le32(&mut body, if rendition.kind == Kind::AppIcon { 3 } else { 1 });
    le32(&mut body, 4); // LZFSE
    le32(&mut body, chunks);
    for chunk in rows.chunks(rows_per_chunk as usize * stride) {
        let mut compressed = Vec::new();
        lzfse_rust::encode_bytes(chunk, &mut compressed).map_err(|error| format!("LZFSE failed: {error}"))?;
        body.extend_from_slice(b"KCBC");
        body.extend_from_slice(&[0; 8]);
        le32(&mut body, rows_per_chunk);
        le32(&mut body, compressed.len() as u32);
        body.extend_from_slice(&compressed);
    }
    let flags = if rendition.kind == Kind::Image { 0x10 } else { 0 };
    let mut out = csi_header(
        flags,
        width,
        height,
        u32::from(rendition.scale) * 100,
        0x4152_4742, // 'ARGB': BGRA bytes
        SRGB,
        12,
        &rendition.file_name,
        tlvs.len(),
        body.len(),
    );
    out.extend_from_slice(&tlvs);
    out.extend_from_slice(&body);
    Ok(out)
}

/// An app icon size record (part 218) for one idiom and subtype: the point
/// size and size index of each icon in it.
fn icon_sizes_csi(name: &str, sizes: &BTreeMap<u16, u32>) -> Vec<u8> {
    let mut body = b"SISM".to_vec();
    le32(&mut body, 1);
    le32(&mut body, sizes.len() as u32);
    for (&index, &points) in sizes {
        for value in [points, points, u32::from(index)] {
            le32(&mut body, value);
        }
    }
    let mut tlvs = Vec::new();
    tlv(&mut tlvs, 1004, &[0, 0]);
    tlv(&mut tlvs, 1006, &[1]);
    let mut out = csi_header(0, 0, 0, 0, 0, 0, 1010, name, tlvs.len(), body.len());
    out.extend_from_slice(&tlvs);
    out.extend_from_slice(&body);
    out
}

/// A BOM container under construction: numbered blocks and named variables.
struct Bom {
    blocks: Vec<Vec<u8>>,
    variables: Vec<(&'static str, u32)>,
}

impl Bom {
    fn new() -> Self {
        // Block 0 is the null block.
        Self {
            blocks: vec![Vec::new()],
            variables: Vec::new(),
        }
    }

    fn block(&mut self, data: Vec<u8>) -> u32 {
        self.blocks.push(data);
        (self.blocks.len() - 1) as u32
    }

    /// A one-leaf B+ tree of `entries`, sorted by key bytes. Each value block
    /// comes before its key block. When every key has the same length, the
    /// header gives it and the leaf ends with a copy of the keys, which App
    /// Store Connect reads; otherwise the header says 0xffffffff.
    fn tree(&mut self, mut entries: Vec<(Vec<u8>, Vec<u8>)>) -> u32 {
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        const BLOCK_SIZE: usize = 4096;
        let fixed = entries.first().map(|(key, _)| key.len()).filter(|&length| {
            entries.iter().all(|(key, _)| key.len() == length)
        });
        let mut leaf = Vec::new();
        leaf.extend_from_slice(&1_u16.to_be_bytes());
        leaf.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        leaf.extend_from_slice(&[0; 8]); // forward and backward links
        let keys: Vec<Vec<u8>> = entries.iter().map(|(key, _)| key.clone()).collect();
        for (key, value) in entries {
            let value = self.block(value);
            let key = self.block(key);
            leaf.extend_from_slice(&value.to_be_bytes());
            leaf.extend_from_slice(&key.to_be_bytes());
        }
        let mut size = BLOCK_SIZE;
        if fixed.is_some() {
            leaf.extend_from_slice(&[0; 4]);
            for key in &keys {
                leaf.extend_from_slice(key);
            }
            size += keys.iter().map(Vec::len).sum::<usize>();
        }
        leaf.resize(leaf.len().max(size), 0);
        let leaf = self.block(leaf);
        let mut header = b"tree".to_vec();
        for value in [1, leaf, BLOCK_SIZE as u32, keys.len() as u32] {
            header.extend_from_slice(&value.to_be_bytes());
        }
        header.push(0); // keys in blocks
        header.extend_from_slice(&fixed.map_or(u32::MAX, |length| length as u32).to_be_bytes());
        header.extend_from_slice(&[0; 4]);
        self.block(header)
    }

    /// A tree whose leaf holds each key inline as a u32 (BITMAPKEYS).
    fn inline_tree(&mut self, mut entries: Vec<(u32, Vec<u8>)>) -> u32 {
        entries.sort_by_key(|(key, _)| *key);
        const BLOCK_SIZE: usize = 1024;
        let mut leaf = Vec::new();
        leaf.extend_from_slice(&1_u16.to_be_bytes());
        leaf.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        leaf.extend_from_slice(&[0; 8]);
        let count = entries.len() as u32;
        for (key, value) in entries {
            let value = self.block(value);
            leaf.extend_from_slice(&value.to_be_bytes());
            leaf.extend_from_slice(&key.to_be_bytes());
        }
        leaf.resize(leaf.len().max(BLOCK_SIZE), 0);
        let leaf = self.block(leaf);
        let mut header = b"tree".to_vec();
        for value in [1, leaf, BLOCK_SIZE as u32, count] {
            header.extend_from_slice(&value.to_be_bytes());
        }
        header.push(1); // keys inline
        header.extend_from_slice(&[0; 8]);
        self.block(header)
    }

    fn variable(&mut self, name: &'static str, block: u32) {
        self.variables.push((name, block));
    }

    /// The file: a 512-byte header, the blocks, the block table, and the
    /// variables in the order they were added, which CoreUI relies on.
    fn finish(self) -> Vec<u8> {
        let mut out = b"BOMStore".to_vec();
        out.extend_from_slice(&1_u32.to_be_bytes());
        out.extend_from_slice(&(self.blocks.len() as u32).to_be_bytes());
        out.resize(512, 0);
        let mut addresses = vec![0_u32];
        for block in &self.blocks[1..] {
            addresses.push(out.len() as u32);
            out.extend_from_slice(block);
        }
        let index_at = out.len();
        out.extend_from_slice(&(self.blocks.len() as u32).to_be_bytes());
        for (address, block) in addresses.iter().zip(&self.blocks) {
            out.extend_from_slice(&address.to_be_bytes());
            out.extend_from_slice(&(block.len() as u32).to_be_bytes());
        }
        let variables_at = out.len();
        out.extend_from_slice(&(self.variables.len() as u32).to_be_bytes());
        for (name, block) in &self.variables {
            out.extend_from_slice(&block.to_be_bytes());
            out.push(name.len() as u8);
            out.extend_from_slice(name.as_bytes());
        }
        let end = out.len();
        for (at, value) in [
            (16, index_at),
            (20, variables_at - index_at),
            (24, variables_at),
            (28, end - variables_at),
        ] {
            out[at..at + 4].copy_from_slice(&(value as u32).to_be_bytes());
        }
        out
    }
}

fn write_car(renditions: &[Rendition], deployment_target: &str) -> Result<Vec<u8>, String> {
    // App icon size records, per (idiom, subtype): size index -> points.
    let mut size_groups: BTreeMap<(u16, u16), (String, BTreeMap<u16, u32>)> = BTreeMap::new();
    for rendition in renditions.iter().filter(|r| r.kind == Kind::AppIcon) {
        let group = size_groups
            .entry((rendition.idiom, rendition.subtype))
            .or_insert_with(|| (rendition.name.clone(), BTreeMap::new()));
        group.1.insert(rendition.icon_index, rendition.icon_points as u32);
    }
    let mut bom = Bom::new();

    let mut header = Vec::with_capacity(436);
    let count = (renditions.len() + size_groups.len()) as u32;
    for value in [0x4354_4152, 970, 17, 0, count] {
        le32(&mut header, value); // 'CTAR', CoreUI version, storage version, timestamp
    }
    padded(&mut header, "@(#)PROGRAM:CoreUI  PROJECT:CoreUI-970.1", 128);
    padded(&mut header, "Ycode", 256);
    header.extend_from_slice(&[0; 16]); // UUID
    for value in [0, 2, SRGB, 2] {
        le32(&mut header, value); // checksum, schema version, color space, key semantics
    }
    let block = bom.block(header);
    bom.variable("CARHEADER", block);

    let mut entries = Vec::new();
    for rendition in renditions {
        let key = rendition_key(
            rendition.scale,
            rendition.idiom,
            rendition.subtype,
            dimension2(rendition),
            identifier(&rendition.name),
            part(rendition.kind),
        );
        entries.push((key, bitmap_csi(rendition)?));
    }
    for ((idiom, subtype), (name, sizes)) in &size_groups {
        let key = rendition_key(1, *idiom, *subtype, 0, identifier(name), PART_ICON_SIZES);
        entries.push((key, icon_sizes_csi(name, sizes)));
    }
    let block = bom.tree(entries);
    bom.variable("RENDITIONS", block);

    let mut assets: BTreeMap<&str, Vec<&Rendition>> = BTreeMap::new();
    for rendition in renditions {
        assets.entry(&rendition.name).or_default().push(rendition);
    }
    let facets = assets
        .iter()
        .map(|(name, list)| {
            let mut value = Vec::new();
            for number in [0, 0, 3, 1, ELEMENT_BITMAP, 2, part(list[0].kind), 17, identifier(name)] {
                le16(&mut value, number); // hot spot, attribute count, pairs
            }
            (name.as_bytes().to_vec(), value)
        })
        .collect();
    let block = bom.tree(facets);
    bom.variable("FACETKEYS", block);

    let block = bom.tree(vec![(b"UIAppearanceAny".to_vec(), 0_u16.to_le_bytes().to_vec())]);
    bom.variable("APPEARANCEKEYS", block);

    let mut key_format = Vec::new();
    for value in [0x6b66_6d74, 0, KEY_FORMAT.len() as u32] {
        le32(&mut key_format, value); // 'kfmt', version, count
    }
    for attribute in KEY_FORMAT {
        le32(&mut key_format, attribute);
    }
    let block = bom.block(key_format);
    bom.variable("KEYFORMAT", block);

    let mut metadata = b"META".to_vec();
    metadata.resize(256, 0);
    for text in [deployment_target, "ios", "Ycode"] {
        metadata.extend_from_slice(&[0; 4]);
        padded(&mut metadata, text, 252);
    }
    metadata.extend_from_slice(&[0; 4]);
    let block = bom.block(metadata);
    bom.variable("EXTENDED_METADATA", block);

    if !assets.is_empty() {
        let descriptors = assets
            .iter()
            .map(|(name, list)| {
                let app_icon = list[0].kind == Kind::AppIcon;
                let idioms = list.iter().fold(0_u32, |mask, r| mask | 1 << r.idiom);
                // Size records are keyed with size index 0.
                let indexes = list.iter().fold(u32::from(app_icon), |mask, r| mask | 1 << dimension2(r));
                let mut value = Vec::new();
                for number in [1, 0, KEY_FORMAT.len() as u32 * 4 + 4, KEY_FORMAT.len() as u32, u32::MAX, 1] {
                    le32(&mut value, number);
                }
                le32(&mut value, if app_icon { 0x0e } else { 0x04 });
                le32(&mut value, idioms);
                le16(&mut value, 1);
                le16(&mut value, u16::from(app_icon));
                le32(&mut value, indexes);
                le32(&mut value, 1); // dimension1 is always 0
                for _ in 0..3 {
                    le32(&mut value, u32::MAX);
                }
                (u32::from(identifier(name)), value)
            })
            .collect();
        let block = bom.inline_tree(descriptors);
        bom.variable("BITMAPKEYS", block);
    }
    Ok(bom.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn be32(bytes: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    /// The BOM's named variables, as (name, block bytes).
    fn variables(car: &[u8]) -> Vec<(String, Vec<u8>)> {
        let block = |id: u32| {
            let entry = be32(car, 16) as usize + 4 + id as usize * 8;
            let (at, len) = (be32(car, entry) as usize, be32(car, entry + 4) as usize);
            car[at..at + len].to_vec()
        };
        let mut at = be32(car, 24) as usize;
        let count = be32(car, at);
        at += 4;
        (0..count)
            .map(|_| {
                let id = be32(car, at);
                let len = car[at + 4] as usize;
                let name = String::from_utf8(car[at + 5..at + 5 + len].to_vec()).unwrap();
                at += 5 + len;
                (name, block(id))
            })
            .collect()
    }

    #[test]
    fn writes_a_multi_size_app_icon_and_an_image() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("Assets.xcassets");
        let icon = catalog.join("AppIcon.appiconset");
        let launch = catalog.join("LaunchImage.imageset");
        fs::create_dir_all(&icon).unwrap();
        fs::create_dir_all(&launch).unwrap();
        fs::write(
            icon.join("Contents.json"),
            r#"{"images": [
                {"size": "60x60", "idiom": "iphone", "filename": "i60@2x.png", "scale": "2x"},
                {"size": "60x60", "idiom": "iphone", "filename": "i60@3x.png", "scale": "3x"},
                {"size": "76x76", "idiom": "ipad", "filename": "i76.png", "scale": "1x"},
                {"size": "1024x1024", "idiom": "ios-marketing", "filename": "i1024.png", "scale": "1x"}
            ]}"#,
        )
        .unwrap();
        for (name, size) in [("i60@2x.png", 120), ("i60@3x.png", 180), ("i76.png", 76), ("i1024.png", 1024)] {
            fs::write(icon.join(name), png(size, size, [255, 0, 0, 255])).unwrap();
        }
        fs::write(
            launch.join("Contents.json"),
            r#"{"images": [{"idiom": "universal", "filename": "l.png", "scale": "1x"}]}"#,
        )
        .unwrap();
        fs::write(launch.join("l.png"), png(3, 2, [0, 0, 255, 128])).unwrap();

        let compiled = compile(&catalog, "AppIcon", "15.0").unwrap();
        let car = &compiled.car;
        assert_eq!(&car[..8], b"BOMStore");
        let vars = variables(car);
        let names: Vec<&str> = vars.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            ["CARHEADER", "RENDITIONS", "FACETKEYS", "APPEARANCEKEYS", "KEYFORMAT", "EXTENDED_METADATA", "BITMAPKEYS"]
        );
        let header = &vars[0].1;
        assert_eq!(header.len(), 436);
        assert_eq!(&header[..4], b"RATC");
        // 5 bitmaps (with the 60 pt @3x copy), 1 image, 4 size records:
        // iPhone, iPhone subtype 1792, iPad, store.
        assert_eq!(u32::from_le_bytes(header[16..20].try_into().unwrap()), 10);
        assert_eq!(vars[5].1.len(), 1028);
        // RENDITIONS: fixed 20-byte keys, given in the header.
        let tree = &vars[1].1;
        assert_eq!((&tree[..4], tree.len()), (&b"tree"[..], 29));
        assert_eq!(be32(tree, 16), 10);
        assert_eq!(be32(tree, 21), 20);
        // FACETKEYS keys differ in length.
        assert_eq!(be32(&vars[2].1, 21), u32::MAX);
        // The key format.
        let kfmt = &vars[4].1;
        assert_eq!(&kfmt[..4], b"tmfk");
        assert_eq!(kfmt.len(), 12 + 40);

        assert_eq!(compiled.info_plist["CFBundleIconName"].as_string(), Some("AppIcon"));
        let primary = compiled.info_plist["CFBundleIcons"].as_dictionary().unwrap()["CFBundlePrimaryIcon"]
            .as_dictionary()
            .unwrap();
        assert_eq!(
            primary["CFBundleIconFiles"].as_array().unwrap(),
            &vec![plist::Value::String("AppIcon60x60".into())]
        );
        let loose: Vec<&str> = compiled.loose_files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(loose, ["AppIcon60x60@2x.png", "AppIcon60x60@3x.png", "AppIcon76x76.png", "AppIcon1024x1024.png"]);
    }

    #[test]
    fn stores_a_single_size_icon_once_per_idiom() {
        let dir = tempfile::tempdir().unwrap();
        let icon = dir.path().join("AppIcon.appiconset");
        fs::create_dir_all(&icon).unwrap();
        fs::write(
            icon.join("Contents.json"),
            r#"{"images": [{"filename": "icon.png", "idiom": "universal", "platform": "ios", "size": "1024x1024"}]}"#,
        )
        .unwrap();
        fs::write(icon.join("icon.png"), png(1024, 1024, [10, 200, 30, 255])).unwrap();
        let compiled = compile(dir.path(), "AppIcon", "15.0").unwrap();
        let header = &variables(&compiled.car)[0].1;
        // The master for iPhone and iPad, and their two size records.
        assert_eq!(u32::from_le_bytes(header[16..20].try_into().unwrap()), 4);
        assert_eq!(compiled.loose_files.len(), 15);
        let names: Vec<&str> = compiled.loose_files.iter().map(|(name, _)| name.as_str()).collect();
        assert!(names.contains(&"AppIcon60x60@2x.png") && names.contains(&"AppIcon83.5x83.5@2x.png"));
        let (_, icon120) = compiled.loose_files.iter().find(|(name, _)| name == "AppIcon60x60@2x.png").unwrap();
        assert_eq!(image::load_from_memory(icon120).unwrap().width(), 120);
    }

    #[test]
    fn bitmap_rows_are_padded_and_premultiplied() {
        let rendition = Rendition {
            name: "Dot".into(),
            file_name: "dot.png".into(),
            kind: Kind::Image,
            idiom: IDIOM_UNIVERSAL,
            scale: 1,
            width: 3,
            height: 1,
            bgra: decode_png(&png(3, 1, [200, 100, 50, 128]), "dot").unwrap().2,
            icon_index: 0,
            icon_points: 0.0,
            subtype: 0,
        };
        assert_eq!(&rendition.bgra[..4], &[25, 50, 100, 128]);
        let csi = bitmap_csi(&rendition).unwrap();
        assert_eq!(&csi[..4], b"ISTC");
        assert_eq!(bytes_per_row(3), 32);
        assert_eq!(bytes_per_row(180), 736);
        // The bytes-per-row TLV is the last of the five.
        let tlv_length = u32::from_le_bytes(csi[168..172].try_into().unwrap()) as usize;
        let last = 184 + tlv_length - 4;
        assert_eq!(u32::from_le_bytes(csi[last..last + 4].try_into().unwrap()), 32);
        let body = &csi[184 + tlv_length..];
        assert_eq!(&body[..4], b"MLEC");
        assert_eq!(u32::from_le_bytes(body[4..8].try_into().unwrap()), 1);
        let compressed_len = u32::from_le_bytes(body[32..36].try_into().unwrap()) as usize;
        let mut rows = Vec::new();
        lzfse_rust::decode_bytes(&body[36..36 + compressed_len], &mut rows).unwrap();
        assert_eq!(rows.len(), 32);
        assert_eq!(&rows[..4], &[25, 50, 100, 128]);
        assert!(rows[12..].iter().all(|&b| b == 0));
    }

    #[test]
    fn identifiers_match_actool_for_app_icon() {
        assert_eq!(identifier("AppIcon"), 6849);
        assert_eq!(identifier("LaunchImage"), identifier("LaunchImage"));
        assert_ne!(identifier("LaunchImage"), identifier("Other"));
    }
}
