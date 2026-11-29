//! Reads zip archives: the Flutter engine artifacts Ycode downloads and its
//! Flutter launcher shells. [`Writer`] writes the IPAs of iOS release builds. Supports stored and deflated entries in archives
//! up to 4 GiB without ZIP64, which is what these use.

use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

const END_OF_CENTRAL_DIRECTORY: u32 = 0x0605_4b50;
const ZIP64_END_OF_CENTRAL_DIRECTORY: u32 = 0x0606_4b50;
const ZIP64_LOCATOR: u32 = 0x0706_4b50;
const CENTRAL_DIRECTORY_ENTRY: u32 = 0x0201_4b50;
const LOCAL_HEADER: u32 = 0x0403_4b50;
/// The largest entry Ycode inflates, in bytes.
const MAX_ENTRY: usize = 512 * 1024 * 1024;
/// The largest central directory Ycode reads, in bytes.
const MAX_DIRECTORY: u64 = 256 * 1024 * 1024;

/// One file or directory in an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    method: u16,
    compressed_size: u64,
    size: u64,
    header_offset: u64,
    /// The Unix file mode, for archives made on Unix.
    mode: Option<u32>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.name.ends_with('/')
    }

    fn is_symlink(&self) -> bool {
        self.mode.is_some_and(|mode| mode & 0o170_000 == 0o120_000)
    }
}

/// Random access to an archive's bytes: in memory or in a file.
pub trait Source {
    fn len(&self) -> u64;
    fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>, String>;
}

impl Source for &[u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }

    fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        usize::try_from(offset)
            .ok()
            .and_then(|offset| self.get(offset..offset.checked_add(len)?))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "The zip archive is truncated.".to_owned())
    }
}

/// An archive on disk, read entry by entry, such as a Flutter SDK of over a
/// gigabyte.
pub struct FileSource {
    file: RefCell<File>,
    len: u64,
}

impl FileSource {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|error| format!("Could not open {}: {error}", path.display()))?;
        let len = file.metadata().map_err(|error| error.to_string())?.len();
        Ok(Self {
            file: RefCell::new(file),
            len,
        })
    }
}

impl Source for FileSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let mut file = self.file.borrow_mut();
        let mut bytes = vec![0; len];
        file.seek(SeekFrom::Start(offset))
            .and_then(|_| file.read_exact(&mut bytes))
            .map_err(|_| "The zip archive is truncated.".to_owned())?;
        Ok(bytes)
    }
}

