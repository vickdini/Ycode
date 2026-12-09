//! `ycode flutter run`: runs a Flutter project's Dart code in Ycode without a
//! Mac, Xcode, or the iOS SDK.
//!
//! A debug iOS simulator app is a generic native shell plus three things that
//! depend on the project or its Flutter version:
//!
//! - `Frameworks/App.framework/flutter_assets`, which `flutter build bundle
//!   --debug` makes on any host. Its Dart kernel is host independent, and its
//!   `vm_snapshot_data` and `isolate_snapshot_data` are the host's JIT core
//!   snapshots, which the iOS debug engine accepts from a Windows host too
//!   (they differ from the macOS ones only in a few embedded bytes).
//! - `Frameworks/Flutter.framework`, the iOS simulator debug engine for the
//!   SDK's engine revision, from Google's public Flutter artifact storage.
//!   Ycode caches it per revision, keeping only the arm64 slice.
//! - `Info.plist`, from the project's pubspec and its `ios/Runner/Info.plist`.
//!
//! The shells come from `tools/build-flutter-shells.sh`: one with an
//! application delegate for Flutter before 3.38, and one with a scene delegate
//! for 3.38 and later. Plugin-enabled variants carry prebuilt native code for
//! specific plugin versions, listed in the shell's `YcodeFlutterShell.json`.
//! Ycode keeps the frameworks of the plugins the project uses at exactly those
//! versions, drops the others, and lists the kept ones in Info.plist for the
//! shell to register.

use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use crate::{simulator, simulator_http, simulator_net::NetworkMode, simulator_preview, zip_archive};

/// `fs::canonicalize` without Windows' `\\?\` prefix on drive paths, which
/// some programs (and the output) don't handle well.
pub fn canonical(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    #[cfg(windows)]
    if let Some(rest) = path.to_str().and_then(|text| text.strip_prefix(r"\\?\"))
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return Ok(PathBuf::from(rest));
    }
    Ok(path)
}

pub(crate) const ARTIFACTS_URL: &str = "https://storage.googleapis.com/flutter_infra_release/flutter";
const SHELL_RELEASE_URL: &str = "https://github.com/vickdini/Ycode/releases/download/flutter-shells-1";
/// The engine archive is about 100 MB.
const MAX_DOWNLOAD: usize = 512 * 1024 * 1024;
const FLUTTER_SLICE: &str = "Flutter.xcframework/ios-arm64_x86_64-simulator/Flutter.framework/";
/// The first Flutter version whose app template uses UIKit scenes.
const SCENE_SHELL_SINCE: (u32, u32) = (3, 38);

pub const USAGE: &str =
    "ycode flutter run <project> [--device-profile <name>] [--screenshot <png-path>] [--record <mp4-or-gif-path>]";

#[derive(Debug, Default)]
struct Options {
    project: Option<PathBuf>,
    device_profile: Option<OsString>,
    screenshot: Option<PathBuf>,
    record: Option<PathBuf>,
}

/// `ycode flutter run …`, with the arguments after `run`.
pub fn run(args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    let options = parse(args)?;
    let project = options.project.unwrap_or_else(|| PathBuf::from("."));
    let project = canonical(&project)
        .map_err(|error| format!("Could not open {}: {error}", project.display()))?;
    if !project.join("pubspec.yaml").is_file() {
        return Err(format!("No pubspec.yaml in {}.", project.display()));
    }
    let sdk = FlutterSdk::find()?;
    eprintln!("Building the Flutter bundle with {}...", sdk.root.display());
    let status = Command::new(&sdk.executable)
        .args(["build", "bundle", "--debug"])
        .current_dir(&project)
        .status()
        .map_err(|error| format!("Could not start {}: {error}", sdk.executable.display()))?;
    if !status.success() {
        return Err("flutter build bundle --debug failed.".into());
    }
    let app = project.join("build").join("ycode").join("Runner.app");
    assemble_app(&project, &project.join("build").join("flutter_assets"), &app, &sdk)?;
    if let Some(profile) = options.device_profile {
        // SAFETY: Ycode is single-threaded until the simulator starts.
        unsafe { env::set_var("YCODE_DEVICE_PROFILE", profile) };
    }
    if let Some(video) = options.record {
        // SAFETY: as above.
        unsafe { env::set_var("YCODE_RECORD", video) };
    }
    match options.screenshot {
        Some(png) => simulator::run(
            &app,
            Some(&png),
            None,
            simulator::ScriptedLinks::default().with_env(),
        ),
        None => simulator_preview::launch_app(app),
    }
}

/// Builds `app` from the project's Flutter bundle in `assets`, the engine for
/// `sdk`, and the launcher shell for its Flutter version.
pub(crate) fn assemble_app(project: &Path, assets: &Path, app: &Path, sdk: &FlutterSdk) -> Result<(), String> {
    let native = read_native_plugins(project)?;
    native_assets_check(project)?;
    let version = sdk.version()?;
    let engine = sdk.engine_revision()?;
    let kind = if version >= SCENE_SHELL_SINCE { "scene" } else { "classic" };
    let cache = cache_dir()?;
    let shell_kind = if native.is_empty() { kind.to_owned() } else { format!("{kind}-plugins") };
    let shell = shell_zip(&cache, &shell_kind)?;
    let bytes = fs::read(&shell).map_err(|error| format!("Could not read {}: {error}", shell.display()))?;
    let archive = zip_archive::Archive::from_bytes(&bytes)?;
    let plugins = shell_plugins(project, &native, &shell, &shell_manifest(&archive)?)?;
    let framework = engine_framework(&cache, &engine)?;
    assemble(project, assets, &archive, &shell, &framework, app, kind, &plugins)?;
    eprintln!(
        "Assembled {} (Flutter {}.{}, engine {}, {shell_kind} shell).",
        app.display(),
        version.0,
        version.1,
        &engine[..engine.len().min(10)]
    );
    Ok(())
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| format!("{name} requires a value. Usage: {USAGE}"))
        };
        match arg.to_str() {
            Some("--device-profile") => options.device_profile = Some(value("--device-profile")?),
            Some("--screenshot") => options.screenshot = Some(PathBuf::from(value("--screenshot")?)),
            Some("--record") => options.record = Some(PathBuf::from(value("--record")?)),
            Some(flag) if flag.starts_with("--") => return Err(format!("Usage: {USAGE}")),
            _ if options.project.is_none() => options.project = Some(PathBuf::from(arg)),
            _ => return Err(format!("Usage: {USAGE}")),
        }
    }
    Ok(options)
}

