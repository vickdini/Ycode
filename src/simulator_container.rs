//! Writable per-app container for Darwin guests: an in-memory POSIX tree rooted at the
//! guest home (`/home/ycode`), optionally mirrored to a host directory.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

/// Guest path of the app container, matching `$HOME` and `NSHomeDirectory()`.
pub const CONTAINER_ROOT: &str = "/home/ycode";
/// Directories every iOS app container has at launch.
pub const CONTAINER_LAYOUT: [&str; 6] = [
    "Documents",
    "Library",
    "Library/Application Support",
    "Library/Caches",
    "Library/Preferences",
    "tmp",
];
const MAX_CONTAINER_BYTES: usize = 256 * 1024 * 1024;
/// Host folder, inside a mirrored container, for simulator state the guest must not
/// see (see [`Container::write_private`]). It is not loaded into the guest tree.
pub const PRIVATE_DIR: &str = ".ycode";
const MAX_PRIVATE_BYTES: usize = 64 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 1023;
const MAX_NAME_BYTES: usize = 255;
/// Guest wall clock epoch, matching `time`, `gettimeofday` and `clock_gettime`.
const GUEST_EPOCH_NS: u64 = 1_760_000_000 * 1_000_000_000;
const GUEST_UID: u32 = 501;

pub const EPERM: i32 = 1;
pub const ENOENT: i32 = 2;
pub const EBADF: i32 = 9;
pub const EACCES: i32 = 13;
pub const EEXIST: i32 = 17;
pub const ENOTDIR: i32 = 20;
pub const EISDIR: i32 = 21;
pub const EINVAL: i32 = 22;
pub const EFBIG: i32 = 27;
pub const ENOSPC: i32 = 28;
pub const ENAMETOOLONG: i32 = 63;
pub const ENOTEMPTY: i32 = 66;

pub const O_ACCMODE: i32 = 3;
pub const O_RDONLY: i32 = 0;
pub const O_WRONLY: i32 = 1;
pub const O_RDWR: i32 = 2;
pub const O_APPEND: i32 = 0x8;
pub const O_CREAT: i32 = 0x200;
pub const O_TRUNC: i32 = 0x400;
pub const O_EXCL: i32 = 0x800;
pub const O_DIRECTORY: i32 = 0x10_0000;

/// Size of Darwin arm64 `struct stat` (64-bit inodes).
pub const STAT_BYTES: usize = 144;
/// Size of Darwin arm64 `struct dirent` (64-bit inodes).
pub const DIRENT_BYTES: usize = 1048;
pub const DT_DIR: u8 = 4;
pub const DT_REG: u8 = 8;
pub const S_IFDIR: u16 = 0o040000;
pub const S_IFREG: u16 = 0o100000;
pub const S_IFCHR: u16 = 0o020000;

/// Lexically normalizes an absolute guest path, resolving `.`, `..` and repeated
/// slashes. Also reports whether the request ended in a slash, which POSIX treats
/// as requiring a directory.
pub fn normalize_guest_path(path: &str) -> (String, bool) {
    let trailing = path.len() > 1 && path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    (format!("/{}", parts.join("/")), trailing)
}

/// Parent of a normalized absolute guest path (`/` is its own parent).
pub fn parent_path(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(index) => &path[..index],
    }
}

