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

pub const USAGE: &str = "ycode flutter build ipa [<project>]  (signs with the certificate and profile in YCODE_SIGNING_DIR or Ycode's signing folder)";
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
        "Built {} (Flutter {}.{}, engine {}).",
        app.display(),
        version.0,
        version.1,
        &engine[..engine.len().min(10)]
    );
    sign(&project, &app, &out)?;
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
    let binary = work.join("App.framework/App");
    if !status.success() || !binary.is_file() {
        return Err(format!("gen_snapshot failed ({status})."));
    }
    let bytes = fs::read(&binary).map_err(|error| error.to_string())?;
    match strip_local_symbols(&bytes) {
        Ok(stripped) => fs::write(&binary, stripped).map_err(|error| error.to_string())?,
        Err(reason) => eprintln!("Warning: App.framework/App keeps its local symbols: {reason}"),
    }
    let _ = fs::remove_file(work.join("app.dill"));
    Ok(())
}

const LC_CODE_SIGNATURE: u32 = 0x1d;
const LC_SEGMENT_64: u32 = 0x19;
const LC_SYMTAB: u32 = 0x2;
const LC_DYSYMTAB: u32 = 0xb;
/// Load commands that point at data in `__LINKEDIT` (`linkedit_data_command`).
const LINKEDIT_DATA_COMMANDS: [u32; 8] =
    [0x1d, 0x1e, 0x26, 0x29, 0x2b, 0x2e, 0x8000_0033, 0x8000_0034];