pub(crate) struct FlutterSdk {
    pub(crate) root: PathBuf,
    pub(crate) executable: PathBuf,
}

impl FlutterSdk {
    /// The SDK in `FLUTTER_ROOT`, else the one whose `flutter` is on PATH.
    pub(crate) fn find() -> Result<Self, String> {
        let name = if cfg!(windows) { "flutter.bat" } else { "flutter" };
        if let Some(root) = env::var_os("FLUTTER_ROOT").map(PathBuf::from) {
            let executable = root.join("bin").join(name);
            if executable.is_file() {
                return Ok(Self { root, executable });
            }
        }
        let path = env::var_os("PATH").unwrap_or_default();
        for dir in env::split_paths(&path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                let resolved = canonical(&candidate).unwrap_or(candidate);
                if let Some(root) = resolved.parent().and_then(Path::parent) {
                    return Ok(Self {
                        root: root.to_path_buf(),
                        executable: resolved.clone(),
                    });
                }
            }
        }
        // The Flutter that `ycode flutter install` put in place.
        if let Some(root) = crate::flutter_install::install_dir() {
            let executable = crate::flutter_install::launcher(&root);
            if executable.is_file() {
                return Ok(Self { root, executable });
            }
        }
        Err("Flutter was not found. Run `ycode flutter install`, add Flutter's bin folder to PATH, or set FLUTTER_ROOT.".into())
    }

    fn version_json(&self) -> Option<serde_json::Value> {
        let text = fs::read_to_string(self.root.join("bin/cache/flutter.version.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// The framework's major and minor version.
    pub(crate) fn version(&self) -> Result<(u32, u32), String> {
        let text = self
            .version_json()
            .and_then(|json| json["frameworkVersion"].as_str().map(str::to_owned))
            .or_else(|| fs::read_to_string(self.root.join("version")).ok())
            .ok_or("Could not read the Flutter SDK's version.")?;
        parse_version(&text).ok_or_else(|| format!("Unexpected Flutter version {text:?}."))
    }

    /// The engine revision whose artifacts the SDK uses: `bin/cache/engine.stamp`
    /// (written when the tool downloads them), else `bin/internal/engine.version`.
    pub(crate) fn engine_revision(&self) -> Result<String, String> {
        [
            self.root.join("bin/cache/engine.stamp"),
            self.root.join("bin/internal/engine.version"),
        ]
        .iter()
        .filter_map(|path| fs::read_to_string(path).ok())
        .map(|text| text.trim().to_owned())
        .chain(
            self.version_json()
                .and_then(|json| json["engineRevision"].as_str().map(str::to_owned)),
        )
        .find(|revision| revision.len() >= 7 && revision.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "Could not read the Flutter SDK's engine revision.".into())
    }
}

fn parse_version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split(['.', '-']);
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn read_native_plugins(project: &Path) -> Result<Vec<NativePlugin>, String> {
    let path = project.join(".flutter-plugins-dependencies");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("Could not read {}: {error}", path.display())),
    };
    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("Could not read .flutter-plugins-dependencies: {error}"))?;
    Ok(native_ios_plugins(&json))
}

