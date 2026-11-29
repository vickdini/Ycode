//! `ycode flutter build ipa`: builds a Flutter project's release app for
//! iPhones and iPads without a Mac, Xcode, or the iOS SDK.
//!
//! A release iOS app is a generic native shell plus what depends on the
//! project or its Flutter version:
//!
//! - `Frameworks/App.framework/App`, the project's Dart code compiled ahead of
//!   time. `flutter build bundle --release --target-platform ios` makes the
//!   same AOT kernel (`app.dill`) an Xcode build does, on any host, and Flutter's
//!   iOS `gen_snapshot`, which ships only for macOS, compiles it to a Mach-O
//!   dynamic library under `ycode tool`.
//! - `Frameworks/App.framework/flutter_assets`, from the same `flutter build
//!   bundle`, except its shaders: that command compiles them for Android, so
//!   they are compiled again for Metal with the SDK's `impellerc`, as an iOS
//!   build does.
//! - `Frameworks/Flutter.framework`, the device release engine for the SDK's
//!   engine revision, from Google's public Flutter artifact storage, cached
//!   with its `gen_snapshot` per revision.
//! - `Info.plist`, from the project's pubspec and `ios/Runner/Info.plist`, on
//!   top of the shell's, which carries the Xcode and SDK versions the shell was
//!   built with.
//!
//! The shell is `flutter-shell-scene-release.zip` from
//! `tools/build-flutter-shells.sh`.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use crate::{
    flutter_run::{self, FlutterSdk},
    zip_archive,
};

pub const USAGE: &str = "ycode flutter build ipa [<project>]";
/// The first Flutter version tested whose `gen_snapshot` writes Mach-O
/// dynamic libraries (`app-aot-macho-dylib`) itself.
const RELEASE_SINCE: (u32, u32) = (3, 50);
/// Flutter's iOS deployment target, which its template and engine use.
const MINIMUM_OS_VERSION: &str = "15.0";
const RELEASE_FRAMEWORK: &str = "Flutter.xcframework/ios-arm64/Flutter.framework/";
const GEN_SNAPSHOT: &str = "gen_snapshot_arm64";

/// `ycode flutter build …`, with the arguments after `build`.
pub fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    if args.next().is_none_or(|target| target != "ipa") {
        return Err(format!("Usage: {USAGE}"));
    }
    let project = args.next().map_or_else(|| PathBuf::from("."), PathBuf::from);
    if args.next().is_some() {
        return Err(format!("Usage: {USAGE}"));
    }
    let project = flutter_run::canonical(&project)
        .map_err(|error| format!("Could not open {}: {error}", project.display()))?;
    if !project.join("pubspec.yaml").is_file() {
        return Err(format!("No pubspec.yaml in {}.", project.display()));
    }
    let sdk = FlutterSdk::find()?;
    let version = sdk.version()?;
    if version < RELEASE_SINCE {
        return Err(format!(
            "Release builds need Flutter {}.{} or later; {} is Flutter {}.{}.",
            RELEASE_SINCE.0,
            RELEASE_SINCE.1,
            sdk.root.display(),
            version.0,
            version.1
        ));
    }
    let out = project.join("build").join("ycode-release");
    let assets = out.join("flutter_assets");
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|error| format!("Could not create {}: {error}", out.display()))?;

    eprintln!("Compiling the Dart code and assets with {}...", sdk.root.display());
    let status = Command::new(&sdk.executable)
        .args(["build", "bundle", "--release", "--target-platform", "ios", "--asset-dir"])
        .arg(&assets)
        .current_dir(&project)
        .status()
        .map_err(|error| format!("Could not start {}: {error}", sdk.executable.display()))?;
    if !status.success() {
        return Err("flutter build bundle --release failed.".into());
    }
    flutter_run::native_plugins_check(&project)?;
    flutter_run::native_assets_check(&project)?;
    let kernel = bundle_kernel(&project, &assets)?;
    compile_shaders(&project, &sdk, &assets)?;
    // Files an Xcode build leaves out.
    let _ = fs::remove_file(assets.join(".last_build_id"));
    let _ = fs::remove_dir(assets.join("native_assets"));

    let engine = sdk.engine_revision()?;
    let cache = flutter_run::cache_dir()?;
    let release = release_engine(&cache, &engine)?;
    let aot = out.join("aot");
    compile_app(&release.join(GEN_SNAPSHOT), &kernel, &aot)?;

    let shell = flutter_run::shell_zip(&cache, "scene-release")?;
    let app = out.join("Runner.app");
    assemble(&project, &shell, &release.join("Flutter.framework"), &aot, &assets, &app)?;
    eprintln!(
        "Built {} (Flutter {}.{}, engine {}). It is not signed yet.",
        app.display(),
        version.0,
        version.1,
        &engine[..engine.len().min(10)]
    );
    Ok(ExitCode::SUCCESS)
}