/// `gen_snapshot`'s Mach-O with only its external symbols, as Xcode's
/// `strip -x` leaves it, and without its ad-hoc signature, which signing
/// replaces. The Dart code's local symbols take about a fifth of the file.
/// Refuses layouts other than `gen_snapshot`'s: the symbol and string tables
/// last in `__LINKEDIT`, before the signature, and no indirect symbols.
fn strip_local_symbols(image: &[u8]) -> Result<Vec<u8>, String> {
    let u32_at = |offset: usize| {
        image
            .get(offset..offset + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or("truncated Mach-O")
    };
    let u64_at = |offset: usize| {
        image
            .get(offset..offset + 8)
            .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
            .ok_or("truncated Mach-O")
    };
    if u32_at(0)? != 0xfeed_facf {
        return Err("not a 64-bit Mach-O".into());
    }
    let command_count = u32_at(16)? as usize;
    let commands_end = 32 + u32_at(20)? as usize;
    let (mut symtab, mut dysymtab, mut linkedit, mut signature) = (None, None, None, None);
    let mut data_ends = Vec::new();
    let mut offset = 32;
    for _ in 0..command_count {
        let (kind, size) = (u32_at(offset)?, u32_at(offset + 4)? as usize);
        if size < 8 || offset + size > commands_end {
            return Err("bad load command".into());
        }
        match kind {
            LC_SYMTAB => symtab = Some(offset),
            LC_DYSYMTAB => dysymtab = Some(offset),
            LC_SEGMENT_64 if image.get(offset + 8..offset + 24) == Some(b"__LINKEDIT\0\0\0\0\0\0") => {
                linkedit = Some(offset);
            }
            LC_CODE_SIGNATURE => signature = Some(offset),
            _ => {}
        }
        if LINKEDIT_DATA_COMMANDS.contains(&kind) && kind != LC_CODE_SIGNATURE {
            data_ends.push(u32_at(offset + 8)? as usize + u32_at(offset + 12)? as usize);
        }
        offset += size;
    }
    let (symtab, dysymtab, linkedit) = match (symtab, dysymtab, linkedit) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => return Err("no symbol table".into()),
    };
    let symbols_at = u32_at(symtab + 8)? as usize;
    let strings_at = u32_at(symtab + 16)? as usize;
    let strings_end = strings_at + u32_at(symtab + 20)? as usize;
    // ntoc, nmodtab, nextrefsyms, nindirectsyms, nextrel, nlocrel
    for field in [36, 44, 52, 60, 68, 76] {
        if u32_at(dysymtab + field)? != 0 {
            return Err("unexpected dynamic symbol tables".into());
        }
    }
    let signature_at = match signature {
        Some(command) => u32_at(command + 8)? as usize,
        None => image.len(),
    };
    if data_ends.iter().any(|&end| end > symbols_at)
        || strings_at < symbols_at
        || strings_end > signature_at
        || signature_at > image.len()
    {
        return Err("unexpected __LINKEDIT layout".into());
    }
    let strings = &image[strings_at..strings_end];
    let mut kept_symbols = Vec::new();
    let mut kept_strings = b" \0".to_vec();
    let mut keep = |first: u32, count: u32| -> Result<u32, String> {
        for index in first..first + count {
            let entry = symbols_at + index as usize * 16;
            let mut symbol = image.get(entry..entry + 16).ok_or("truncated symbol table")?.to_vec();
            let name_at = u32::from_le_bytes(symbol[..4].try_into().unwrap()) as usize;
            let name = strings.get(name_at..).ok_or("bad symbol name")?;
            let name = &name[..name.iter().position(|&b| b == 0).ok_or("bad symbol name")?];
            symbol[..4].copy_from_slice(&(kept_strings.len() as u32).to_le_bytes());
            kept_strings.extend_from_slice(name);
            kept_strings.push(0);
            kept_symbols.extend_from_slice(&symbol);
        }
        Ok(count)
    };
    let defined = keep(u32_at(dysymtab + 16)?, u32_at(dysymtab + 20)?)?;
    let undefined = keep(u32_at(dysymtab + 24)?, u32_at(dysymtab + 28)?)?;
    kept_strings.resize(kept_strings.len().next_multiple_of(8), 0);

    let mut out = image[..symbols_at].to_vec();
    out.extend_from_slice(&kept_symbols);
    let new_strings_at = out.len();
    out.extend_from_slice(&kept_strings);
    let put = |out: &mut Vec<u8>, at: usize, value: u32| out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    put(&mut out, symtab + 12, defined + undefined);
    put(&mut out, symtab + 16, new_strings_at as u32);
    put(&mut out, symtab + 20, kept_strings.len() as u32);
    for (field, value) in [(8, 0), (12, 0), (16, 0), (20, defined), (24, defined), (28, undefined)] {
        put(&mut out, dysymtab + field, value);
    }
    let linkedit_size = (out.len() as u64)
        .checked_sub(u64_at(linkedit + 40)?)
        .ok_or("bad __LINKEDIT offset")?;
    out[linkedit + 48..linkedit + 56].copy_from_slice(&linkedit_size.to_le_bytes());
    out[linkedit + 32..linkedit + 40].copy_from_slice(&linkedit_size.next_multiple_of(0x4000).to_le_bytes());
    if let Some(command) = signature {
        // Removes the 16-byte command, as `codesign --remove-signature` does.
        out.copy_within(command + 16..commands_end, command);
        out[commands_end - 16..commands_end].fill(0);
        put(&mut out, 16, command_count as u32 - 1);
        put(&mut out, 20, (commands_end - 32 - 16) as u32);
    }
    Ok(out)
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

/// Signs `app` with the certificate and App Store profile for its bundle
/// identifier in the signing folder (`YCODE_SIGNING_DIR`, else Ycode's) and
/// writes `<out>/<name>.ipa`. Without them the app stays unsigned and the
/// output says how to set signing up.
fn sign(project: &Path, app: &Path, out: &Path) -> Result<(), String> {
    let info = plist::Value::from_file(app.join("Info.plist"))
        .ok()
        .and_then(plist::Value::into_dictionary)
        .unwrap_or_default();
    let bundle_id = info
        .get("CFBundleIdentifier")
        .and_then(plist::Value::as_string)
        .ok_or("The app has no CFBundleIdentifier.")?
        .to_owned();
    let dir = match std::env::var_os("YCODE_SIGNING_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => crate::ios_signing::signing_dir()?,
    };
    let (identity, profile) = match crate::ios_signing::find_signing(&dir, &bundle_id) {
        Ok(found) => found,
        Err(reason) if !dir.is_dir() || reason.starts_with("No App Store provisioning profile") => {
            eprintln!(
                "The app is not signed: {reason}\nTo sign it for the App Store, run `ycode ios signing-request` and follow its steps."
            );
            return Ok(());
        }
        Err(reason) => return Err(reason),
    };
    let entitlements = crate::ios_signing::entitlements(&profile, &bundle_id, project_entitlements(project))?;
    eprintln!(
        "Signing with {} and the profile {} ({})...",
        identity.certificate.subject_common_name().unwrap_or_default(),
        profile.name,
        profile.path.display()
    );
    crate::ios_signing::sign_app(app, &identity, &profile, &entitlements)?;
    let name = info
        .get("CFBundleName")
        .and_then(plist::Value::as_string)
        .filter(|name| !name.is_empty() && !name.contains(['/', '\\']))
        .unwrap_or("Runner");
    let ipa = out.join(format!("{name}.ipa"));
    crate::ios_signing::write_ipa(app, &ipa)?;
    eprintln!("Wrote {}, ready for App Store Connect.", ipa.display());
    Ok(())
}

/// The Runner target's entitlements file (`CODE_SIGN_ENTITLEMENTS`, else
/// `ios/Runner/Runner.entitlements`), if the project has one.
fn project_entitlements(project: &Path) -> Option<plist::Dictionary> {
    let ios = project.join("ios");
    let configured = fs::read_to_string(ios.join("Runner.xcodeproj/project.pbxproj"))
        .ok()
        .and_then(|text| {
            text.lines()
                .filter_map(|line| line.trim().strip_prefix("CODE_SIGN_ENTITLEMENTS = "))
                .map(|value| value.trim_end_matches(';').trim_matches('"').to_owned())
                .find(|value| !value.contains('$') && !value.contains("Debug"))
        });
    let path = ios.join(configured.unwrap_or_else(|| "Runner/Runner.entitlements".into()));
    plist::Value::from_file(path).ok().and_then(plist::Value::into_dictionary)
}

/// The app icon set's name: the Runner target's
/// `ASSETCATALOG_COMPILER_APPICON_NAME`, normally `AppIcon`.
fn app_icon_name(project: &Path) -> String {
    fs::read_to_string(project.join("ios/Runner.xcodeproj/project.pbxproj"))
        .ok()
        .and_then(|text| {
            text.lines()
                .filter_map(|line| line.trim().strip_prefix("ASSETCATALOG_COMPILER_APPICON_NAME = "))
                .map(|value| value.trim_end_matches(';').trim_matches('"').to_owned())
                .find(|value| !value.is_empty() && !value.contains('$'))
        })
        .unwrap_or_else(|| "AppIcon".into())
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
    let mut info = flutter_run::info_plist(project, &app.join("Info.plist"), "scene-release")?;
    let catalog = project.join("ios/Runner/Assets.xcassets");
    if catalog.is_dir() {
        let compiled = crate::assets_car::compile(&catalog, &app_icon_name(project), MINIMUM_OS_VERSION)?;
        fs::write(app.join("Assets.car"), &compiled.car).map_err(|error| error.to_string())?;
        for (name, png) in &compiled.loose_files {
            fs::write(app.join(name), png).map_err(|error| error.to_string())?;
        }
        info.extend(compiled.info_plist);
    }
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

    /// A Mach-O dylib with `gen_snapshot`'s layout: __LINKEDIT holding an
    /// export trie, two local and one external symbol, their strings, and a
    /// signature.
    fn snapshot_like_dylib() -> Vec<u8> {
        let words = |values: &[u32]| values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let commands_size = 72 + 16 + 24 + 80 + 16;
        let linkedit = 0x4000_u32;
        let (trie, symbols, strings) = (linkedit, linkedit + 8, linkedit + 8 + 48);
        let names = b" \0_local1\0_local2\0_kDartSnapshotText\0\0\0\0";
        let signature = strings + names.len() as u32;
        let mut image = words(&[0xfeed_facf, 0x0100_000c, 0, 6, 5, commands_size, 0, 0]);
        image.extend(words(&[LC_SEGMENT_64, 72]));
        image.extend(b"__LINKEDIT\0\0\0\0\0\0");
        image.extend(words(&[0, 0, 0x4000, 0, linkedit, 0, signature + 32 - linkedit, 0, 1, 1, 0, 0]));
        image.extend(words(&[0x8000_0033, 16, trie, 8]));
        image.extend(words(&[LC_SYMTAB, 24, symbols, 3, strings, names.len() as u32]));
        let mut dysymtab = [0_u32; 20];
        dysymtab[..8].copy_from_slice(&[LC_DYSYMTAB, 80, 0, 2, 2, 1, 3, 0]);
        image.extend(words(&dysymtab));
        image.extend(words(&[LC_CODE_SIGNATURE, 16, signature, 32]));
        image.resize(linkedit as usize, 0);
        image.extend([0xaa; 8]); // export trie
        for (name, kind, value) in [(2_u32, 0x0e_u8, 0x10_u64), (10, 0x0e, 0x20), (18, 0x0f, 0x4000)] {
            image.extend(name.to_le_bytes());
            image.extend([kind, 1, 0, 0]);
            image.extend(value.to_le_bytes());
        }
        image.extend(names);
        image.extend([0xcc; 32]); // signature
        image
    }

    #[test]
    fn strips_local_symbols_and_the_signature() {
        let image = snapshot_like_dylib();
        let out = strip_local_symbols(&image).unwrap();
        let word = |at: usize| u32::from_le_bytes(out[at..at + 4].try_into().unwrap());
        assert_eq!((word(16), word(20)), (4, 72 + 16 + 24 + 80));
        // LC_SYMTAB: one symbol, renamed into the new string table.
        let symtab = 32 + 72 + 16;
        assert_eq!(word(symtab + 12), 1);
        let (strings, size) = (word(symtab + 16) as usize, word(symtab + 20) as usize);
        assert_eq!(&out[strings..strings + size], b" \0_kDartSnapshotText\0\0\0\0");
        assert_eq!(word(0x4008), 2);
        assert_eq!(&out[0x4008 + 4..0x4008 + 16], &image[0x4008 + 32 + 4..0x4008 + 48]);
        // LC_DYSYMTAB: no locals, one defined external.
        let dysymtab = symtab + 24;
        assert_eq!(
            (word(dysymtab + 12), word(dysymtab + 16), word(dysymtab + 20), word(dysymtab + 24)),
            (0, 0, 1, 1)
        );
        // The export trie is kept; __LINKEDIT ends with the string table.
        assert_eq!(&out[0x4000..0x4008], &[0xaa; 8]);
        assert_eq!(out.len(), strings + size);
        let linkedit_size = u64::from_le_bytes(out[32 + 48..32 + 56].try_into().unwrap());
        assert_eq!(linkedit_size, (out.len() - 0x4000) as u64);
        assert!(out[32 + 72 + 16 + 24 + 80..32 + 208].iter().all(|&b| b == 0));

        let mut indirect = image.clone();
        indirect[dysymtab + 60] = 1;
        assert!(strip_local_symbols(&indirect).is_err());
        assert!(strip_local_symbols(b"not a mach-o file").is_err());
    }

    #[test]
    fn compiles_the_app_framework_as_the_flutter_tool_does() {
        let args = gen_snapshot_arguments();
        assert!(args.contains(&"--snapshot_kind=app-aot-macho-dylib".to_owned()));
        assert!(args.contains(&"--macho-install-name=@rpath/App.framework/App".to_owned()));
        assert_eq!(args.last().map(String::as_str), Some("app.dill"));
    }
}