pub struct Archive<S: Source> {
    source: S,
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

fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, String> {
    bytes
        .get(offset..offset + 8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| "The zip archive is truncated.".to_owned())
}

impl<'a> Archive<&'a [u8]> {
    pub fn from_bytes(bytes: &'a [u8]) -> Result<Self, String> {
        Self::new(bytes)
    }
}

impl<S: Source> Archive<S> {
    pub fn new(source: S) -> Result<Self, String> {
        // The end record is in the last 22 bytes, before a comment of up to
        // 64 KiB; ZIP64 archives put a locator just before it.
        let tail_len = source.len().min(22 + 0xffff + 20);
        let tail_start = source.len() - tail_len;
        let tail = source.read_at(tail_start, tail_len as usize)?;
        let end = (0..=tail.len().saturating_sub(22))
            .rev()
            .find(|&offset| u32_at(&tail, offset) == Ok(END_OF_CENTRAL_DIRECTORY))
            .ok_or("Not a zip archive.")?;
        let mut count = u64::from(u16_at(&tail, end + 10)?);
        let mut size = u64::from(u32_at(&tail, end + 12)?);
        let mut offset = u64::from(u32_at(&tail, end + 16)?);
        if end >= 20 && u32_at(&tail, end - 20)? == ZIP64_LOCATOR {
            let record = source.read_at(u64_at(&tail, end - 20 + 8)?, 56)?;
            if u32_at(&record, 0)? != ZIP64_END_OF_CENTRAL_DIRECTORY {
                return Err("The zip archive's ZIP64 end record is corrupt.".into());
            }
            count = u64_at(&record, 32)?;
            size = u64_at(&record, 40)?;
            offset = u64_at(&record, 48)?;
        }
        if size > MAX_DIRECTORY {
            return Err("The zip archive's central directory is too large.".into());
        }
        let directory = source.read_at(offset, size as usize)?;
        let mut at = 0;
        let mut entries = Vec::with_capacity(count.min(1 << 20) as usize);
        for _ in 0..count {
            if u32_at(&directory, at)? != CENTRAL_DIRECTORY_ENTRY {
                return Err("The zip archive's central directory is corrupt.".into());
            }
            let made_on_unix = u16_at(&directory, at + 4)? >> 8 == 3;
            let name_len = usize::from(u16_at(&directory, at + 28)?);
            let extra_len = usize::from(u16_at(&directory, at + 30)?);
            let comment_len = usize::from(u16_at(&directory, at + 32)?);
            let name = directory
                .get(at + 46..at + 46 + name_len)
                .ok_or("The zip archive is truncated.")?;
            let mut entry = Entry {
                name: String::from_utf8_lossy(name).into_owned(),
                method: u16_at(&directory, at + 10)?,
                compressed_size: u64::from(u32_at(&directory, at + 20)?),
                size: u64::from(u32_at(&directory, at + 24)?),
                header_offset: u64::from(u32_at(&directory, at + 42)?),
                mode: made_on_unix.then(|| u32_at(&directory, at + 38).map(|attr| attr >> 16)).transpose()?,
            };
            // A ZIP64 extra field holds the sizes and offset that overflowed.
            let extra = directory
                .get(at + 46 + name_len..at + 46 + name_len + extra_len)
                .ok_or("The zip archive is truncated.")?;
            let mut field = 0;
            while field + 4 <= extra.len() {
                let id = u16_at(extra, field)?;
                let len = usize::from(u16_at(extra, field + 2)?);
                if id == 1 {
                    let mut value = field + 4;
                    for slot in [&mut entry.size, &mut entry.compressed_size, &mut entry.header_offset] {
                        if *slot == u64::from(u32::MAX) {
                            *slot = u64_at(extra, value)?;
                            value += 8;
                        }
                    }
                }
                field += 4 + len;
            }
            entries.push(entry);
            at += 46 + name_len + extra_len + comment_len;
        }
        Ok(Self { source, entries })
    }

    /// The uncompressed contents of `entry`.
    pub fn read(&self, entry: &Entry) -> Result<Vec<u8>, String> {
        let header = self.source.read_at(entry.header_offset, 30)?;
        if u32_at(&header, 0)? != LOCAL_HEADER {
            return Err(format!("The zip entry {} is corrupt.", entry.name));
        }
        let start = entry.header_offset
            + 30
            + u64::from(u16_at(&header, 26)?)
            + u64::from(u16_at(&header, 28)?);
        if entry.size > MAX_ENTRY as u64 || entry.compressed_size > MAX_ENTRY as u64 {
            return Err(format!("The zip entry {} is too large.", entry.name));
        }
        let data = self.source.read_at(start, entry.compressed_size as usize)?;
        let contents = match entry.method {
            0 => data,
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(&data, MAX_ENTRY)
                .map_err(|_| format!("Could not inflate {}.", entry.name))?,
            method => {
                return Err(format!(
                    "The zip entry {} uses unsupported compression method {method}.",
                    entry.name
                ));
            }
        };
        if contents.len() as u64 != entry.size {
            return Err(format!("The zip entry {} has the wrong size.", entry.name));
        }
        Ok(contents)
    }