/// The `app.dill` of the `flutter build bundle` whose assets went to `assets`:
/// the one in the project's `.dart_tool/flutter_build/<configuration hash>/`
/// whose `release_flutter_bundle.stamp` lists outputs in `assets`. Flutter's
/// build cache leaves it untouched when nothing changed.
fn bundle_kernel(project: &Path, assets: &Path) -> Result<PathBuf, String> {
    let dir = project.join(".dart_tool").join("flutter_build");
    let entries = fs::read_dir(&dir).map_err(|error| format!("Could not read {}: {error}", dir.display()))?;
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|build| build.join("app.dill").is_file())
        .filter_map(|build| {
            let stamp = build.join("release_flutter_bundle.stamp");
            let modified = fs::metadata(&stamp).ok()?.modified().ok()?;
            let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&stamp).ok()?).ok()?;
            json["outputs"]
                .as_array()?
                .iter()
                .filter_map(serde_json::Value::as_str)
                .any(|output| Path::new(output).starts_with(assets))
                .then(|| (modified, build.join("app.dill")))
        })
        .max()
        .map(|(_, path)| path)
        .ok_or_else(|| format!("flutter build bundle left no app.dill for {} in {}.", assets.display(), dir.display()))
}

/// The host folder of the SDK's engine tools, such as `impellerc`.
fn host_tools(sdk: &Path) -> PathBuf {
    let host = if cfg!(windows) {
        "windows-x64"
    } else if cfg!(target_os = "macos") {
        "darwin-x64"
    } else if cfg!(target_arch = "aarch64") {
        "linux-arm64"
    } else {
        "linux-x64"
    };
    sdk.join("bin/cache/artifacts/engine").join(host)
}

/// Whether `bytes` is a shader compiled by `impellerc`: a flatbuffer whose
/// file identifier is `IPLR`.
fn is_compiled_shader(bytes: &[u8]) -> bool {
    bytes.get(4..8) == Some(b"IPLR")
}

/// The source of the shader asset `key`: a package's (`packages/<name>/…`),
/// the project's, or one of the two the Flutter tool adds from the framework.
fn shader_source(project: &Path, flutter: &Path, key: &str) -> Option<PathBuf> {
    if let Some(rest) = key.strip_prefix("packages/") {
        let (name, path) = rest.split_once('/')?;
        // A package's own `shaders/a.frag` is at its root; one it lists as
        // `packages/<name>/shaders/a.frag` is in its `lib` folder.
        let root = package_dir(project, name)?;
        return [root.join(path), root.join("lib").join(path)]
            .into_iter()
            .find(|path| path.is_file());
    }
    let own = project.join(key);
    if own.is_file() {
        return Some(own);
    }
    let framework = flutter.join("packages/flutter/lib/src");
    let path = match key {
        "shaders/ink_sparkle.frag" => framework.join("material/shaders/ink_sparkle.frag"),
        "shaders/stretch_effect.frag" => framework.join("widgets/shaders/stretch_effect.frag"),
        _ => return None,
    };
    path.is_file().then_some(path)
}

