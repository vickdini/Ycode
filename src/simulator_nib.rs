//! Minimal Apple `NIBArchive` and compiled `.storyboardc` entry-point parser.

use std::{fs, path::Path};

const MAX_NIB_BYTES: usize = 16 * 1024 * 1024;
const MAX_NIB_ENTRIES: usize = 262_144;

const NIB_MAGIC: &[u8; 10] = b"NIBArchive";

enum NibValue<'a> {
    Bytes(&'a [u8]),
    ObjRef(usize),
    Other,
}

struct NibObject<'a> {
    class_name: &'a str,
    values: &'a [(&'a str, NibValue<'a>)],
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or("Truncated NIBArchive header.")?;
    Ok(u32::from_le_bytes(slice.try_into().unwrap()))
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<usize, String> {
    let mut value = 0_usize;
    let mut shift = 0_u32;
    loop {
        let &byte = bytes.get(*pos).ok_or("Truncated NIBArchive varint.")?;
        *pos += 1;
        if shift >= usize::BITS {
            return Err("NIBArchive varint overflow.".into());
        }
        value |= usize::from(byte & 0x7f) << shift;
        if byte & 0x80 != 0 {
            return Ok(value);
        }
        shift += 7;
    }
}

/// Extract the designated root view controller class name from a compiled `.nib` (`NIBArchive`).
pub fn entry_view_controller_class(nib_bytes: &[u8]) -> Result<Option<String>, String> {
    if nib_bytes.len() > MAX_NIB_BYTES {
        return Err("NIBArchive exceeds the size budget.".into());
    }
    if nib_bytes.get(..10) != Some(NIB_MAGIC.as_slice()) || nib_bytes.len() < 50 {
        return Err("Invalid NIBArchive magic or header.".into());
    }
    let obj_count = read_u32(nib_bytes, 18)? as usize;
    let obj_offset = read_u32(nib_bytes, 22)? as usize;
    let key_count = read_u32(nib_bytes, 26)? as usize;
    let key_offset = read_u32(nib_bytes, 30)? as usize;
    let val_count = read_u32(nib_bytes, 34)? as usize;
    let val_offset = read_u32(nib_bytes, 38)? as usize;
    let cls_count = read_u32(nib_bytes, 42)? as usize;
    let cls_offset = read_u32(nib_bytes, 46)? as usize;

    if [obj_count, key_count, val_count, cls_count]
        .into_iter()
        .any(|count| count > MAX_NIB_ENTRIES || count > nib_bytes.len())
    {
        return Err("NIBArchive entry count exceeds the size budget.".into());
    }

    let mut pos = cls_offset;
    let mut classes = Vec::with_capacity(cls_count);
    for _ in 0..cls_count {
        let name_len = read_varint(nib_bytes, &mut pos)?;
        let extra_count = read_varint(nib_bytes, &mut pos)?;
        pos = pos
            .checked_add(
                extra_count
                    .checked_mul(4)
                    .ok_or("NIBArchive class overflow.")?,
            )
            .ok_or("NIBArchive class overflow.")?;
        let raw = nib_bytes
            .get(
                pos..pos
                    .checked_add(name_len)
                    .ok_or("NIBArchive class length overflow.")?,
            )
            .ok_or("Truncated NIBArchive class name.")?;
        pos += name_len;
        let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);
        let name = std::str::from_utf8(trimmed).map_err(|_| "Non-UTF-8 NIBArchive class name.")?;
        classes.push(name);
    }

    pos = key_offset;
    let mut keys = Vec::with_capacity(key_count);
    for _ in 0..key_count {
        let key_len = read_varint(nib_bytes, &mut pos)?;
        let raw = nib_bytes
            .get(
                pos..pos
                    .checked_add(key_len)
                    .ok_or("NIBArchive key length overflow.")?,
            )
            .ok_or("Truncated NIBArchive key.")?;
        pos += key_len;
        let name = std::str::from_utf8(raw).map_err(|_| "Non-UTF-8 NIBArchive key.")?;
        keys.push(name);
    }

    pos = val_offset;
    let mut raw_values = Vec::with_capacity(val_count);
    for _ in 0..val_count {
        let key_idx = read_varint(nib_bytes, &mut pos)?;
        let key = *keys.get(key_idx).ok_or("Invalid NIBArchive key index.")?;
        let &kind = nib_bytes
            .get(pos)
            .ok_or("Truncated NIBArchive value type.")?;
        pos += 1;
        let value = match kind {
            0 => {
                pos += 1;
                NibValue::Other
            }
            1 => {
                pos += 2;
                NibValue::Other
            }
            2 | 6 => {
                pos += 4;
                NibValue::Other
            }
            3 | 7 => {
                pos += 8;
                NibValue::Other
            }
            4 | 5 | 9 => NibValue::Other,
            8 => {
                let len = read_varint(nib_bytes, &mut pos)?;
                let data = nib_bytes
                    .get(
                        pos..pos
                            .checked_add(len)
                            .ok_or("NIBArchive byte length overflow.")?,
                    )
                    .ok_or("Truncated NIBArchive byte slice.")?;
                pos += len;
                NibValue::Bytes(data)
            }
            10 => {
                let target = read_u32(nib_bytes, pos)? as usize;
                pos += 4;
                NibValue::ObjRef(target)
            }
            _ => return Err(format!("Unsupported NIBArchive value type {kind}.")),
        };
        if pos > nib_bytes.len() {
            return Err("Truncated NIBArchive value.".into());
        }
        raw_values.push((key, value));
    }

    pos = obj_offset;
    let mut objects = Vec::with_capacity(obj_count);
    let mut remaining_references = 1_048_576_usize;
    for _ in 0..obj_count {
        let cls_idx = read_varint(nib_bytes, &mut pos)?;
        let val_start = read_varint(nib_bytes, &mut pos)?;
        let val_len = read_varint(nib_bytes, &mut pos)?;
        let class_name = classes
            .get(cls_idx)
            .ok_or("Invalid NIBArchive class index.")?;
        let end = val_start
            .checked_add(val_len)
            .filter(|&end| end <= raw_values.len())
            .ok_or("NIBArchive object value slice out of bounds.")?;
        remaining_references = remaining_references
            .checked_sub(val_len)
            .ok_or("NIBArchive object references exceed the parser budget.")?;
        objects.push(NibObject {
            class_name,
            values: &raw_values[val_start..end],
        });
    }

    let resolve_string = |idx: usize| -> Option<String> {
        let obj = objects.get(idx)?;
        obj.values.iter().find_map(|(k, v)| match (*k, v) {
            ("NS.bytes", NibValue::Bytes(bytes)) => {
                let trimmed = bytes.strip_suffix(&[0]).unwrap_or(bytes);
                std::str::from_utf8(trimmed).ok().map(str::to_owned)
            }
            _ => None,
        })
    };

    for obj in &objects {
        if obj.class_name == "UIClassSwapper"
            && let Some(name) = obj.values.iter().find_map(|(k, v)| match (*k, v) {
                ("UIClassName", NibValue::ObjRef(idx)) => resolve_string(*idx),
                _ => None,
            })
        {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// Resolve the designated root view controller class name from an app bundle's main storyboard.
pub fn main_storyboard_controller_class(
    bundle_dir: &Path,
    info_plist: &plist::Dictionary,
) -> Result<Option<String>, String> {
    let Some(storyboard_name) = info_plist
        .get("UIMainStoryboardFile")
        .and_then(plist::Value::as_string)
    else {
        return Ok(None);
    };
    storyboard_controller_class(bundle_dir, storyboard_name)
}

pub fn storyboard_controller_class(
    bundle_dir: &Path,
    storyboard_name: &str,
) -> Result<Option<String>, String> {
    let simple_name = |name: &str| {
        !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', ':'])
    };
    if !simple_name(storyboard_name) {
        return Err("Invalid storyboard resource name.".into());
    }
    let root = fs::canonicalize(bundle_dir)
        .map_err(|error| format!("Could not resolve storyboard bundle: {error}"))?;
    let dir_name = format!("{storyboard_name}.storyboardc");
    let candidates = [
        bundle_dir.join("Base.lproj").join(&dir_name),
        bundle_dir.join(&dir_name),
    ];
    let Some(storyboard_dir) = candidates.into_iter().find(|path| path.is_dir()) else {
        return Ok(None);
    };
    let storyboard_dir = fs::canonicalize(storyboard_dir)
        .map_err(|error| format!("Could not resolve storyboard directory: {error}"))?;
    let plist_path = fs::canonicalize(storyboard_dir.join("Info.plist"))
        .map_err(|error| format!("Could not resolve storyboard Info.plist: {error}"))?;
    if !storyboard_dir.starts_with(&root) || !plist_path.starts_with(&storyboard_dir) {
        return Err("Storyboard resources resolve outside the app bundle.".into());
    }
    let sb_plist = plist::Value::from_file(plist_path)
        .map_err(|error| format!("Could not read storyboard Info.plist: {error}"))?;
    let Some(sb_dict) = sb_plist.as_dictionary() else {
        return Ok(None);
    };
    let Some(entry_id) = sb_dict
        .get("UIStoryboardDesignatedEntryPointIdentifier")
        .and_then(plist::Value::as_string)
    else {
        return Ok(None);
    };
    let nib_name = sb_dict
        .get("UIViewControllerIdentifiersToNibNames")
        .and_then(plist::Value::as_dictionary)
        .and_then(|map| map.get(entry_id))
        .and_then(plist::Value::as_string)
        .unwrap_or(entry_id);
    if !simple_name(nib_name) {
        return Err("Invalid storyboard nib resource name.".into());
    }
    let nib_path = storyboard_dir.join(format!("{nib_name}.nib"));
    if !nib_path.is_file() {
        return Ok(None);
    }
    let nib_path = fs::canonicalize(nib_path)
        .map_err(|error| format!("Could not resolve storyboard nib: {error}"))?;
    if !nib_path.starts_with(&storyboard_dir)
        || fs::metadata(&nib_path)
            .map_err(|error| error.to_string())?
            .len()
            > MAX_NIB_BYTES as u64
    {
        return Err("Storyboard nib is outside its directory or exceeds the size budget.".into());
    }
    let bytes = fs::read(&nib_path).map_err(|error| {
        format!(
            "Could not read storyboard nib {}: {error}",
            nib_path.display()
        )
    })?;
    entry_view_controller_class(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut n: usize, out: &mut Vec<u8>) {
        loop {
            let mut byte = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                byte |= 0x80;
                out.push(byte);
                break;
            }
            out.push(byte);
        }
    }

    #[test]
    fn rejects_archive_counts_larger_than_the_input() {
        let mut header = [0; 50];
        header[..10].copy_from_slice(NIB_MAGIC);
        header[18..22].copy_from_slice(&u32::MAX.to_le_bytes());
        let error = entry_view_controller_class(&header).unwrap_err();
        assert!(error.contains("entry count"));
    }

    #[test]
    fn rejects_storyboard_resource_paths_with_directory_components() {
        let dir = tempfile::tempdir().unwrap();
        let mut info = plist::Dictionary::new();
        info.insert(
            "UIMainStoryboardFile".into(),
            plist::Value::String("../Main".into()),
        );
        let error = main_storyboard_controller_class(dir.path(), &info).unwrap_err();
        assert!(error.contains("resource name"));
    }

    #[test]
    fn extracts_custom_view_controller_class_from_nib_archive() {
        let mut objects = Vec::new();
        // obj 0: UIClassSwapper, values [0..1)
        encode_varint(0, &mut objects);
        encode_varint(0, &mut objects);
        encode_varint(1, &mut objects);
        // obj 1: NSString, values [1..2)
        encode_varint(1, &mut objects);
        encode_varint(1, &mut objects);
        encode_varint(1, &mut objects);

        let mut keys = Vec::new();
        for key in ["UIClassName", "NS.bytes"] {
            encode_varint(key.len(), &mut keys);
            keys.extend_from_slice(key.as_bytes());
        }

        let mut values = Vec::new();
        // val 0: UIClassName -> objref 1
        encode_varint(0, &mut values);
        values.push(10);
        values.extend_from_slice(&1_u32.to_le_bytes());
        // val 1: NS.bytes -> "FlutterViewController"
        encode_varint(1, &mut values);
        values.push(8);
        let class_bytes = b"FlutterViewController";
        encode_varint(class_bytes.len(), &mut values);
        values.extend_from_slice(class_bytes);

        let mut classes = Vec::new();
        for cls in ["UIClassSwapper\0", "NSString\0"] {
            encode_varint(cls.len(), &mut classes);
            encode_varint(0, &mut classes);
            classes.extend_from_slice(cls.as_bytes());
        }

        let obj_off = 50_u32;
        let key_off = obj_off + objects.len() as u32;
        let val_off = key_off + keys.len() as u32;
        let cls_off = val_off + values.len() as u32;

        let mut buf = Vec::new();
        buf.extend_from_slice(NIB_MAGIC);
        for word in [1_u32, 10, 2, obj_off, 2, key_off, 2, val_off, 2, cls_off] {
            buf.extend_from_slice(&word.to_le_bytes());
        }
        buf.extend_from_slice(&objects);
        buf.extend_from_slice(&keys);
        buf.extend_from_slice(&values);
        buf.extend_from_slice(&classes);

        assert_eq!(
            entry_view_controller_class(&buf).unwrap(),
            Some("FlutterViewController".into())
        );
    }
}