    /// Extracts the entries under `prefix` into `destination`, without the
    /// prefix, keeping Unix permissions and symbolic links. Returns how many
    /// files it wrote. `progress` hears each file's index.
    pub fn extract_with_progress(
        &self,
        prefix: &str,
        destination: &Path,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<usize, String> {
        let mut written = 0;
        let total = self.entries.len();
        for (index, entry) in self.entries.iter().enumerate() {
            progress(index, total);
            let Some(relative) = entry.name.strip_prefix(prefix) else {
                continue;
            };
            let relative = safe_relative(relative)
                .ok_or_else(|| format!("The zip entry {} escapes its folder.", entry.name))?;
            let path = destination.join(&relative);
            if entry.is_dir() {
                std::fs::create_dir_all(&path)
                    .map_err(|error| format!("Could not create {}: {error}", path.display()))?;
                continue;
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
            }
            let contents = self.read(entry)?;
            if entry.is_symlink() {
                write_symlink(&contents, &path, &relative)?;
            } else {
                std::fs::write(&path, contents)
                    .map_err(|error| format!("Could not write {}: {error}", path.display()))?;
                set_mode(&path, entry.mode)?;
            }
            written += 1;
        }
        Ok(written)
    }

    /// [`Archive::extract_with_progress`] without progress.
    pub fn extract(&self, prefix: &str, destination: &Path) -> Result<usize, String> {
        self.extract_with_progress(prefix, destination, |_, _| {})
    }
}

/// Writes a zip archive in memory: deflated files and directories with Unix
/// permissions, as an IPA needs for its executables. No ZIP64.
#[derive(Default)]
pub struct Writer {
    data: Vec<u8>,
    directory: Vec<u8>,
    count: u16,
}

impl Writer {
    /// A directory entry; `name` ends with `/`.
    pub fn directory(&mut self, name: &str) {
        self.entry(name, &[], 0o040_755, 0, 0);
    }

    pub fn file(&mut self, name: &str, contents: &[u8], mode: u32) {
        let deflated = miniz_oxide::deflate::compress_to_vec(contents, 6);
        let (method, stored) = if deflated.len() < contents.len() { (8, deflated) } else { (0, contents.to_vec()) };
        self.entry(name, &stored, 0o100_000 | mode, method, crc32(contents)).set_size(contents.len());
    }

    fn entry(&mut self, name: &str, stored: &[u8], mode: u32, method: u16, crc: u32) -> PendingSize<'_> {
        let offset = self.data.len() as u32;
        // version 2.0; flags: UTF-8 names; time and date: 1980-01-01
        let common = |out: &mut Vec<u8>| {
            for value in [20_u16, 0x0800, method, 0, 0x21] {
                out.extend_from_slice(&value.to_le_bytes());
            }
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(stored.len() as u32).to_le_bytes());
            out.extend_from_slice(&0_u32.to_le_bytes()); // size, set below
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes()); // extra length
        };
        let local_size_at = self.data.len() + 22;
        self.data.extend_from_slice(&LOCAL_HEADER.to_le_bytes());
        common(&mut self.data);
        self.data.extend_from_slice(name.as_bytes());
        self.data.extend_from_slice(stored);
        let central_size_at = self.directory.len() + 24;
        self.directory.extend_from_slice(&CENTRAL_DIRECTORY_ENTRY.to_le_bytes());
        self.directory.extend_from_slice(&0x031e_u16.to_le_bytes()); // made by Unix, 3.0
        common(&mut self.directory);
        for value in [0_u16, 0, 0] {
            self.directory.extend_from_slice(&value.to_le_bytes()); // comment, disk, internal attributes
        }
        self.directory.extend_from_slice(&(mode << 16).to_le_bytes());
        self.directory.extend_from_slice(&offset.to_le_bytes());
        self.directory.extend_from_slice(name.as_bytes());
        self.count += 1;
        PendingSize {
            writer: self,
            local_at: local_size_at,
            central_at: central_size_at,
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        let directory_at = self.data.len() as u32;
        self.data.extend_from_slice(&self.directory);
        self.data.extend_from_slice(&END_OF_CENTRAL_DIRECTORY.to_le_bytes());
        for value in [0_u16, 0, self.count, self.count] {
            self.data.extend_from_slice(&value.to_le_bytes());
        }
        self.data.extend_from_slice(&(self.directory.len() as u32).to_le_bytes());
        self.data.extend_from_slice(&directory_at.to_le_bytes());
        self.data.extend_from_slice(&0_u16.to_le_bytes());
        self.data
    }
}

/// Fills in an entry's uncompressed size once it is known.
struct PendingSize<'a> {
    writer: &'a mut Writer,
    local_at: usize,
    central_at: usize,
}