/// The folder of the package `name` in the project's `package_config.json`.
fn package_dir(project: &Path, name: &str) -> Option<PathBuf> {
    let text = fs::read_to_string(project.join(".dart_tool/package_config.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    let package = json["packages"].as_array()?.iter().find(|package| package["name"] == name)?;
    flutter_run::package_root(&project.join(".dart_tool"), package["rootUri"].as_str()?)
}

/// Compiles every shader in `assets` again for Metal, which the iOS engine
/// reads, with the arguments the Flutter tool gives `impellerc` for iOS.
fn compile_shaders(project: &Path, sdk: &FlutterSdk, assets: &Path) -> Result<(), String> {
    let mut shaders = Vec::new();
    collect_shaders(assets, assets, &mut shaders)?;
    if shaders.is_empty() {
        return Ok(());
    }
    let tools = host_tools(&sdk.root);
    let impellerc = tools.join(if cfg!(windows) { "impellerc.exe" } else { "impellerc" });
    if !impellerc.is_file() {
        return Err(format!("The shader compiler is missing at {}.", impellerc.display()));
    }
    for (key, output) in shaders {
        let source = shader_source(project, &sdk.root, &key)
            .ok_or_else(|| format!("Could not find the source of the shader {key}."))?;
        let spirv = output.with_extension("spirv-ycode");
        let result = Command::new(&impellerc)
            .arg("--runtime-stage-metal")
            .arg("--iplr")
            .arg(arg("--sl=", &output))
            .arg(arg("--spirv=", &spirv))
            .arg(arg("--input=", &source))
            .arg("--input-type=frag")
            .arg(arg("--include=", source.parent().unwrap_or(Path::new("."))))
            .arg(arg("--include=", &tools.join("shader_lib")))
            .output()
            .map_err(|error| format!("Could not start {}: {error}", impellerc.display()))?;
        let _ = fs::remove_file(&spirv);
        if !result.status.success() {
            return Err(format!(
                "impellerc could not compile {key} for Metal: {}",
                String::from_utf8_lossy(&result.stderr).trim()
            ));
        }
    }
    Ok(())
}

fn arg(name: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(name);
    arg.push(path);
    arg
}

/// The compiled shaders under `dir`, with their asset keys.
fn collect_shaders(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|error| format!("Could not read {}: {error}", dir.display()))? {
        let path = entry.map_err(|error| error.to_string())?.path();
        if path.is_dir() {
            collect_shaders(root, &path, out)?;
        } else if fs::read(&path).is_ok_and(|bytes| is_compiled_shader(&bytes)) {
            let key = path
                .strip_prefix(root)
                .map_err(|error| error.to_string())?
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push((key, path));
        }
    }
    Ok(())
}

/// The cached device release engine for `revision`: `Flutter.framework` and
/// the iOS `gen_snapshot`, downloading them once.
fn release_engine(cache: &Path, revision: &str) -> Result<PathBuf, String> {
    let dir = cache.join("flutter-engines").join(revision).join("ios-release");
    if dir.join("Flutter.framework/Flutter").is_file() && dir.join(GEN_SNAPSHOT).is_file() {
        return Ok(dir);
    }
    let url = format!("{}/{revision}/ios-release/artifacts.zip", flutter_run::ARTIFACTS_URL);
    eprintln!("Downloading the Flutter release engine {revision} for iPhones...");
    let bytes = flutter_run::download(&url)?;
    let archive = zip_archive::Archive::from_bytes(&bytes)?;
    let staging = dir.with_extension("partial");
    let _ = fs::remove_dir_all(&staging);
    if archive.extract(RELEASE_FRAMEWORK, &staging.join("Flutter.framework"))? == 0 {
        return Err(format!("{url} has no {RELEASE_FRAMEWORK}."));
    }
    let entry = archive
        .entries
        .iter()
        .find(|entry| entry.name == GEN_SNAPSHOT)
        .ok_or_else(|| format!("{url} has no {GEN_SNAPSHOT}."))?;
    fs::write(staging.join(GEN_SNAPSHOT), archive.read(entry)?).map_err(|error| error.to_string())?;
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&staging, &dir)
        .map_err(|error| format!("Could not cache the engine in {}: {error}", dir.display()))?;
    Ok(dir)
}

/// The `gen_snapshot` arguments for an iOS App.framework, as the Flutter tool
/// gives them, with paths relative to the tool's working folder. Ycode strips
/// the debug information in `gen_snapshot`, where the Flutter tool runs
/// Xcode's `strip` after `dsymutil`.
fn gen_snapshot_arguments() -> Vec<String> {
    [
        "--deterministic",
        "--snapshot_kind=app-aot-macho-dylib",
        "--macho=App.framework/App",
        &format!("--macho-min-os-version={MINIMUM_OS_VERSION}"),
        "--macho-rpath=@executable_path/Frameworks,@loader_path/Frameworks",
        "--macho-install-name=@rpath/App.framework/App",
        "--strip",
        "app.dill",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Compiles `kernel` to `<work>/App.framework/App` with the iOS
/// `gen_snapshot`, run by `ycode tool` in its own process.
fn compile_app(gen_snapshot: &Path, kernel: &Path, work: &Path) -> Result<(), String> {
    fs::create_dir_all(work.join("App.framework"))
        .map_err(|error| format!("Could not create {}: {error}", work.display()))?;
    fs::copy(kernel, work.join("app.dill"))
        .map_err(|error| format!("Could not copy {}: {error}", kernel.display()))?;
    let ycode = std::env::current_exe().map_err(|error| format!("Could not find Ycode: {error}"))?;
    eprintln!("Compiling the Dart code for iPhones (this takes a few minutes)...");
    let status = Command::new(ycode)
        .arg("tool")
        .arg("--dir")
        .arg(work)
        .arg(gen_snapshot)
        .args(gen_snapshot_arguments())
        .status()
        .map_err(|error| format!("Could not start gen_snapshot: {error}"))?;
    if !status.success() || !work.join("App.framework/App").is_file() {
        return Err(format!("gen_snapshot failed ({status})."));
    }
    let _ = fs::remove_file(work.join("app.dill"));
    Ok(())
}

/// App.framework's Info.plist: the project's `ios/Flutter/AppFrameworkInfo.plist`,
/// else the template's keys, with Flutter's minimum iOS version.
fn app_framework_info(project: &Path) -> plist::Dictionary {
    let mut info = plist::Value::from_file(project.join("ios/Flutter/AppFrameworkInfo.plist"))
        .ok()
        .and_then(plist::Value::into_dictionary)
        .unwrap_or_else(|| {
            [
                ("CFBundleDevelopmentRegion", "en"),
                ("CFBundleExecutable", "App"),
                ("CFBundleIdentifier", "io.flutter.flutter.app"),
                ("CFBundleInfoDictionaryVersion", "6.0"),
                ("CFBundleName", "App"),
                ("CFBundlePackageType", "FMWK"),
                ("CFBundleShortVersionString", "1.0"),
                ("CFBundleSignature", "????"),
                ("CFBundleVersion", "1.0"),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), plist::Value::String(value.to_owned())))
            .collect()
        });
    info.insert("MinimumOSVersion".into(), plist::Value::String(MINIMUM_OS_VERSION.into()));
    info
}