/// The device release shell does not contain simulator plugin frameworks.
pub(crate) fn native_plugins_check(project: &Path) -> Result<(), String> {
    let native = read_native_plugins(project)?;
    if native.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} uses plugins with native iOS code ({}). Ycode's IPA builder does not support native plugins yet.",
        project.display(),
        native.iter().map(|plugin| plugin.name.as_str()).collect::<Vec<_>>().join(", ")
    ))
}

/// A native plugin in a plugins shell, as its `YcodeFlutterShell.json` lists it.
#[derive(Debug, PartialEq, Eq)]
struct ShellPlugin {
    /// The package, which names its framework.
    name: String,
    /// The plugin's Objective-C runtime class name.
    class: String,
    /// The registrar key, the plugin class's source name.
    registrar: String,
}

/// The shell's `Runner.app/YcodeFlutterShell.json`.
fn shell_manifest(archive: &zip_archive::Archive<&[u8]>) -> Result<serde_json::Value, String> {
    let Some(entry) = archive.entries.iter().find(|entry| entry.name == "Runner.app/YcodeFlutterShell.json") else {
        return Ok(serde_json::Value::Null);
    };
    serde_json::from_slice(&archive.read(entry)?)
        .map_err(|error| format!("Could not read the shell's YcodeFlutterShell.json: {error}"))
}

/// The shell's plugins for the project's native iOS plugins. Fails naming
/// the plugins the shell lacks at the version the project resolves.
fn shell_plugins(
    project: &Path,
    native: &[NativePlugin],
    shell: &Path,
    manifest: &serde_json::Value,
) -> Result<Vec<ShellPlugin>, String> {
    if native.is_empty() {
        return Ok(Vec::new());
    }
    let Some(available) = manifest["plugins"].as_object() else {
        return Err(format!(
            "{} predates Ycode's list of shell plugins. Rebuild it with tools/build-flutter-shells.sh, or reinstall Ycode.",
            shell.display()
        ));
    };
    let mut supported = Vec::new();
    let mut unsupported = Vec::new();
    for NativePlugin { name, version } in native {
        let plugin = &available.get(name.as_str()).cloned().unwrap_or_default();
        let field = |key: &str| plugin[key].as_str().map(str::to_owned);
        match (version, field("version"), field("class"), field("registrar")) {
            (Some(version), Some(shell_version), Some(class), Some(registrar)) if *version == shell_version => {
                supported.push(ShellPlugin { name: name.clone(), class, registrar });
            }
            (Some(version), ..) => unsupported.push(format!("{name} {version}")),
            _ => unsupported.push(name.clone()),
        }
    }
    if unsupported.is_empty() {
        return Ok(supported);
    }
    let mut versions: Vec<String> = available
        .iter()
        .map(|(name, plugin)| format!("{name} {}", plugin["version"].as_str().unwrap_or("?")))
        .collect();
    versions.sort();
    Err(format!(
        "{} uses iOS plugins unsupported by Ycode's Flutter simulator shells ({}). Supported native plugin versions: {}. Pin a supported version in pubspec.yaml, or build the app on a Mac and open it with `ycode preview`.",
        project.display(),
        unsupported.join(", "),
        versions.join(", ")
    ))
}

