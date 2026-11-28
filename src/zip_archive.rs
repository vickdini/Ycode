//! Reads zip archives: the Flutter engine artifacts Ycode downloads and its
//! Flutter launcher shells. Supports stored and deflated entries in archives
//! up to 4 GiB without ZIP64, which is what these use.

use std::path::{Component, Path, PathBuf};

const END_OF_CENTRAL_DIRECTORY: u32 = 0x0605_4b50;
const CENTRAL_DIRECTORY_ENTRY: u32 = 0x0201_4b50;
const LOCAL_HEADER: u32 = 0x0403_4b50;
/// The largest entry Ycode inflates, in bytes.
const MAX_ENTRY: usize = 512 * 1024 * 1024;

/// One file or directory in an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    method: u16,
    compressed_size: usize,
    size: usize,
    header_offset: usize,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.name.ends_with('/')
    }
}

pub struct Archive<'a> {
    bytes: &'a [u8],
    pub entries: Vec<Entry>,
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, String> {
    bytes
        .get(offset..offset + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "The zip archive is truncated.".to_owned())
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    bytes
        .get(offset..offset + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "The zip archive is truncated.".to_owned())
}

impl<'a> Archive<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self, String> {
        // The end record is the last 22 bytes, before a comment of up to 64 KiB.
        let lowest = bytes.len().saturating_sub(22 + 0xffff);
        let end = (lowest..=bytes.len().saturating_sub(22))
            .rev()
            .find(|&offset| u32_at(bytes, offset) == Ok(END_OF_CENTRAL_DIRECTORY))
            .ok_or("Not a zip archive.")?;
        let count = usize::from(u16_at(bytes, end + 10)?);
        let mut offset = u32_at(bytes, end + 16)? as usize;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            if u32_at(bytes, offset)? != CENTRAL_DIRECTORY_ENTRY {
                return Err("The zip archive's central directory is corrupt.".into());
            }
            let name_len = usize::from(u16_at(bytes, offset + 28)?);
            let extra_len = usize::from(u16_at(bytes, offset + 30)?);
            let comment_len = usize::from(u16_at(bytes, offset + 32)?);
            let name = bytes
                .get(offset + 46..offset + 46 + name_len)
                .ok_or("The zip archive is truncated.")?;
            entries.push(Entry {
                name: String::from_utf8_lossy(name).into_owned(),
                method: u16_at(bytes, offset + 10)?,
                compressed_size: u32_at(bytes, offset + 20)? as usize,
                size: u32_at(bytes, offset + 24)? as usize,
                header_offset: u32_at(bytes, offset + 42)? as usize,
            });
            offset += 46 + name_len + extra_len + comment_len;
        }
        Ok(Self { bytes, entries })
    }

    /// The uncompressed contents of `entry`.
    pub fn read(&self, entry: &Entry) -> Result<Vec<u8>, String> {
        let header = entry.header_offset;
        if u32_at(self.bytes, header)? != LOCAL_HEADER {
            return Err(format!("The zip entry {} is corrupt.", entry.name));
        }
        let start = header
            + 30
            + usize::from(u16_at(self.bytes, header + 26)?)
            + usize::from(u16_at(self.bytes, header + 28)?);
        let data = self
            .bytes
            .get(start..start + entry.compressed_size)
            .ok_or("The zip archive is truncated.")?;
        let contents = match entry.method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, MAX_ENTRY)
                .map_err(|_| format!("Could not inflate {}.", entry.name))?,
            method => {
                return Err(format!(
                    "The zip entry {} uses unsupported compression method {method}.",
                    entry.name
                ));
            }
        };
        if contents.len() != entry.size {
            return Err(format!("The zip entry {} has the wrong size.", entry.name));
        }
        Ok(contents)
    }

    /// Extracts the entries under `prefix` into `destination`, without the
    /// prefix. Returns how many files it wrote.
    pub fn extract(&self, prefix: &str, destination: &Path) -> Result<usize, String> {
        let mut written = 0;
        for entry in &self.entries {
            let Some(relative) = entry.name.strip_prefix(prefix) else {
                continue;
            };
            let relative = safe_relative(relative)
                .ok_or_else(|| format!("The zip entry {} escapes its folder.", entry.name))?;
            let path = destination.join(relative);
            if entry.is_dir() {
                std::fs::create_dir_all(&path)
                    .map_err(|error| format!("Could not create {}: {error}", path.display()))?;
                continue;
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
            }
            std::fs::write(&path, self.read(entry)?)
                .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
            written += 1;
        }
        Ok(written)
    }
}

/// A relative path made of normal components only.
fn safe_relative(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    path.components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
        .then(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zip with a directory, a stored file, and a deflated one, as
    /// `ditto -c -k` and Python's zipfile write them.
    fn sample() -> Vec<u8> {
        fn entry(name: &str, method: u16, data: &[u8], size: usize) -> (Vec<u8>, Vec<u8>) {
            let mut local = Vec::new();
            local.extend_from_slice(&LOCAL_HEADER.to_le_bytes());
            local.extend_from_slice(&[20, 0, 0, 0]);
            local.extend_from_slice(&method.to_le_bytes());
            local.extend_from_slice(&[0; 8]); // time, date, crc
            local.extend_from_slice(&(data.len() as u32).to_le_bytes());
            local.extend_from_slice(&(size as u32).to_le_bytes());
            local.extend_from_slice(&(name.len() as u16).to_le_bytes());
            local.extend_from_slice(&0_u16.to_le_bytes());
            local.extend_from_slice(name.as_bytes());
            local.extend_from_slice(data);
            let mut central = Vec::new();
            central.extend_from_slice(&CENTRAL_DIRECTORY_ENTRY.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 8]);
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(size as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            // Extra and comment lengths, disk, attributes, then the local
            // header's offset, which the caller fills in.
            central.extend_from_slice(&[0; 16]);
            central.extend_from_slice(name.as_bytes());
            (local, central)
        }
        let text = b"hello hello hello hello";
        let deflated = miniz_oxide::deflate::compress_to_vec(text, 6);
        let parts = [
            entry("a/", 0, b"", 0),
            entry("a/stored.txt", 0, b"plain", 5),
            entry("a/b/deflated.txt", 8, &deflated, text.len()),
            entry("../escape", 0, b"x", 1),
        ];
        let mut bytes = Vec::new();
        let mut centrals = Vec::new();
        for (local, mut central) in parts {
            let offset = bytes.len() as u32;
            central.splice(42..46, offset.to_le_bytes());
            bytes.extend(local);
            centrals.extend(central);
        }
        let directory = bytes.len() as u32;
        bytes.extend_from_slice(&centrals);
        bytes.extend_from_slice(&END_OF_CENTRAL_DIRECTORY.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0, 4, 0, 4, 0]);
        bytes.extend_from_slice(&(centrals.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&directory.to_le_bytes());
        bytes.extend_from_slice(&0_u16.to_le_bytes());
        bytes
    }

    #[test]
    fn extracts_stored_and_deflated_entries_under_a_prefix() {
        let bytes = sample();
        let archive = Archive::new(&bytes).unwrap();
        assert_eq!(archive.entries.len(), 4);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(archive.extract("a/", dir.path()).unwrap(), 2);
        assert_eq!(std::fs::read(dir.path().join("stored.txt")).unwrap(), b"plain");
        assert_eq!(
            std::fs::read(dir.path().join("b/deflated.txt")).unwrap(),
            b"hello hello hello hello"
        );
        assert!(archive.extract("", dir.path()).unwrap_err().contains("escapes"));
        assert!(Archive::new(b"not a zip").is_err());
    }
}
