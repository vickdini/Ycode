//! The attribute dictionaries `NSFileManager` returns for an item
//! (`attributesOfItemAtPath:error:`) and for the file system that holds it
//! (`attributesOfFileSystemForPath:error:`), and the `NSDictionary` accessors
//! that read them (`fileSize`, `fileModificationDate`, ...).
//!
//! Item attributes come from what `stat` reports for the path. The file system
//! is the app container, whose capacity is the space Ycode lets the app write
//! before writes fail with `ENOSPC`.

use crate::simulator_container::{S_IFCHR, S_IFDIR, S_IFREG, StatInfo};

const S_IFMT: u16 = 0o170000;

/// An attribute value: a number, a date in seconds since 1970, or a string.
#[derive(Clone, Debug, PartialEq)]
pub enum AttributeValue {
    Int(i64),
    Date(f64),
    Text(&'static [u8]),
}

/// The attribute keys and values Foundation exports as `NSString` constants.
pub const STRING_GLOBALS: &[(&str, &[u8])] = &[
    ("_NSFileType", b"NSFileType"),
    ("_NSFileTypeDirectory", b"NSFileTypeDirectory"),
    ("_NSFileTypeRegular", b"NSFileTypeRegular"),
    ("_NSFileTypeSymbolicLink", b"NSFileTypeSymbolicLink"),
    ("_NSFileTypeCharacterSpecial", b"NSFileTypeCharacterSpecial"),
    ("_NSFileTypeUnknown", b"NSFileTypeUnknown"),
    ("_NSFileSize", b"NSFileSize"),
    ("_NSFileModificationDate", b"NSFileModificationDate"),
    ("_NSFileCreationDate", b"NSFileCreationDate"),
    ("_NSFilePosixPermissions", b"NSFilePosixPermissions"),
    ("_NSFileReferenceCount", b"NSFileReferenceCount"),
    ("_NSFileSystemNumber", b"NSFileSystemNumber"),
    ("_NSFileSystemFileNumber", b"NSFileSystemFileNumber"),
    ("_NSFileOwnerAccountID", b"NSFileOwnerAccountID"),
    ("_NSFileGroupOwnerAccountID", b"NSFileGroupOwnerAccountID"),
    ("_NSFileExtensionHidden", b"NSFileExtensionHidden"),
    ("_NSFileSystemSize", b"NSFileSystemSize"),
    ("_NSFileSystemFreeSize", b"NSFileSystemFreeSize"),
    ("_NSFileSystemNodes", b"NSFileSystemNodes"),
    ("_NSFileSystemFreeNodes", b"NSFileSystemFreeNodes"),
];

/// The device number `stat` reports for every guest file.
const FILE_SYSTEM_NUMBER: i64 = 1;
/// Bytes per file system node, for the node counts.
const NODE_BYTES: u64 = 4096;

fn seconds(time_ns: u64) -> f64 {
    time_ns as f64 / 1e9
}

/// `attributesOfItemAtPath:error:` for an item `stat` describes.
pub fn item_attributes(info: &StatInfo) -> Vec<(&'static [u8], AttributeValue)> {
    let kind: &'static [u8] = match info.mode & S_IFMT {
        S_IFDIR => b"NSFileTypeDirectory",
        S_IFREG => b"NSFileTypeRegular",
        S_IFCHR => b"NSFileTypeCharacterSpecial",
        _ => b"NSFileTypeUnknown",
    };
    vec![
        (b"NSFileType", AttributeValue::Text(kind)),
        (b"NSFileSize", AttributeValue::Int(info.size as i64)),
        (b"NSFileModificationDate", AttributeValue::Date(seconds(info.mtime_ns))),
        (b"NSFileCreationDate", AttributeValue::Date(seconds(info.created_ns))),
        (b"NSFilePosixPermissions", AttributeValue::Int(i64::from(info.mode & 0o7777))),
        (b"NSFileReferenceCount", AttributeValue::Int(i64::from(info.nlink))),
        (b"NSFileSystemNumber", AttributeValue::Int(FILE_SYSTEM_NUMBER)),
        (b"NSFileSystemFileNumber", AttributeValue::Int(info.ino as i64)),
        (b"NSFileOwnerAccountID", AttributeValue::Int(i64::from(info.uid))),
        (b"NSFileGroupOwnerAccountID", AttributeValue::Int(i64::from(info.uid))),
        (b"NSFileExtensionHidden", AttributeValue::Int(0)),
    ]
}