/// Fails with the names of packages with a build hook (`hook/build.dart`),
/// which compiles or bundles native code as Dart native assets, such as
/// `objective_c`, which `path_provider_foundation` 2.6 uses.
pub(crate) fn native_assets_check(project: &Path) -> Result<(), String> {
    let Ok(text) = fs::read_to_string(project.join(".dart_tool/package_config.json")) else {
        return Ok(());
    };
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("Could not read package_config.json: {error}"))?;
    let base = project.join(".dart_tool");
    let hooks: Vec<String> = json["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|package| {
            package["rootUri"]
                .as_str()
                .and_then(|uri| package_root(&base, uri))
                .is_some_and(|root| root.join("hook").join("build.dart").is_file())
        })
        .filter_map(|package| package["name"].as_str().map(str::to_owned))
        .collect();
    if hooks.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} depends on packages with native build hooks ({}), whose native code `ycode flutter run` can't build for iOS without a Mac. Build the app on a Mac and run it with `ycode preview`.",
        project.display(),
        hooks.join(", ")
    ))
}

/// A package's folder from its `rootUri`, relative to `.dart_tool` or a `file:` URI.
pub(crate) fn package_root(base: &Path, uri: &str) -> Option<PathBuf> {
    if uri.starts_with("file:") {
        return url::Url::parse(uri).ok()?.to_file_path().ok();
    }
    Some(base.join(uri))
}

#[derive(Debug, PartialEq, Eq)]
struct NativePlugin {
    name: String,
    version: Option<String>,
}

fn native_ios_plugins(json: &serde_json::Value) -> Vec<NativePlugin> {
    json["plugins"]["ios"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|plugin| plugin["native_build"].as_bool() != Some(false))
        .filter_map(|plugin| {
            let name = plugin["name"].as_str()?.to_owned();
            let version = plugin["path"].as_str()
                .and_then(|path| fs::read_to_string(Path::new(path).join("pubspec.yaml")).ok())
                .and_then(|pubspec| {
                    let (package_name, version) = pubspec_fields(&pubspec);
                    version.filter(|_| package_name.as_deref() == Some(&name))
                });
            Some(NativePlugin { name, version })
        })
        .collect()
}

/// The per-user cache folder: `YCODE_CACHE_DIR`, else the platform's.
pub(crate) fn cache_dir() -> Result<PathBuf, String> {
    if let Some(dir) = env::var_os("YCODE_CACHE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    let base = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Ycode").join("Cache"))
    } else if cfg!(target_os = "macos") {
        env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Caches/Ycode"))
    } else {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .map(|dir| dir.join("ycode"))
    };
    base.ok_or_else(|| "Could not find a cache folder; set YCODE_CACHE_DIR.".into())
}

pub(crate) fn download(url: &str) -> Result<Vec<u8>, String> {
    let request = simulator_http::Request {
        method: "GET".into(),
        url: url.into(),
        timeout: 600.0,
        ..Default::default()
    };
    let response = simulator_http::fetch_with_limit(request, NetworkMode::Online, MAX_DOWNLOAD)
        .map_err(|failure| format!("Could not download {url}: {}", failure.description))?;
    if response.status != 200 {
        return Err(format!("Could not download {url}: HTTP {}.", response.status));
    }
    Ok(response.body)
}

/// The cached iOS simulator debug Flutter.framework for `revision`,
/// downloading it once.
fn engine_framework(cache: &Path, revision: &str) -> Result<PathBuf, String> {
    let dir = cache.join("flutter-engines").join(revision);
    let framework = dir.join("Flutter.framework");
    if framework.join("Flutter").is_file() {
        return Ok(framework);
    }
    let url = format!("{ARTIFACTS_URL}/{revision}/ios/artifacts.zip");
    eprintln!("Downloading the Flutter engine {revision} for the iOS simulator...");
    let bytes = download(&url)?;
    let archive = zip_archive::Archive::from_bytes(&bytes)?;
    let staging = dir.with_extension("partial");
    let _ = fs::remove_dir_all(&staging);
    let partial = staging.join("Flutter.framework");
    if archive.extract(FLUTTER_SLICE, &partial)? == 0 {
        return Err(format!("{url} has no {FLUTTER_SLICE}."));
    }
    // Ycode runs the arm64 slice; drop the x86_64 one.
    let binary = partial.join("Flutter");
    let contents = fs::read(&binary).map_err(|error| error.to_string())?;
    if let Some(thin) = arm64_slice(&contents) {
        fs::write(&binary, thin).map_err(|error| error.to_string())?;
    }
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&staging, &dir)
        .map_err(|error| format!("Could not cache the engine in {}: {error}", dir.display()))?;
    Ok(framework)
}