impl PendingSize<'_> {
    fn set_size(self, size: usize) {
        let bytes = (size as u32).to_le_bytes();
        self.writer.data[self.local_at..self.local_at + 4].copy_from_slice(&bytes);
        self.writer.directory[self.central_at..self.central_at + 4].copy_from_slice(&bytes);
    }
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        std::array::from_fn(|index| {
            (0..8).fold(index as u32, |crc, _| if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 })
        })
    });
    !bytes
        .iter()
        .fold(!0_u32, |crc, &byte| table[((crc ^ u32::from(byte)) & 0xff) as usize] ^ (crc >> 8))
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: Option<u32>) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let Some(mode) = mode.map(|mode| mode & 0o777).filter(|mode| *mode != 0) else {
        return Ok(());
    };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|error| format!("Could not set the mode of {}: {error}", path.display()))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: Option<u32>) -> Result<(), String> {
    Ok(())
}

/// Whether a symbolic link at `link` (relative to the destination) to
/// `target` stays inside the destination, so later entries can't be written
/// through it to elsewhere.
fn link_stays_inside(link: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth = link.components().count().saturating_sub(1);
    for component in target.components() {
        match component {
            Component::ParentDir if depth == 0 => return false,
            Component::ParentDir => depth -= 1,
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

#[cfg(unix)]
fn write_symlink(target: &[u8], path: &Path, relative: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let target = Path::new(std::ffi::OsStr::from_bytes(target));
    if !link_stays_inside(relative, target) {
        return Err(format!("The zip symbolic link {} points outside its folder.", path.display()));
    }
    let _ = std::fs::remove_file(path);
    std::os::unix::fs::symlink(target, path)
        .map_err(|error| format!("Could not create {}: {error}", path.display()))
}

/// Windows keeps a symbolic link from a Unix archive as a file holding its
/// target, as Git does without symlink support.
#[cfg(not(unix))]
fn write_symlink(target: &[u8], path: &Path, relative: &Path) -> Result<(), String> {
    let text = String::from_utf8_lossy(target);
    if !link_stays_inside(relative, Path::new(text.as_ref())) {
        return Err(format!("The zip symbolic link {} points outside its folder.", path.display()));
    }
    std::fs::write(path, target).map_err(|error| format!("Could not write {}: {error}", path.display()))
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
    #[test]
    fn writes_archives_it_can_read() {
        let mut writer = Writer::default();
        writer.directory("Payload/");
        writer.file("Payload/App/Runner", &[0xcf; 100], 0o755);
        writer.file("Payload/App/note.txt", b"x", 0o644);
        let bytes = writer.finish();
        let archive = Archive::from_bytes(&bytes).unwrap();
        let names: Vec<&str> = archive.entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["Payload/", "Payload/App/Runner", "Payload/App/note.txt"]);
        assert_eq!(archive.entries[1].mode, Some(0o100_755));
        assert_eq!(archive.read(&archive.entries[1]).unwrap(), vec![0xcf; 100]);
        assert_eq!(archive.read(&archive.entries[2]).unwrap(), b"x");
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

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
    fn symbolic_links_stay_inside_the_destination() {
        let link = Path::new("Flutter.framework/Versions/Current");
        assert!(link_stays_inside(link, Path::new("A")));
        assert!(link_stays_inside(link, Path::new("../Versions/A")));
        assert!(!link_stays_inside(link, Path::new("../../..")));
        assert!(!link_stays_inside(link, Path::new("/etc")));
    }

    #[test]
    fn extracts_stored_and_deflated_entries_under_a_prefix() {
        let bytes = sample();
        let archive = Archive::from_bytes(&bytes).unwrap();
        assert_eq!(archive.entries.len(), 4);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(archive.extract("a/", dir.path()).unwrap(), 2);
        assert_eq!(std::fs::read(dir.path().join("stored.txt")).unwrap(), b"plain");
        assert_eq!(
            std::fs::read(dir.path().join("b/deflated.txt")).unwrap(),
            b"hello hello hello hello"
        );
        assert!(archive.extract("", dir.path()).unwrap_err().contains("escapes"));
        assert!(Archive::from_bytes(b"not a zip").is_err());
    }
}