/// `attributesOfFileSystemForPath:error:` for a container that can hold
/// `capacity` bytes and holds `used`.
pub fn file_system_attributes(capacity: u64, used: u64) -> Vec<(&'static [u8], AttributeValue)> {
    let free = capacity.saturating_sub(used);
    vec![
        (b"NSFileSystemSize", AttributeValue::Int(capacity as i64)),
        (b"NSFileSystemFreeSize", AttributeValue::Int(free as i64)),
        (b"NSFileSystemNodes", AttributeValue::Int((capacity / NODE_BYTES) as i64)),
        (b"NSFileSystemFreeNodes", AttributeValue::Int((free / NODE_BYTES) as i64)),
        (b"NSFileSystemNumber", AttributeValue::Int(FILE_SYSTEM_NUMBER)),
    ]
}

/// The attribute key an `NSDictionary` file attribute accessor reads, and
/// whether it returns the number as an integer rather than an object.
pub fn accessor_key(selector: &[u8]) -> Option<(&'static [u8], bool)> {
    Some(match selector {
        b"fileSize" => (b"NSFileSize", true),
        b"filePosixPermissions" => (b"NSFilePosixPermissions", true),
        b"fileSystemNumber" => (b"NSFileSystemNumber", true),
        b"fileSystemFileNumber" => (b"NSFileSystemFileNumber", true),
        b"fileExtensionHidden" => (b"NSFileExtensionHidden", true),
        b"fileModificationDate" => (b"NSFileModificationDate", false),
        b"fileCreationDate" => (b"NSFileCreationDate", false),
        b"fileType" => (b"NSFileType", false),
        b"fileOwnerAccountID" => (b"NSFileOwnerAccountID", false),
        b"fileGroupOwnerAccountID" => (b"NSFileGroupOwnerAccountID", false),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(entries: &'a [(&[u8], AttributeValue)], key: &[u8]) -> &'a AttributeValue {
        &entries.iter().find(|(name, _)| *name == key).unwrap().1
    }

    #[test]
    fn items_report_what_stat_reports() {
        let info = StatInfo {
            mode: S_IFREG | 0o644,
            ino: 42,
            nlink: 1,
            size: 1234,
            mtime_ns: 1_760_000_005_500_000_000,
            created_ns: 1_760_000_000_000_000_000,
            uid: 501,
        };
        let entries = item_attributes(&info);
        assert_eq!(value(&entries, b"NSFileType"), &AttributeValue::Text(b"NSFileTypeRegular"));
        assert_eq!(value(&entries, b"NSFileSize"), &AttributeValue::Int(1234));
        assert_eq!(value(&entries, b"NSFilePosixPermissions"), &AttributeValue::Int(0o644));
        assert_eq!(value(&entries, b"NSFileModificationDate"), &AttributeValue::Date(1_760_000_005.5));
        assert_eq!(value(&entries, b"NSFileCreationDate"), &AttributeValue::Date(1_760_000_000.0));
        assert_eq!(value(&entries, b"NSFileSystemFileNumber"), &AttributeValue::Int(42));
        let directory = item_attributes(&StatInfo::directory());
        assert_eq!(value(&directory, b"NSFileType"), &AttributeValue::Text(b"NSFileTypeDirectory"));
    }

    #[test]
    fn the_file_system_is_the_container() {
        let entries = file_system_attributes(256 << 20, 1 << 20);
        assert_eq!(value(&entries, b"NSFileSystemSize"), &AttributeValue::Int(256 << 20));
        assert_eq!(value(&entries, b"NSFileSystemFreeSize"), &AttributeValue::Int(255 << 20));
        assert_eq!(value(&entries, b"NSFileSystemFreeNodes"), &AttributeValue::Int(255 * 256));
        let full = file_system_attributes(10, 20);
        assert_eq!(value(&full, b"NSFileSystemFreeSize"), &AttributeValue::Int(0));
    }

    #[test]
    fn every_key_is_exported() {
        let keys: Vec<&[u8]> = STRING_GLOBALS.iter().map(|(_, value)| *value).collect();
        let item = item_attributes(&StatInfo::directory());
        for (key, _) in item.iter().chain(&file_system_attributes(1, 0)) {
            assert!(keys.contains(key), "{}", String::from_utf8_lossy(key));
        }
        for selector in [&b"fileSize"[..], b"fileModificationDate", b"fileType"] {
            assert!(keys.contains(&accessor_key(selector).unwrap().0));
        }
    }
}