/// The arm64 slice of a universal (fat) Mach-O file.
fn arm64_slice(bytes: &[u8]) -> Option<&[u8]> {
    const FAT_MAGIC: u32 = 0xcafe_babe;
    const CPU_TYPE_ARM64: u32 = 0x0100_000c;
    let word = |offset: usize| {
        bytes
            .get(offset..offset + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    if word(0)? != FAT_MAGIC {
        return None;
    }
    (0..word(4)? as usize).find_map(|index| {
        let arch = 8 + 20 * index;
        (word(arch)? == CPU_TYPE_ARM64).then_some(())?;
        let offset = word(arch + 8)? as usize;
        let size = word(arch + 12)? as usize;
        bytes.get(offset..offset + size)
    })
}

/// The launcher shell archive: from `YCODE_FLUTTER_SHELLS`, next to the
/// Ycode executable, from the cache, or downloaded from Ycode's latest release.
pub(crate) fn shell_zip(cache: &Path, kind: &str) -> Result<PathBuf, String> {
    let name = format!("flutter-shell-{kind}.zip");
    let mut dirs: Vec<PathBuf> = env::var_os("YCODE_FLUTTER_SHELLS").map(PathBuf::from).into_iter().collect();
    if let Some(exe_dir) = env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) {
        dirs.push(exe_dir.join("flutter-shells"));
        dirs.push(exe_dir.join("../share/ycode/flutter-shells"));
        // A development build in target/release finds `tools/build-flutter-shells.sh` output.
        dirs.push(exe_dir.join("../flutter-shells"));
    }
    dirs.push(cache.join("flutter-shells"));
    if let Some(found) = dirs.iter().map(|dir| dir.join(&name)).find(|path| path.is_file()) {
        return Ok(found);
    }
    if kind.ends_with("-plugins") {
        return Err(format!("Missing {name}. Install a Ycode package that includes native Flutter plugins, or provide the shell through YCODE_FLUTTER_SHELLS."));
    }
    let url = format!("{SHELL_RELEASE_URL}/{name}");
    eprintln!("Downloading the {kind} Flutter shell...");
    let bytes = download(&url)?;
    zip_archive::Archive::from_bytes(&bytes)?;
    let path = cache.join("flutter-shells").join(&name);
    fs::create_dir_all(cache.join("flutter-shells")).map_err(|error| error.to_string())?;
    fs::write(&path, bytes).map_err(|error| format!("Could not save {}: {error}", path.display()))?;
    Ok(path)
}

pub(crate) fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|error| format!("Could not create {}: {error}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|error| format!("Could not read {}: {error}", from.display()))? {
        let entry = entry.map_err(|error| error.to_string())?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(|error| error.to_string())?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)
                .map_err(|error| format!("Could not copy to {}: {error}", target.display()))?;
        }
    }
    Ok(())
}

/// Builds `app` from the shell, the engine, the project's Flutter bundle, and
/// its Info.plist.
#[allow(clippy::too_many_arguments)]
fn assemble(
    project: &Path,
    assets: &Path,
    archive: &zip_archive::Archive<&[u8]>,
    shell: &Path,
    framework: &Path,
    app: &Path,
    kind: &str,
    plugins: &[ShellPlugin],
) -> Result<(), String> {
    if !assets.join("kernel_blob.bin").is_file() {
        return Err(format!("{} has no kernel_blob.bin.", assets.display()));
    }
    let _ = fs::remove_dir_all(app);
    archive.extract("Runner.app/", app)?;
    if !app.join("Runner").is_file() {
        return Err(format!("{} is not a Ycode Flutter shell.", shell.display()));
    }
    keep_plugins(app, plugins)?;
    copy_dir(framework, &app.join("Frameworks/Flutter.framework"))?;
    copy_dir(assets, &app.join("Frameworks/App.framework/flutter_assets"))?;
    let mut info = info_plist(project, &app.join("Info.plist"), kind)?;
    let registrations = plugins
        .iter()
        .map(|plugin| {
            let mut entry = plist::Dictionary::new();
            entry.insert("class".into(), plugin.class.clone().into());
            entry.insert("registrar".into(), plugin.registrar.clone().into());
            plist::Value::Dictionary(entry)
        })
        .collect();
    info.insert("YcodeNativePlugins".into(), plist::Value::Array(registrations));
    plist::Value::Dictionary(info)
        .to_file_xml(app.join("Info.plist"))
        .map_err(|error| format!("Could not write Info.plist: {error}"))
}