/// Whether a normalized absolute guest path lies in the app container.
pub fn is_container_path(path: &str) -> bool {
    path.strip_prefix(CONTAINER_ROOT)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether a normalized absolute guest path is a directory above the container
/// (`/` and `/home`), which exist but are read-only.
pub fn is_container_ancestor(path: &str) -> bool {
    path == "/"
        || CONTAINER_ROOT
            .strip_prefix(path)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// File metadata in the fields Darwin's `struct stat` reports.
pub struct StatInfo {
    pub mode: u16,
    pub ino: u64,
    pub nlink: u16,
    pub size: u64,
    pub mtime_ns: u64,
    /// Creation (birth) time, `st_birthtimespec`.
    pub created_ns: u64,
    pub uid: u32,
}

impl StatInfo {
    pub fn directory() -> Self {
        Self {
            mode: S_IFDIR | 0o755,
            ino: 0,
            nlink: 2,
            size: 0,
            mtime_ns: GUEST_EPOCH_NS,
            created_ns: GUEST_EPOCH_NS,
            uid: 0,
        }
    }

    /// A file of the read-only app bundle.
    pub fn read_only(is_dir: bool, size: u64, ino: u64) -> Self {
        Self {
            mode: if is_dir {
                S_IFDIR | 0o755
            } else {
                S_IFREG | 0o644
            },
            ino,
            nlink: 1,
            size,
            mtime_ns: GUEST_EPOCH_NS,
            created_ns: GUEST_EPOCH_NS,
            uid: 0,
        }
    }

    /// A character device such as `/dev/null`.
    pub fn device() -> Self {
        Self {
            mode: S_IFCHR | 0o666,
            ino: 0,
            nlink: 1,
            size: 0,
            mtime_ns: GUEST_EPOCH_NS,
            created_ns: GUEST_EPOCH_NS,
            uid: 0,
        }
    }

    /// Writes Darwin arm64 `struct stat`: `st_dev`@0, `st_mode`@4, `st_nlink`@6,
    /// `st_ino`@8, `st_uid`@16, `st_gid`@20, the four timespecs @32..96, `st_size`@96,
    /// `st_blocks`@104 and `st_blksize`@112.
    pub fn write_darwin(&self, out: &mut [u8]) {
        out.fill(0);
        out[0..4].copy_from_slice(&1_i32.to_le_bytes());
        out[4..6].copy_from_slice(&self.mode.to_le_bytes());
        out[6..8].copy_from_slice(&self.nlink.to_le_bytes());
        out[8..16].copy_from_slice(&self.ino.to_le_bytes());
        out[16..20].copy_from_slice(&self.uid.to_le_bytes());
        out[20..24].copy_from_slice(&self.uid.to_le_bytes());
        // Access, modification, and status change times, then birth time.
        for (offset, time_ns) in [
            (32, self.mtime_ns),
            (48, self.mtime_ns),
            (64, self.mtime_ns),
            (80, self.created_ns),
        ] {
            let seconds = (time_ns / 1_000_000_000) as i64;
            let nanoseconds = (time_ns % 1_000_000_000) as i64;
            out[offset..offset + 8].copy_from_slice(&seconds.to_le_bytes());
            out[offset + 8..offset + 16].copy_from_slice(&nanoseconds.to_le_bytes());
        }
        out[96..104].copy_from_slice(&(self.size as i64).to_le_bytes());
        let blocks = self.size.div_ceil(4096) * 8;
        out[104..112].copy_from_slice(&(blocks as i64).to_le_bytes());
        out[112..116].copy_from_slice(&4096_i32.to_le_bytes());
    }
}

/// Writes Darwin arm64 `struct dirent`: `d_ino`@0, `d_seekoff`@8, `d_reclen`@16,
/// `d_namlen`@18, `d_type`@20 and the NUL-terminated `d_name`@21.
pub fn write_dirent(out: &mut [u8; DIRENT_BYTES], ino: u64, index: u64, name: &[u8], d_type: u8) {
    out.fill(0);
    let name = &name[..name.len().min(DIRENT_BYTES - 22)];
    out[0..8].copy_from_slice(&ino.to_le_bytes());
    out[8..16].copy_from_slice(&index.to_le_bytes());
    let reclen = (21 + name.len() + 1).next_multiple_of(4) as u16;
    out[16..18].copy_from_slice(&reclen.to_le_bytes());
    out[18..20].copy_from_slice(&(name.len() as u16).to_le_bytes());
    out[20] = d_type;
    out[21..21 + name.len()].copy_from_slice(name);
}

enum NodeData {
    Dir,
    File(Vec<u8>),
}

struct Node {
    data: NodeData,
    perm: u16,
    mtime_ns: u64,
    /// When the guest created the entry. Entries loaded from a mirrored
    /// container keep the guest clock's start: the container models an app
    /// installed when that clock starts.
    created_ns: u64,
    links: u32,
    dirty: bool,
}

/// In-memory directory tree of the app container. Paths are normalized absolute
/// guest paths; nodes are inodes so open descriptors survive rename and unlink.
#[derive(Default)]
pub struct Container {
    entries: BTreeMap<String, u64>,
    nodes: BTreeMap<u64, Node>,
    next_ino: u64,
    bytes: usize,
    host_root: Option<PathBuf>,
    /// Private files by name (see [`Container::read_private`]).
    private: BTreeMap<String, Vec<u8>>,
    /// Guest monotonic time, advanced by the simulator, used for modification times.
    pub clock_ns: u64,
}

impl Container {
    pub fn new() -> Self {
        let mut container = Self {
            next_ino: 2,
            ..Self::default()
        };
        container.insert(CONTAINER_ROOT.to_owned(), NodeData::Dir, 0o755);
        for dir in CONTAINER_LAYOUT {
            container.insert(format!("{CONTAINER_ROOT}/{dir}"), NodeData::Dir, 0o755);
        }
        container
    }

    fn now(&self) -> u64 {
        GUEST_EPOCH_NS.saturating_add(self.clock_ns)
    }

    fn insert(&mut self, path: String, data: NodeData, perm: u16) -> u64 {
        let ino = self.next_ino;
        self.next_ino += 1;
        let mtime_ns = self.now();
        self.nodes.insert(
            ino,
            Node {
                data,
                perm,
                mtime_ns,
                created_ns: mtime_ns,
                links: 1,
                dirty: true,
            },
        );
        self.entries.insert(path, ino);
        ino
    }

    fn touch_parent(&mut self, path: &str) {
        let now = self.now();
        if let Some(node) = self
            .entries
            .get(parent_path(path))
            .and_then(|ino| self.nodes.get_mut(ino))
        {
            node.mtime_ns = now;
        }
    }

    /// Resolves a container path to its inode, reporting `ENOTDIR` when an
    /// intermediate component is a regular file.
    pub fn lookup(&self, path: &str) -> Result<u64, i32> {
        if path.len() > MAX_PATH_BYTES {
            return Err(ENAMETOOLONG);
        }
        if let Some(&ino) = self.entries.get(path) {
            return Ok(ino);
        }
        let mut ancestor = parent_path(path);
        while is_container_path(ancestor) {
            if let Some(&ino) = self.entries.get(ancestor) {
                return Err(if self.is_dir(ino) { ENOENT } else { ENOTDIR });
            }
            ancestor = parent_path(ancestor);
        }
        Err(ENOENT)
    }

    /// Checks that a new entry can be created at `path`: the name is valid and the
    /// parent exists as a directory.
    fn check_new_entry(&self, path: &str) -> Result<(), i32> {
        let parent = parent_path(path);
        let name = path[parent.len()..].trim_start_matches('/');
        if name.len() > MAX_NAME_BYTES || path.len() > MAX_PATH_BYTES {
            return Err(ENAMETOOLONG);
        }
        if !is_container_path(parent) {
            return Err(EACCES);
        }
        let parent = self.lookup(parent)?;
        if self.is_dir(parent) {
            Ok(())
        } else {
            Err(ENOTDIR)
        }
    }

    pub fn is_dir(&self, ino: u64) -> bool {
        self.nodes
            .get(&ino)
            .is_some_and(|node| matches!(node.data, NodeData::Dir))
    }

    pub fn stat(&self, ino: u64) -> Option<StatInfo> {
        let node = self.nodes.get(&ino)?;
        let (kind, size) = match &node.data {
            NodeData::Dir => (S_IFDIR, 0),
            NodeData::File(bytes) => (S_IFREG, bytes.len() as u64),
        };
        Some(StatInfo {
            mode: kind | (node.perm & 0o7777),
            ino,
            nlink: node.links.min(u16::MAX as u32) as u16,
            size,
            mtime_ns: node.mtime_ns,
            created_ns: node.created_ns,
            uid: GUEST_UID,
        })
    }

    /// Bytes the container can hold and bytes its files hold now; writes past
    /// the capacity fail with `ENOSPC`.
    pub fn space(&self) -> (u64, u64) {
        (MAX_CONTAINER_BYTES as u64, self.bytes as u64)
    }

    pub fn contents(&self, ino: u64) -> &[u8] {
        match self.nodes.get(&ino).map(|node| &node.data) {
            Some(NodeData::File(bytes)) => bytes,
            _ => &[],
        }
    }

    /// Entries directly inside a container directory as (name, inode, `d_type`).
    pub fn children(&self, path: &str) -> Vec<(String, u64, u8)> {
        let prefix = format!("{path}/");
        self.entries
            .range(prefix.clone()..)
            .take_while(|(child, _)| child.starts_with(&prefix))
            .filter(|(child, _)| !child[prefix.len()..].contains('/'))
            .map(|(child, &ino)| {
                let kind = if self.is_dir(ino) { DT_DIR } else { DT_REG };
                (child[prefix.len()..].to_owned(), ino, kind)
            })
            .collect()
    }

    pub fn mkdir(&mut self, path: &str, mode: u16) -> Result<(), i32> {
        if self.entries.contains_key(path) {
            return Err(EEXIST);
        }
        self.check_new_entry(path)?;
        self.insert(path.to_owned(), NodeData::Dir, mode & 0o777);
        self.touch_parent(path);
        if let Some(host) = self.host_path(path) {
            mirror(fs::create_dir(&host), &host);
        }
        Ok(())
    }

    pub fn create_file(&mut self, path: &str, mode: u16) -> Result<u64, i32> {
        if self.entries.contains_key(path) {
            return Err(EEXIST);
        }
        self.check_new_entry(path)?;
        let ino = self.insert(path.to_owned(), NodeData::File(Vec::new()), mode & 0o777);
        self.touch_parent(path);
        Ok(ino)
    }

    /// Removes a non-directory entry and returns its inode, which the caller drops
    /// with [`Container::collect`] once no descriptor refers to it.
    pub fn unlink(&mut self, path: &str) -> Result<u64, i32> {
        let ino = self.lookup(path)?;
        if self.is_dir(ino) {
            return Err(EPERM);
        }
        self.entries.remove(path);
        if let Some(node) = self.nodes.get_mut(&ino) {
            node.links = node.links.saturating_sub(1);
        }
        self.touch_parent(path);
        if let Some(host) = self.host_path(path) {
            mirror(fs::remove_file(&host), &host);
        }
        Ok(ino)
    }

    pub fn rmdir(&mut self, path: &str) -> Result<(), i32> {
        let ino = self.lookup(path)?;
        if !self.is_dir(ino) {
            return Err(ENOTDIR);
        }
        if path == CONTAINER_ROOT {
            return Err(EACCES);
        }
        if !self.children(path).is_empty() {
            return Err(ENOTEMPTY);
        }
        self.entries.remove(path);
        self.nodes.remove(&ino);
        self.touch_parent(path);
        if let Some(host) = self.host_path(path) {
            mirror(fs::remove_dir(&host), &host);
        }
        Ok(())
    }

    /// Renames `from` to `to` with POSIX replacement rules and returns the inode
    /// of a replaced regular file, if any.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<Option<u64>, i32> {
        let ino = self.lookup(from)?;
        if from == CONTAINER_ROOT || to == CONTAINER_ROOT {
            return Err(EACCES);
        }
        let moving_dir = self.is_dir(ino);
        if moving_dir && to.starts_with(from) && to.as_bytes().get(from.len()) == Some(&b'/') {
            return Err(EINVAL);
        }
        let replaced = match self.lookup(to) {
            Ok(existing) if existing == ino => return Ok(None),
            Ok(existing) => {
                match (moving_dir, self.is_dir(existing)) {
                    (false, true) => return Err(EISDIR),
                    (true, false) => return Err(ENOTDIR),
                    (true, true) if !self.children(to).is_empty() => return Err(ENOTEMPTY),
                    _ => {}
                }
                Some(existing)
            }
            Err(ENOENT) => {
                self.check_new_entry(to)?;
                None
            }
            Err(error) => return Err(error),
        };
        if let Some(existing) = replaced {
            self.entries.remove(to);
            if let Some(node) = self.nodes.get_mut(&existing) {
                node.links = node.links.saturating_sub(1);
            }
        }
        let prefix = format!("{from}/");
        let moved: Vec<(String, u64)> = self
            .entries
            .range(from.to_owned()..)
            .take_while(|(path, _)| path.as_str() == from || path.starts_with(&prefix))
            .map(|(path, &ino)| (path.clone(), ino))
            .collect();
        for (path, ino) in moved {
            self.entries.remove(&path);
            self.entries
                .insert(format!("{to}{}", &path[from.len()..]), ino);
        }
        self.touch_parent(from);
        self.touch_parent(to);
        if let (Some(source), Some(target)) = (self.host_path(from), self.host_path(to)) {
            mirror(fs::rename(&source, &target), &target);
        }
        match replaced {
            Some(existing) if self.is_dir(existing) => {
                self.nodes.remove(&existing);
                Ok(None)
            }
            replaced => Ok(replaced),
        }
    }

    /// Drops an inode that no path and no open descriptor refers to.
    pub fn collect(&mut self, ino: u64, still_open: bool) {
        if !still_open
            && let Some(node) = self.nodes.get(&ino)
            && node.links == 0
        {
            self.bytes = self.bytes.saturating_sub(self.contents(ino).len());
            self.nodes.remove(&ino);
        }
    }

    /// Writes at `offset`, zero-filling any gap, and returns the bytes written.
    pub fn write(&mut self, ino: u64, offset: usize, bytes: &[u8]) -> Result<usize, i32> {
        let end = offset.checked_add(bytes.len()).ok_or(EFBIG)?;
        self.resize_at_least(ino, end)?;
        let now = self.now();
        let node = self.nodes.get_mut(&ino).ok_or(EBADF)?;
        let NodeData::File(data) = &mut node.data else {
            return Err(EISDIR);
        };
        data[offset..end].copy_from_slice(bytes);
        node.mtime_ns = now;
        node.dirty = true;
        Ok(bytes.len())
    }

    fn resize_at_least(&mut self, ino: u64, len: usize) -> Result<(), i32> {
        let current = self.contents(ino).len();
        if len > current {
            self.truncate(ino, len)
        } else {
            Ok(())
        }
    }

    pub fn truncate(&mut self, ino: u64, len: usize) -> Result<(), i32> {
        let current = self.contents(ino).len();
        if len > current && self.bytes + (len - current) > MAX_CONTAINER_BYTES {
            return Err(ENOSPC);
        }
        let now = self.now();
        let node = self.nodes.get_mut(&ino).ok_or(EBADF)?;
        let NodeData::File(data) = &mut node.data else {
            return Err(EISDIR);
        };
        data.resize(len, 0);
        node.mtime_ns = now;
        node.dirty = true;
        self.bytes = self.bytes + len - current;
        Ok(())
    }

    /// The contents of the regular file at `path`, if there is one.
    pub fn read_file(&self, path: &str) -> Option<&[u8]> {
        let ino = self.lookup(path).ok()?;
        (!self.is_dir(ino)).then(|| self.contents(ino))
    }

    /// Replaces the contents of the file at `path`, creating it with mode 0600 if
    /// needed, and persists it to the host mirror.
    pub fn write_file(&mut self, path: &str, bytes: &[u8]) -> Result<(), i32> {
        let ino = match self.lookup(path) {
            Ok(ino) => ino,
            Err(ENOENT) => self.create_file(path, 0o600)?,
            Err(error) => return Err(error),
        };
        self.truncate(ino, 0)?;
        self.write(ino, 0, bytes)?;
        self.flush(ino);
        Ok(())
    }

    /// Persists a modified file to the host mirror, when one is configured.
    pub fn flush(&mut self, ino: u64) {
        let dirty_file = self
            .nodes
            .get(&ino)
            .is_some_and(|node| node.dirty && matches!(node.data, NodeData::File(_)));
        if self.host_root.is_none() || !dirty_file {
            return;
        }
        let paths: Vec<String> = self
            .entries
            .iter()
            .filter(|&(_, &entry)| entry == ino)
            .map(|(path, _)| path.clone())
            .collect();
        for path in paths {
            if let Some(host) = self.host_path(&path) {
                mirror(fs::write(&host, self.contents(ino)), &host);
            }
        }
        if let Some(node) = self.nodes.get_mut(&ino) {
            node.dirty = false;
        }
    }

    /// A file in the private area: simulator state kept with the app's data but
    /// outside the guest file system, such as the keychain.
    pub fn read_private(&self, name: &str) -> Option<&[u8]> {
        self.private.get(name).map(Vec::as_slice)
    }

    /// The names of the private files.
    pub fn private_names(&self) -> Vec<String> {
        self.private.keys().cloned().collect()
    }

    /// Replaces a private file and, with a host mirror, writes it to
    /// `<host folder>/.ycode/<name>`, which the guest's file APIs never reach.
    pub fn write_private(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if name.is_empty() || name.contains(['/', '\\', ':']) || name.starts_with('.') {
            return Err(format!("Invalid private container file name {name:?}."));
        }
        if bytes.len() > MAX_PRIVATE_BYTES {
            return Err(format!("Private container file {name} is too large."));
        }
        self.private.insert(name.to_owned(), bytes.to_vec());
        if let Some(root) = &self.host_root {
            let dir = root.join(PRIVATE_DIR);
            fs::create_dir_all(&dir)
                .and_then(|()| fs::write(dir.join(name), bytes))
                .map_err(|error| format!("Could not save {}: {error}", dir.join(name).display()))?;
        }
        Ok(())
    }

    /// Mirrors the container to `dir` on the host, loading whatever an earlier
    /// session stored there. Symbolic links and oversized trees are skipped.
    pub fn persist_to(&mut self, dir: &Path) -> Result<(), String> {
        for layout in CONTAINER_LAYOUT {
            fs::create_dir_all(dir.join(layout))
                .map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
        }
        self.mirror(dir)
    }

    /// Mirrors the container to a command-line tool's working folder, without
    /// adding the iOS container folders to it.
    pub fn mirror_work_dir(&mut self, dir: &Path) -> Result<(), String> {
        self.mirror(dir)
    }

    fn mirror(&mut self, dir: &Path) -> Result<(), String> {
        let dir = fs::canonicalize(dir)
            .map_err(|error| format!("Could not open {}: {error}", dir.display()))?;
        self.load_host_dir(&dir, CONTAINER_ROOT, 0);
        if let Ok(entries) = fs::read_dir(dir.join(PRIVATE_DIR)) {
            for entry in entries.flatten() {
                if let Ok(name) = entry.file_name().into_string()
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
                    && entry.metadata().is_ok_and(|meta| meta.len() <= MAX_PRIVATE_BYTES as u64)
                    && let Ok(bytes) = fs::read(entry.path())
                {
                    self.private.insert(name, bytes);
                }
            }
        }
        self.host_root = Some(dir);
        for node in self.nodes.values_mut() {
            node.dirty = false;
        }
        Ok(())
    }

    fn load_host_dir(&mut self, host: &Path, guest: &str, depth: usize) {
        let Ok(entries) = fs::read_dir(host) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let path = format!("{guest}/{name}");
            if path.len() > MAX_PATH_BYTES
                || name.len() > MAX_NAME_BYTES
                || (depth == 0 && name == PRIVATE_DIR)
            {
                continue;
            }
            let mtime_ns = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(GUEST_EPOCH_NS, |duration| duration.as_nanos() as u64);
            let ino = if metadata.is_dir() && depth < 64 {
                let ino = match self.entries.get(&path) {
                    Some(&ino) => ino,
                    None => self.insert(path.clone(), NodeData::Dir, 0o755),
                };
                self.load_host_dir(&entry.path(), &path, depth + 1);
                ino
            } else if metadata.is_file()
                && self.bytes + metadata.len() as usize <= MAX_CONTAINER_BYTES
                && !self.entries.contains_key(&path)
                && let Ok(bytes) = fs::read(entry.path())
            {
                self.bytes += bytes.len();
                self.insert(path, NodeData::File(bytes), 0o644)
            } else {
                continue;
            };
            if let Some(node) = self.nodes.get_mut(&ino) {
                node.mtime_ns = mtime_ns;
            }
        }
    }

    /// Host path mirroring a container path. Names that a host could read as
    /// separators or drive prefixes are kept in memory only.
    fn host_path(&self, path: &str) -> Option<PathBuf> {
        let mut host = self.host_root.clone()?;
        let relative = path.strip_prefix(CONTAINER_ROOT)?;
        // The guest may create its own `.ycode`, but only in memory.
        if relative.split('/').find(|part| !part.is_empty()) == Some(PRIVATE_DIR) {
            return None;
        }
        for part in relative.split('/') {
            if part.contains(['\\', ':']) {
                return None;
            }
            if !part.is_empty() {
                host.push(part);
            }
        }
        Some(host)
    }
}

