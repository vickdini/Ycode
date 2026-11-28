//! `ycode flutter install`: downloads the current stable Flutter SDK into a
//! per-user folder, for hosts without Flutter, so `ycode flutter run` works
//! after installing Ycode alone.
//!
//! The SDK archive comes from Google's release index
//! (`releases_<os>.json` in Flutter's release storage), is streamed to disk
//! with progress and checked against the index's SHA-256, then extracted:
//! zip archives (Windows and macOS) by Ycode's zip reader, the Linux
//! `.tar.xz` by the system's `tar`. Flutter on Windows also needs Git, which
//! the Windows installer offers through winget. Either way it then adds
//! Ycode to Flutter's devices (`ycode flutter setup-device`).

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::Instant,
};

use crate::{simulator_http, simulator_net::NetworkMode, zip_archive};

const RELEASES_URL: &str = "https://storage.googleapis.com/flutter_infra_release/releases";

pub const USAGE: &str = "ycode flutter install [--force]";

/// Where `ycode flutter install` puts Flutter: `YCODE_FLUTTER_HOME`, else
/// `flutter` in `YCODE_CACHE_DIR` when that is set, else a per-user folder
/// (`%LOCALAPPDATA%\Ycode\flutter`, `~/Library/Application Support/Ycode/flutter`,
/// or `~/.local/share/ycode/flutter`).
pub fn install_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("YCODE_FLUTTER_HOME") {
        return Some(PathBuf::from(dir));
    }
    if let Some(cache) = env::var_os("YCODE_CACHE_DIR") {
        return Some(PathBuf::from(cache).join("flutter"));
    }
    data_dir().map(|dir| dir.join("flutter"))
}

/// Ycode's per-user data folder: `%LOCALAPPDATA%\Ycode`,
/// `~/Library/Application Support/Ycode`, or `~/.local/share/ycode`.
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Ycode"))
    } else if cfg!(target_os = "macos") {
        env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support/Ycode"))
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
            .map(|dir| dir.join("ycode"))
    }
}

/// The `flutter` launcher in an SDK folder.
pub fn launcher(root: &Path) -> PathBuf {
    root.join("bin").join(if cfg!(windows) { "flutter.bat" } else { "flutter" })
}

/// One SDK archive in the release index.
#[derive(Debug, PartialEq, Eq)]
struct Release {
    version: String,
    url: String,
    sha256: String,
}

fn host_os() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// The current stable release for this host from `releases_<os>.json`.
fn stable_release(index: &serde_json::Value, arch: &str) -> Result<Release, String> {
    let base = index["base_url"].as_str().ok_or("The Flutter release index has no base_url.")?;
    let hash = index["current_release"]["stable"]
        .as_str()
        .ok_or("The Flutter release index names no stable release.")?;
    let releases = index["releases"].as_array().ok_or("The Flutter release index lists no releases.")?;
    let candidates: Vec<_> = releases.iter().filter(|release| release["hash"].as_str() == Some(hash)).collect();
    let release = candidates
        .iter()
        .find(|release| release["dart_sdk_arch"].as_str() == Some(arch))
        .or_else(|| candidates.iter().find(|release| release["dart_sdk_arch"].is_null()))
        .or(candidates.first())
        .ok_or("The Flutter release index has no archive for the stable release.")?;
    let field = |name: &str| {
        release[name]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("The stable Flutter release has no {name}."))
    };
    Ok(Release {
        version: field("version")?,
        url: format!("{base}/{}", field("archive")?),
        sha256: field("sha256")?.to_ascii_lowercase(),
    })
}

/// Writes to a file while hashing what it writes.
struct HashingWriter {
    file: fs::File,
    digest: ring::digest::Context,
}

impl Write for HashingWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.file.write(bytes)?;
        self.digest.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `ycode flutter install …`, with the arguments after `install`.