/// Removes the frameworks of the shell's plugins the project doesn't use. The shell links them weakly, so the app
/// starts without them, and Ycode loads only the ones it registers.
fn keep_plugins(app: &Path, plugins: &[ShellPlugin]) -> Result<(), String> {
    let frameworks = app.join("Frameworks");
    let Ok(entries) = fs::read_dir(&frameworks) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str().and_then(|name| name.strip_suffix(".framework")) else {
            continue;
        };
        if matches!(name, "Flutter" | "App") || plugins.iter().any(|plugin| plugin.name == name) {
            continue;
        }
        fs::remove_dir_all(entry.path())
            .map_err(|error| format!("Could not remove {}: {error}", entry.path().display()))?;
    }
    Ok(())
}

/// The top-level `name:` and `version:` of a pubspec.
fn pubspec_fields(text: &str) -> (Option<String>, Option<String>) {
    let field = |key: &str| {
        text.lines().find_map(|line| {
            let value = line.strip_prefix(key)?.strip_prefix(':')?;
            let value = value.split(" #").next()?.trim().trim_matches(['"', '\'']);
            (!value.is_empty()).then(|| value.to_owned())
        })
    };
    (field("name"), field("version"))
}

/// The value of `PRODUCT_BUNDLE_IDENTIFIER` for the Runner target in the
/// project's Xcode project, if it has one.
fn xcode_bundle_identifier(project: &Path) -> Option<String> {
    let text = fs::read_to_string(project.join("ios/Runner.xcodeproj/project.pbxproj")).ok()?;
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("PRODUCT_BUNDLE_IDENTIFIER = "))
        .map(|value| value.trim_end_matches(';').trim_matches('"').to_owned())
        .find(|value| !value.contains("RunnerTests") && !value.contains('$'))
}

/// Info.plist: the shell's, the keys of the project's `ios/Runner/Info.plist`
/// that need no build settings, then the app's identity from the pubspec.
pub(crate) fn info_plist(project: &Path, shell_plist: &Path, kind: &str) -> Result<plist::Dictionary, String> {
    let mut info = plist::Value::from_file(shell_plist)
        .ok()
        .and_then(plist::Value::into_dictionary)
        .ok_or("The shell has no Info.plist.")?;
    let shell_scene = info.get("UIApplicationSceneManifest").cloned();
    // The shell's display name is its own ("Runner"), not the app's.
    info.remove("CFBundleDisplayName");
    if let Some(project_info) = plist::Value::from_file(project.join("ios/Runner/Info.plist"))
        .ok()
        .and_then(plist::Value::into_dictionary)
    {
        for (key, value) in project_info {
            let skip = matches!(
                key.as_str(),
                "CFBundleExecutable"
                    | "UIMainStoryboardFile"
                    | "UILaunchStoryboardName"
                    | "UIApplicationSceneManifest"
                    | "NSPrincipalClass"
            );
            if !skip && !uses_build_setting(&value) {
                info.insert(key, value);
            }
        }
    }
    // The shell's scene configuration names its own scene delegate.
    match (kind, shell_scene) {
        ("scene" | "scene-release", Some(manifest)) => {
            info.insert("UIApplicationSceneManifest".into(), manifest);
        }
        _ => {
            info.remove("UIApplicationSceneManifest");
        }
    }
    // Flutter 3.50's FlutterMetalLayer hands out at most three IOSurface
    // textures and spins for up to a second, burning emulated CPU time, when
    // none is free, which happens while the main thread is busy (a hot reload,
    // for one). A plain CAMetalLayer gets its drawables from Ycode at once.
    if kind != "scene-release" && !info.contains_key("FLTUseFlutterMetalLayer") {
        info.insert("FLTUseFlutterMetalLayer".into(), plist::Value::Boolean(false));
    }
    let text = fs::read_to_string(project.join("pubspec.yaml")).unwrap_or_default();
    let (name, version) = pubspec_fields(&text);
    let name = name.unwrap_or_else(|| "app".into());
    let (short, build) = match version.as_deref().and_then(|v| v.split_once('+')) {
        Some((short, build)) => (short.to_owned(), build.to_owned()),
        None => (version.clone().unwrap_or_else(|| "1.0.0".into()), "1".into()),
    };
    let identifier = xcode_bundle_identifier(project)
        .unwrap_or_else(|| format!("com.example.{}", name.replace('_', "")));
    let display = match info.get("CFBundleDisplayName").and_then(plist::Value::as_string) {
        Some(display) => display.to_owned(),
        None => title_case(&name),
    };
    for (key, value) in [
        ("CFBundleExecutable", "Runner".to_owned()),
        ("CFBundleIdentifier", identifier),
        ("CFBundleName", name),
        ("CFBundleDisplayName", display),
        ("CFBundleShortVersionString", short),
        ("CFBundleVersion", build),
    ] {
        info.insert(key.into(), plist::Value::String(value));
    }
    Ok(info)
}