/// Builds `app` from the release shell, the engine, the compiled App.framework
/// binary in `aot`, the assets, and the project's Info.plist.
fn assemble(
    project: &Path,
    shell: &Path,
    framework: &Path,
    aot: &Path,
    assets: &Path,
    app: &Path,
) -> Result<(), String> {
    let _ = fs::remove_dir_all(app);
    let bytes = fs::read(shell).map_err(|error| format!("Could not read {}: {error}", shell.display()))?;
    zip_archive::Archive::from_bytes(&bytes)?.extract("Runner.app/", app)?;
    if !app.join("Runner").is_file() || !app.join("Base.lproj/LaunchScreen.storyboardc").is_dir() {
        return Err(format!("{} is not a Ycode release shell.", shell.display()));
    }
    let _ = fs::remove_file(app.join("YcodeFlutterShell.json"));
    flutter_run::copy_dir(framework, &app.join("Frameworks/Flutter.framework"))?;
    let app_framework = app.join("Frameworks/App.framework");
    fs::create_dir_all(&app_framework).map_err(|error| error.to_string())?;
    fs::copy(aot.join("App.framework/App"), app_framework.join("App")).map_err(|error| error.to_string())?;
    plist::Value::Dictionary(app_framework_info(project))
        .to_file_xml(app_framework.join("Info.plist"))
        .map_err(|error| format!("Could not write App.framework's Info.plist: {error}"))?;
    flutter_run::copy_dir(assets, &app_framework.join("flutter_assets"))?;
    let info = flutter_run::info_plist(project, &app.join("Info.plist"), "scene-release")?;
    plist::Value::Dictionary(info)
        .to_file_xml(app.join("Info.plist"))
        .map_err(|error| format!("Could not write Info.plist: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_shader_sources() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("app");
        let flutter = dir.path().join("flutter");
        let package = dir.path().join("pkg");
        for file in [
            project.join("shaders/own.frag"),
            flutter.join("packages/flutter/lib/src/material/shaders/ink_sparkle.frag"),
            flutter.join("packages/flutter/lib/src/widgets/shaders/stretch_effect.frag"),
            package.join("shaders/effect.frag"),
            package.join("lib/shaders/listed.frag"),
        ] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }
        fs::create_dir_all(project.join(".dart_tool")).unwrap();
        fs::write(
            project.join(".dart_tool/package_config.json"),
            r#"{"packages": [{"name": "effects", "rootUri": "../../pkg"}]}"#,
        )
        .unwrap();
        let source = |key| shader_source(&project, &flutter, key);
        assert_eq!(source("shaders/own.frag"), Some(project.join("shaders/own.frag")));
        assert_eq!(
            source("shaders/stretch_effect.frag"),
            Some(flutter.join("packages/flutter/lib/src/widgets/shaders/stretch_effect.frag"))
        );
        assert_eq!(
            source("shaders/ink_sparkle.frag"),
            Some(flutter.join("packages/flutter/lib/src/material/shaders/ink_sparkle.frag"))
        );
        assert_eq!(
            source("packages/effects/shaders/effect.frag"),
            Some(project.join(".dart_tool/../../pkg/shaders/effect.frag"))
        );
        assert_eq!(
            source("packages/effects/shaders/listed.frag"),
            Some(project.join(".dart_tool/../../pkg/lib/shaders/listed.frag"))
        );
        assert_eq!(source("packages/missing/a.frag"), None);
        assert_eq!(source("shaders/missing.frag"), None);
        assert!(is_compiled_shader(b"\x1c\0\0\0IPLR\0\0"));
        assert!(!is_compiled_shader(b"#version"));
    }

    #[test]
    fn compiles_the_app_framework_as_the_flutter_tool_does() {
        let args = gen_snapshot_arguments();
        assert!(args.contains(&"--snapshot_kind=app-aot-macho-dylib".to_owned()));
        assert!(args.contains(&"--macho-install-name=@rpath/App.framework/App".to_owned()));
        assert_eq!(args.last().map(String::as_str), Some("app.dill"));
    }
}
