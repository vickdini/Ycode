//! System libraries that Ycode provides as guest code rather than as host
//! implementations of their imports. An app linking one of these install
//! names loads the embedded ARM64 image like a bundled framework, so the
//! library's own code runs on Ycode's Darwin layer.
//!
//! - `/usr/lib/libsqlite3.dylib`: SQLite 3.54.1, built by
//!   `tools/build-guest-sqlite.sh` (public domain).

use std::{
    fs,
    path::{Path, PathBuf},
};

const LIBRARIES: &[(&str, &str, &[u8])] = &[(
    "/usr/lib/libsqlite3.dylib",
    "libsqlite3.dylib",
    include_bytes!("../assets/guest/libsqlite3.dylib"),
)];

/// The embedded image for an install name, if Ycode ships one.
#[cfg(test)]
pub fn image(install_name: &str) -> Option<&'static [u8]> {
    LIBRARIES
        .iter()
        .find(|(name, _, _)| *name == install_name)
        .map(|(_, _, bytes)| *bytes)
}

/// A host file holding the embedded library for `install_name`, written once
/// to the cache under a name that changes with its contents.
pub fn path(install_name: &str) -> Option<PathBuf> {
    let (_, file, bytes) = LIBRARIES.iter().find(|(name, _, _)| *name == install_name)?;
    let dir = crate::flutter_run::cache_dir()
        .ok()?
        .join("system-libraries")
        .join(format!("{:08x}-{}", crate::zip_archive::crc32(bytes), bytes.len()));
    let path = dir.join(file);
    if fs::read(&path).ok().as_deref() == Some(*bytes) {
        return Some(path);
    }
    write_atomically(&dir, &path, bytes).ok()?;
    Some(path)
}

fn write_atomically(dir: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let temporary = dir.join(format!(".{}.{}", std::process::id(), path.file_name().unwrap().to_string_lossy()));
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ships_sqlite_as_an_arm64_dylib() {
        let sqlite = image("/usr/lib/libsqlite3.dylib").unwrap();
        // MH_MAGIC_64, CPU_TYPE_ARM64, MH_DYLIB.
        assert_eq!(&sqlite[0..8], &[0xcf, 0xfa, 0xed, 0xfe, 0x0c, 0x00, 0x00, 0x01]);
        assert_eq!(u32::from_le_bytes(sqlite[12..16].try_into().unwrap()), 6);
        assert!(image("/usr/lib/libz.1.dylib").is_none());
    }
}