fn uses_build_setting(value: &plist::Value) -> bool {
    match value {
        plist::Value::String(text) => text.contains("$("),
        plist::Value::Array(items) => items.iter().any(uses_build_setting),
        plist::Value::Dictionary(entries) => entries.values().any(uses_build_setting),
        _ => false,
    }
}

/// `hello_world` becomes `Hello World`, as Flutter's template display name.
fn title_case(name: &str) -> String {
    name.split('_')
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_versions_and_pubspec_fields() {
        assert_eq!(parse_version("3.50.1"), Some((3, 50)));
        assert_eq!(parse_version("3.38.0-0.1.pre\n"), Some((3, 38)));
        assert!(parse_version("3.38.0") >= Some(SCENE_SHELL_SINCE));
        assert!(parse_version("3.32.8") < Some(SCENE_SHELL_SINCE));
        let pubspec = "name: hello_ycode\ndescription: \"x\"\nversion: 1.2.3+4 # build\nenvironment:\n  sdk: ^3.8.1\n";
        assert_eq!(
            pubspec_fields(pubspec),
            (Some("hello_ycode".into()), Some("1.2.3+4".into()))
        );
        assert_eq!(title_case("hello_ycode"), "Hello Ycode");
    }

    #[test]
    fn finds_plugins_with_native_ios_code() {
        let json: serde_json::Value = serde_json::from_str(
            r#"{"plugins":{"ios":[
                {"name":"shared_preferences_foundation","native_build":true},
                {"name":"dart_only","native_build":false}
            ],"android":[{"name":"x","native_build":true}]}}"#,
        )
        .unwrap();
        assert_eq!(
            native_ios_plugins(&json),
            [NativePlugin { name: "shared_preferences_foundation".into(), version: None }]
        );
        assert!(native_ios_plugins(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn selects_only_the_native_versions_in_the_simulator_shells() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let plugin = project.join("resolved-package");
        fs::create_dir(&plugin).unwrap();
        fs::write(
            project.join(".flutter-plugins-dependencies"),
            serde_json::json!({"plugins": {"ios": [{
                "name": "path_provider_foundation",
                "path": plugin,
                "native_build": true
            }]}}).to_string(),
        ).unwrap();
        let manifest = serde_json::json!({"kind": "scene-plugins", "plugins": {
            "path_provider_foundation": {
                "version": "2.4.2",
                "class": "_TtC24path_provider_foundation18PathProviderPlugin",
                "registrar": "PathProviderPlugin"
            },
            "sqflite_darwin": {"version": "2.4.2", "class": "SqflitePlugin", "registrar": "SqflitePlugin"}
        }});
        let shell = Path::new("flutter-shell-scene-plugins.zip");
        let select = |manifest: &serde_json::Value| {
            shell_plugins(project, &read_native_plugins(project).unwrap(), shell, manifest)
        };
        let pubspec = plugin.join("pubspec.yaml");
        fs::write(&pubspec, "name: path_provider_foundation\nversion: 2.4.2\n").unwrap();
        assert_eq!(
            select(&manifest).unwrap(),
            [ShellPlugin {
                name: "path_provider_foundation".into(),
                class: "_TtC24path_provider_foundation18PathProviderPlugin".into(),
                registrar: "PathProviderPlugin".into(),
            }]
        );
        assert!(native_plugins_check(project).is_err());
        fs::write(&pubspec, "name: path_provider_foundation\nversion: 2.5.0\n").unwrap();
        let error = select(&manifest).unwrap_err();
        assert!(error.contains("(path_provider_foundation 2.5.0)"), "{error}");
        assert!(error.contains("path_provider_foundation 2.4.2, sqflite_darwin 2.4.2"), "{error}");
        // A shell from before the plugin list.
        assert!(select(&serde_json::json!({"kind": "scene-plugins"})).unwrap_err().contains("predates"));
        assert!(shell_plugins(project, &[], shell, &serde_json::Value::Null).unwrap().is_empty());
    }

    #[test]
    fn keeps_only_the_registered_plugin_frameworks() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path();
        for name in ["Flutter", "App", "sqflite_darwin", "url_launcher_ios"] {
            fs::create_dir_all(app.join(format!("Frameworks/{name}.framework"))).unwrap();
        }
        let sqflite = ShellPlugin {
            name: "sqflite_darwin".into(),
            class: "SqflitePlugin".into(),
            registrar: "SqflitePlugin".into(),
        };
        keep_plugins(app, &[sqflite]).unwrap();
        let mut left: Vec<_> = fs::read_dir(app.join("Frameworks"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["App.framework", "Flutter.framework", "sqflite_darwin.framework"]);
    }

    #[test]
    fn takes_the_arm64_slice_of_a_universal_binary() {
        let mut fat = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2];
        for (cpu, offset, size) in [(0x0100_0007_u32, 64_u32, 4_u32), (0x0100_000c, 68, 4)] {
            for word in [cpu, 0, offset, size, 0] {
                fat.extend_from_slice(&word.to_be_bytes());
            }
        }
        fat.resize(64, 0);
        fat.extend_from_slice(b"x86_arm6");
        assert_eq!(arm64_slice(&fat), Some(&b"arm6"[..]));
        assert_eq!(arm64_slice(b"\xcf\xfa\xed\xfe"), None);
    }

    #[test]
    fn info_plist_takes_the_project_identity_and_the_shell_scene() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        fs::write(project.join("pubspec.yaml"), "name: my_app\nversion: 2.0.0+7\n").unwrap();
        fs::create_dir_all(project.join("ios/Runner")).unwrap();
        let mut runner = plist::Dictionary::new();
        runner.insert("CFBundleDisplayName".into(), "My App".into());
        runner.insert("CFBundleIdentifier".into(), "$(PRODUCT_BUNDLE_IDENTIFIER)".into());
        runner.insert("UIMainStoryboardFile".into(), "Main".into());
        runner.insert("LSApplicationQueriesSchemes".into(), plist::Value::Array(vec!["https".into()]));
        plist::Value::Dictionary(runner).to_file_xml(project.join("ios/Runner/Info.plist")).unwrap();
        let mut shell = plist::Dictionary::new();
        shell.insert("UIApplicationSceneManifest".into(), plist::Dictionary::new().into());
        shell.insert("CFBundleDisplayName".into(), "Runner".into());
        let shell_path = project.join("shell.plist");
        plist::Value::Dictionary(shell).to_file_xml(&shell_path).unwrap();
        let info = info_plist(project, &shell_path, "scene").unwrap();
        let text = |key: &str| info.get(key).and_then(plist::Value::as_string).map(str::to_owned);
        assert_eq!(text("CFBundleDisplayName").as_deref(), Some("My App"));
        assert_eq!(text("CFBundleIdentifier").as_deref(), Some("com.example.myapp"));
        assert_eq!(text("CFBundleShortVersionString").as_deref(), Some("2.0.0"));
        assert_eq!(text("CFBundleVersion").as_deref(), Some("7"));
        assert!(info.contains_key("LSApplicationQueriesSchemes"));
        assert!(info.contains_key("UIApplicationSceneManifest"));
        assert!(!info.contains_key("UIMainStoryboardFile"));
        assert_eq!(info.get("FLTUseFlutterMetalLayer"), Some(&plist::Value::Boolean(false)));
        let classic = info_plist(project, &shell_path, "classic").unwrap();
        assert!(!classic.contains_key("UIApplicationSceneManifest"));
        // Without a display name in the project, the pubspec's name, not the shell's.
        fs::remove_file(project.join("ios/Runner/Info.plist")).unwrap();
        let plain = info_plist(project, &shell_path, "scene").unwrap();
        assert_eq!(plain.get("CFBundleDisplayName").and_then(plist::Value::as_string), Some("My App"));
    }
}