pub fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    let mut force = false;
    for arg in args.by_ref() {
        match arg.to_str() {
            Some("--force") => force = true,
            _ => return Err(format!("Usage: {USAGE}")),
        }
    }
    let dir = install_dir().ok_or("Could not find a folder for Flutter; set YCODE_FLUTTER_HOME.")?;
    if launcher(&dir).is_file() && !force {
        println!("Flutter is already installed in {}.", dir.display());
        crate::flutter_device::register_after_install();
        return Ok(ExitCode::SUCCESS);
    }
    let parent = dir.parent().ok_or("Invalid Flutter folder.")?.to_path_buf();
    fs::create_dir_all(&parent).map_err(|error| format!("Could not create {}: {error}", parent.display()))?;

    let index_url = format!("{RELEASES_URL}/releases_{}.json", host_os());
    let request = simulator_http::Request {
        method: "GET".into(),
        url: index_url.clone(),
        timeout: 120.0,
        ..Default::default()
    };
    let response = simulator_http::fetch(request, NetworkMode::Online)
        .map_err(|failure| format!("Could not download {index_url}: {}", failure.description))?;
    if response.status != 200 {
        return Err(format!("Could not download {index_url}: HTTP {}.", response.status));
    }
    let index: serde_json::Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("Could not read {index_url}: {error}"))?;
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let release = stable_release(&index, arch)?;

    let extension = if release.url.ends_with(".tar.xz") { "tar.xz" } else { "zip" };
    let archive = parent.join(format!("flutter-{}.{extension}", release.version));
    eprintln!("Downloading Flutter {} from {}", release.version, release.url);
    let mut writer = HashingWriter {
        file: fs::File::create(&archive)
            .map_err(|error| format!("Could not create {}: {error}", archive.display()))?,
        digest: ring::digest::Context::new(&ring::digest::SHA256),
    };
    let started = Instant::now();
    let mut shown = 0;
    let result = simulator_http::download(&release.url, NetworkMode::Online, &mut writer, |done, total| {
        let megabytes = done / 1_000_000;
        if megabytes >= shown + 10 || Some(done) == total {
            shown = megabytes;
            match total {
                Some(total) => eprint!(
                    "\r  {megabytes} of {} MB ({}%)   ",
                    total / 1_000_000,
                    done * 100 / total.max(1)
                ),
                None => eprint!("\r  {megabytes} MB   "),
            }
        }
    });
    eprintln!();
    if let Err(error) = result.and_then(|_| writer.flush().map_err(|error| error.to_string())) {
        let _ = fs::remove_file(&archive);
        return Err(error);
    }
    let digest = hex(writer.digest.finish().as_ref());
    if digest != release.sha256 {
        let _ = fs::remove_file(&archive);
        return Err(format!(
            "The Flutter archive's SHA-256 is {digest}, not {} as the release index says.",
            release.sha256
        ));
    }
    eprintln!("Downloaded in {:.0} s; extracting...", started.elapsed().as_secs_f64());

    let staging = parent.join("flutter.partial");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|error| error.to_string())?;
    let extracted = if extension == "zip" {
        let source = zip_archive::FileSource::open(&archive)?;
        let zip = zip_archive::Archive::new(source)?;
        let mut shown = 0;
        zip.extract_with_progress("", &staging, |index, total| {
            let percent = index * 100 / total.max(1);
            if percent >= shown + 5 {
                shown = percent;
                eprint!("\r  {percent}%   ");
            }
        })
        .map(|_| ())
    } else {
        Command::new("tar")
            .arg("-xJf")
            .arg(&archive)
            .arg("-C")
            .arg(&staging)
            .status()
            .map_err(|error| format!("Could not run tar: {error}"))
            .and_then(|status| status.success().then_some(()).ok_or_else(|| "tar could not extract the Flutter archive.".into()))
    };
    eprintln!();
    let _ = fs::remove_file(&archive);
    extracted?;
    let sdk = staging.join("flutter");
    if !launcher(&sdk).is_file() {
        return Err("The Flutter archive has no flutter/bin.".into());
    }
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|error| format!("Could not replace {}: {error}", dir.display()))?;
    }
    fs::rename(&sdk, &dir).map_err(|error| format!("Could not move Flutter to {}: {error}", dir.display()))?;
    let _ = fs::remove_dir_all(&staging);
    println!(
        "Installed Flutter {} in {}. `ycode flutter run` uses it when no other Flutter is on PATH; add {} to PATH to use it elsewhere.",
        release.version,
        dir.display(),
        dir.join("bin").display()
    );
    crate::flutter_device::register_after_install();
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_stable_archive_for_the_host_architecture() {
        let index = serde_json::json!({
            "base_url": "https://example.com/releases",
            "current_release": {"stable": "abc", "beta": "def"},
            "releases": [
                {"hash": "def", "version": "4.0.0-1.pre", "archive": "beta/macos/b.zip", "dart_sdk_arch": "arm64", "sha256": "11"},
                {"hash": "abc", "version": "3.50.1", "archive": "stable/macos/x.zip", "dart_sdk_arch": "x64", "sha256": "22"},
                {"hash": "abc", "version": "3.50.1", "archive": "stable/macos/a.zip", "dart_sdk_arch": "arm64", "sha256": "AB"}
            ]
        });
        let release = stable_release(&index, "arm64").unwrap();
        assert_eq!(release.url, "https://example.com/releases/stable/macos/a.zip");
        assert_eq!(release.sha256, "ab");
        assert_eq!(stable_release(&index, "x64").unwrap().version, "3.50.1");
        assert!(stable_release(&serde_json::json!({}), "x64").is_err());
        assert_eq!(hex(&[0, 0xab]), "00ab");
    }
}