fn mirror(result: std::io::Result<()>, host: &Path) {
    if let Err(error) = result {
        eprintln!(
            "[ycode] Could not update app container file {}: {error}",
            host.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn docs(name: &str) -> String {
        format!("{CONTAINER_ROOT}/Documents/{name}")
    }

    #[test]
    fn container_starts_with_the_ios_layout() {
        let container = Container::new();
        for dir in [
            "",
            "/Documents",
            "/Library/Caches",
            "/Library/Application Support",
            "/tmp",
        ] {
            let ino = container.lookup(&format!("{CONTAINER_ROOT}{dir}")).unwrap();
            assert!(container.is_dir(ino), "{dir}");
        }
        let names: Vec<_> = container
            .children(CONTAINER_ROOT)
            .into_iter()
            .map(|(name, _, kind)| (name, kind))
            .collect();
        assert_eq!(
            names,
            [
                ("Documents".to_owned(), DT_DIR),
                ("Library".to_owned(), DT_DIR),
                ("tmp".to_owned(), DT_DIR),
            ]
        );
    }

    #[test]
    fn normalizes_guest_paths_and_classifies_the_container_namespace() {
        assert_eq!(
            normalize_guest_path("/home//ycode/./Documents/../tmp/"),
            ("/home/ycode/tmp".to_owned(), true)
        );
        assert_eq!(normalize_guest_path("/../.."), ("/".to_owned(), false));
        assert!(is_container_path("/home/ycode"));
        assert!(is_container_path("/home/ycode/Documents"));
        assert!(!is_container_path("/home/ycodex"));
        assert!(is_container_ancestor("/"));
        assert!(is_container_ancestor("/home"));
        assert!(!is_container_ancestor("/hom"));
        assert!(!is_container_ancestor("/home/ycode"));
    }

    #[test]
    fn container_mkdir_reports_posix_errors() {
        let mut container = Container::new();
        assert_eq!(container.mkdir(&docs("a/b"), 0o755), Err(ENOENT));
        container.mkdir(&docs("a"), 0o755).unwrap();
        container.mkdir(&docs("a/b"), 0o755).unwrap();
        assert_eq!(container.mkdir(&docs("a"), 0o755), Err(EEXIST));
        let file = container.create_file(&docs("f"), 0o644).unwrap();
        container.write(file, 0, b"x").unwrap();
        assert_eq!(container.mkdir(&docs("f/sub"), 0o755), Err(ENOTDIR));
        assert_eq!(container.lookup(&docs("f/sub/deeper")), Err(ENOTDIR));
        assert_eq!(container.lookup(&docs("missing/deeper")), Err(ENOENT));
        assert_eq!(container.rmdir(&docs("a")), Err(ENOTEMPTY));
        assert_eq!(container.rmdir(&docs("f")), Err(ENOTDIR));
        assert_eq!(container.unlink(&docs("a")), Err(EPERM));
        assert_eq!(container.rmdir(CONTAINER_ROOT), Err(EACCES));
        container.rmdir(&docs("a/b")).unwrap();
        container.rmdir(&docs("a")).unwrap();
        assert_eq!(container.lookup(&docs("a")), Err(ENOENT));
    }

    #[test]
    fn container_files_track_sizes_mtimes_and_sparse_writes() {
        let mut container = Container::new();
        let file = container.create_file(&docs("probe.txt"), 0o644).unwrap();
        container.clock_ns = 5_000_000_123;
        container.write(file, 4, b"data").unwrap();
        assert_eq!(container.contents(file), b"\0\0\0\0data");
        let stat = container.stat(file).unwrap();
        assert_eq!(stat.size, 8);
        assert_eq!(stat.mode, S_IFREG | 0o644);
        assert_eq!(stat.mtime_ns, GUEST_EPOCH_NS + 5_000_000_123);
        let mut out = [0_u8; STAT_BYTES];
        stat.write_darwin(&mut out);
        assert_eq!(u16::from_le_bytes([out[4], out[5]]), S_IFREG | 0o644);
        assert_eq!(i64::from_le_bytes(out[96..104].try_into().unwrap()), 8);
        assert_eq!(
            i64::from_le_bytes(out[48..56].try_into().unwrap()),
            1_760_000_005
        );
        assert_eq!(i64::from_le_bytes(out[56..64].try_into().unwrap()), 123);
        container.truncate(file, 2).unwrap();
        assert_eq!(container.contents(file), b"\0\0");
    }

    #[test]
    fn container_rename_moves_trees_and_replaces_files() {
        let mut container = Container::new();
        container.mkdir(&docs("dir"), 0o755).unwrap();
        let inner = container.create_file(&docs("dir/inner"), 0o644).unwrap();
        container.rename(&docs("dir"), &docs("moved")).unwrap();
        assert_eq!(container.lookup(&docs("moved/inner")), Ok(inner));
        assert_eq!(container.lookup(&docs("dir/inner")), Err(ENOENT));
        assert_eq!(
            container.rename(&docs("moved"), &docs("moved/sub")),
            Err(EINVAL)
        );

        let a = container.create_file(&docs("a"), 0o644).unwrap();
        let b = container.create_file(&docs("b"), 0o644).unwrap();
        assert_eq!(container.rename(&docs("a"), &docs("b")), Ok(Some(b)));
        assert_eq!(container.lookup(&docs("b")), Ok(a));
        assert_eq!(container.rename(&docs("b"), &docs("moved")), Err(EISDIR));
        assert_eq!(container.rename(&docs("moved"), &docs("b")), Err(ENOTDIR));
        assert_eq!(container.rename(&docs("nope"), &docs("x")), Err(ENOENT));
        assert_eq!(container.rename(&docs("b"), &docs("nope/x")), Err(ENOENT));
    }

    #[test]
    fn container_mirrors_to_a_host_directory_and_reloads_it() {
        let dir = std::env::temp_dir().join(format!("ycode-container-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut container = Container::new();
        container.persist_to(&dir).unwrap();
        container.mkdir(&docs("saved"), 0o755).unwrap();
        let file = container
            .create_file(&docs("saved/note.txt"), 0o644)
            .unwrap();
        container.write(file, 0, b"kept").unwrap();
        container.flush(file);
        assert_eq!(
            fs::read(dir.join("Documents/saved/note.txt")).unwrap(),
            b"kept"
        );

        let mut reloaded = Container::new();
        reloaded.persist_to(&dir).unwrap();
        let file = reloaded.lookup(&docs("saved/note.txt")).unwrap();
        assert_eq!(reloaded.contents(file), b"kept");
        reloaded.unlink(&docs("saved/note.txt")).unwrap();
        assert!(!dir.join("Documents/saved/note.txt").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn private_files_persist_outside_the_guest_tree() {
        let dir = std::env::temp_dir().join(format!("ycode-private-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut memory = Container::new();
        memory.write_private("keychain.plist", b"items").unwrap();
        assert_eq!(memory.read_private("keychain.plist"), Some(&b"items"[..]));
        assert!(memory.write_private("../escape", b"").is_err());
        assert!(memory.write_private(".hidden", b"").is_err());

        let mut container = Container::new();
        container.persist_to(&dir).unwrap();
        container.write_private("keychain.plist", b"saved").unwrap();
        assert_eq!(fs::read(dir.join(".ycode/keychain.plist")).unwrap(), b"saved");
        // A guest `.ycode` stays in memory and never reaches the host folder.
        let root = format!("{CONTAINER_ROOT}/{PRIVATE_DIR}");
        container.mkdir(&root, 0o755).unwrap();
        let file = container.create_file(&format!("{root}/keychain.plist"), 0o644).unwrap();
        container.write(file, 0, b"guest").unwrap();
        container.flush(file);
        assert_eq!(fs::read(dir.join(".ycode/keychain.plist")).unwrap(), b"saved");

        let mut reloaded = Container::new();
        reloaded.persist_to(&dir).unwrap();
        assert_eq!(reloaded.read_private("keychain.plist"), Some(&b"saved"[..]));
        assert_eq!(reloaded.lookup(&root), Err(ENOENT));
        fs::remove_dir_all(&dir).unwrap();
    }
}
