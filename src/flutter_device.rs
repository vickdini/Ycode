//! Ycode as a Flutter custom device, so `flutter run -d ycode`, and the
//! Flutter extensions for VS Code and Android Studio, can run, hot reload, hot
//! restart, and debug an app in Ycode.
//!
//! Flutter's custom devices (`flutter config --enable-custom-devices`) are
//! commands in Flutter's `custom_devices.json`. For each run the Flutter tool
//! builds the debug Flutter bundle (`build/flutter_assets`, the same as
//! `flutter build bundle --debug`) and then runs:
//!
//! - `ycode flutter device uninstall <app>` and `ycode flutter device install
//!   <flutter_assets> <app>`, which assembles `build/ycode/Runner.app` as
//!   `ycode flutter run` does;
//! - `ycode flutter device run <app> <engine switches>`, which opens the app in
//!   the simulator window and prints the app's log, including the Dart VM
//!   service's address. The Flutter tool connects to it for hot reload, hot
//!   restart, the debugger, and DevTools. A guest socket that listens on
//!   127.0.0.1 listens on the same host port, so no port forwarding is needed.
//!
//! Custom devices only target `linux-arm64` and `linux-x64`. The debug kernel
//! does not depend on the target (only AOT compiles specialize for an OS), and
//! the app sees iOS at run time. One difference remains: the Dart plugin
//! registrant registers plugins' Linux Dart implementations, not their iOS ones.
//!
//! `ycode flutter setup-device` turns on custom devices and writes the `ycode`
//! entry with the path of the running Ycode executable, plus one
//! `ycode-<name>` entry per named Ycode device (`ycode device create`), whose
//! commands pass `--device <uuid>` so the app runs with that device's profile,
//! settings, and data. Creating, renaming, or deleting a device updates those
//! entries when the `ycode` entry is there.

use std::{
    env,
    ffi::OsString,
    fs,
    io::BufRead,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use crate::{
    flutter_run::{self, FlutterSdk},
    flutter_warmup,
    simulator::{self, DeviceProfile, SimulatorCommand, TouchEvent},
    simulator_canvas::RenderedFrame,
    simulator_preview,
    simulator_settings::GuestSettings,
};

pub const USAGE: &str = "ycode flutter device [--device <name>] <ping | install <flutter-assets-dir> <app-name> | uninstall <app-name> | run <app-name> [<engine-switches>] [--headless]>\n       ycode flutter setup-device [--remove]";

/// The custom device's id, as in `flutter run -d ycode`.
const DEVICE_ID: &str = "ycode";

/// `ycode flutter device …`, with the arguments after `device`.
pub fn device(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    let command = args.next();
    let rest: Vec<OsString> = args.collect();
    let text = |index: usize| rest.get(index).and_then(|arg| arg.to_str()).filter(|arg| !arg.is_empty());
    match command.as_ref().and_then(|command| command.to_str()) {
        // Flutter lists the device when this succeeds.
        Some("ping") => {
            println!("Ycode is ready.");
            Ok(ExitCode::SUCCESS)
        }
        Some("install") => {
            let assets = rest.first().ok_or_else(|| format!("Usage: {USAGE}"))?;
            let name = text(1).ok_or_else(|| format!("Usage: {USAGE}"))?;
            install(Path::new(assets), name)?;
            Ok(ExitCode::SUCCESS)
        }
        Some("uninstall") => {
            let name = text(0).ok_or_else(|| format!("Usage: {USAGE}"))?;
            let _ = fs::remove_file(record_path(name)?);
            Ok(ExitCode::SUCCESS)
        }
        Some("run") => {
            let name = text(0).ok_or_else(|| format!("Usage: {USAGE}"))?;
            let headless = rest.iter().any(|arg| arg == "--headless")
                || env::var_os("YCODE_HEADLESS_COMMANDS").is_some()
                || env::var_os("YCODE_HEADLESS").is_some_and(|value| value == "1");
            let switches: Vec<&str> = rest[1..]
                .iter()
                .filter_map(|arg| arg.to_str())
                .filter(|arg| *arg != "--headless")
                .collect();
            run(name, &switches.join(" "), headless)
        }
        _ => Err(format!("Usage: {USAGE}")),
    }
}

/// Where `install` records the app it assembled for `run`.
fn record_path(name: &str) -> Result<PathBuf, String> {
    let safe: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    Ok(flutter_run::cache_dir()?.join("flutter-device").join(format!("{safe}.txt")))
}

/// The project whose bundle is in `assets` (`<project>/build/flutter_assets`),
/// else the current folder.
fn project_for(assets: &Path) -> Result<PathBuf, String> {
    let from_assets = assets.parent().and_then(Path::parent).map(Path::to_path_buf);
    from_assets
        .into_iter()
        .chain(env::current_dir().ok())
        .find(|dir| dir.join("pubspec.yaml").is_file())
        .ok_or_else(|| format!("Could not find the Flutter project of {}.", assets.display()))
}

fn install(assets: &Path, name: &str) -> Result<(), String> {
    let assets = crate::flutter_run::canonical(assets)
        .map_err(|error| format!("Could not open {}: {error}", assets.display()))?;
    let project = project_for(&assets)?;
    let sdk = FlutterSdk::find()?;
    let app = project.join("build").join("ycode").join("Runner.app");
    flutter_run::assemble_app(&project, &assets, &app, &sdk)?;
    let record = record_path(name)?;
    if let Some(dir) = record.parent() {
        fs::create_dir_all(dir).map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
    }
    fs::write(&record, app.to_string_lossy().as_bytes())
        .map_err(|error| format!("Could not write {}: {error}", record.display()))
}

fn run(name: &str, switches: &str, headless: bool) -> Result<ExitCode, String> {
    let recorded = fs::read_to_string(record_path(name)?).ok().map(PathBuf::from);
    let app = recorded
        .into_iter()
        .chain(env::current_dir().ok().map(|dir| dir.join("build/ycode/Runner.app")))
        .find(|app| app.join("Info.plist").is_file())
        .ok_or_else(|| format!("{name} is not installed; run `flutter run -d {DEVICE_ID}`."))?;
    // SAFETY: Ycode is single-threaded until the simulator starts.
    unsafe {
        env::set_var("YCODE_APP_LOG", "1");
        env::set_var("YCODE_APP_ARGUMENTS", switches);
    }
    flutter_warmup::enable();
    if headless {
        run_headless(app)
    } else {
        simulator_preview::launch_app(app)
    }
}

/// Runs the app without a window until it stops, taking commands one per
/// line from the file (such as a named pipe) in `YCODE_HEADLESS_COMMANDS`,
/// reopened each time it ends, else from standard input until it closes:
///
/// - `tap <x> <y>`: a tap at that point, in points;
/// - `screenshot <png-path>`: saves the last frame, then prints `saved <png-path>`;
/// - `quit`.
fn run_headless(app: PathBuf) -> Result<ExitCode, String> {
    let device_profile = DeviceProfile::from_env()?;
    let settings = GuestSettings::from_env()?;
    let (commands, command_rx) = mpsc::channel();
    let (frame_tx, frames) = mpsc::channel::<RenderedFrame>();
    let cancelled = Arc::new(AtomicBool::new(false));
    let latest = Arc::new(Mutex::new(None::<RenderedFrame>));
    let frame_store = Arc::clone(&latest);
    thread::spawn(move || {
        for frame in frames {
            crate::simulator_record::offer(&frame);
            *frame_store.lock().unwrap() = Some(frame);
        }
    });
    let control_frames = Arc::clone(&latest);
    crate::simulator_control::serve_from_env(
        commands.clone(),
        device_profile,
        Box::new(move || control_frames.lock().unwrap().clone()),
    );
    let input_cancelled = Arc::clone(&cancelled);
    thread::spawn(move || {
        match env::var_os("YCODE_HEADLESS_COMMANDS") {
            Some(path) => loop {
                let Ok(file) = fs::File::open(&path) else { break };
                if !run_commands(std::io::BufReader::new(file).lines(), &commands, &latest) {
                    break;
                }
                // A named pipe blocks until a writer opens it; a regular file
                // (Windows has no named pipes in the file system) is read
                // again after a pause rather than in a busy loop.
                thread::sleep(std::time::Duration::from_millis(250));
            },
            None => {
                run_commands(std::io::stdin().lock().lines(), &commands, &latest);
            }
        }
        input_cancelled.store(true, Ordering::Relaxed);
    });
    crate::simulator_record::start_from_env(device_profile)?;
    let result = simulator::run_app_with_channels(&app, command_rx, frame_tx, &cancelled, device_profile, settings);
    crate::simulator_record::finish_and_report();
    result.map(|()| ExitCode::SUCCESS)
}

/// Runs headless commands until the input ends (true) or says `quit` (false).
fn run_commands(
    lines: impl Iterator<Item = std::io::Result<String>>,
    commands: &mpsc::Sender<SimulatorCommand>,
    latest: &Mutex<Option<RenderedFrame>>,
) -> bool {
    for line in lines {
        let Ok(line) = line else { break };
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["tap", x, y] => {
                if let (Ok(x), Ok(y)) = (x.parse(), y.parse()) {
                    let _ = commands.send(SimulatorCommand::Touch(TouchEvent::Began { x, y }));
                    let _ = commands.send(SimulatorCommand::Touch(TouchEvent::Ended { x, y }));
                }
            }
            ["screenshot", path] => {
                let saved = latest.lock().unwrap().as_ref().map(|frame| frame.save_png(Path::new(path)));
                match saved {
                    Some(Ok(())) => println!("saved {path}"),
                    Some(Err(error)) => eprintln!("Could not save {path}: {error}"),
                    None => eprintln!("No frame yet."),
                }
            }
            ["quit"] => return false,
            [] => {}
            _ => eprintln!("Unknown command {line:?}; use tap <x> <y>, screenshot <png-path>, or quit."),
        }
    }
    true
}

/// `ycode flutter setup-device [--remove]`.
pub fn setup_device(args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    let mut remove = false;
    for arg in args {
        match arg.to_str() {
            Some("--remove") => remove = true,
            _ => return Err(format!("Usage: {USAGE}")),
        }
    }
    let devices = config_file("custom_devices.json")?;
    if remove {
        write_devices(&devices, Vec::new())?;
        println!("Removed the {DEVICE_ID} devices from {}.", devices.display());
        return Ok(ExitCode::SUCCESS);
    }
    let exe = env::current_exe().map_err(|error| format!("Could not find the Ycode executable: {error}"))?;
    let exe = crate::flutter_run::canonical(&exe).unwrap_or(exe);
    let settings = config_file("settings")?;
    enable_custom_devices(&settings)?;
    // Named devices are optional: without a data folder there are none.
    let named = crate::devices::Store::open().and_then(|store| store.list()).unwrap_or_default();
    write_devices(&devices, entries(&exe.to_string_lossy(), &named))?;
    println!(
        "Flutter can now run apps in Ycode: `flutter run -d {DEVICE_ID}`, or pick Ycode in your editor's device list. ({} and {})",
        settings.display(),
        devices.display()
    );
    for device in &named {
        println!("  {}: flutter run -d {}", device.name, named_device_id(device, &named));
    }
    Ok(ExitCode::SUCCESS)
}

/// `ycode flutter setup-device`, as `ycode flutter install` runs it: a
/// failure is a warning, since Flutter itself is installed.
pub fn register_after_install() {
    if let Err(error) = setup_device(std::iter::empty()) {
        eprintln!("Could not add Ycode to Flutter's devices ({error}); run `ycode flutter setup-device` to retry.");
    }
}

/// One of the Flutter tool's configuration files, as its `Config` class
/// finds them: `%APPDATA%\.flutter_<name>` on Windows; elsewhere
/// `~/.flutter_<name>` if it exists, else `$XDG_CONFIG_HOME/<name>` or
/// `~/.config/flutter/<name>`.
fn config_file(name: &str) -> Result<PathBuf, String> {
    config_file_in(
        name,
        cfg!(windows),
        env::var_os(if cfg!(windows) { "APPDATA" } else { "HOME" }).map(PathBuf::from),
        env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
    )
}

fn config_file_in(
    name: &str,
    windows: bool,
    home: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let home = home.ok_or("Could not find the home folder for Flutter's settings.")?;
    let home_file = home.join(format!(".flutter_{name}"));
    if windows || home_file.is_file() {
        return Ok(home_file);
    }
    Ok(xdg_config_home.unwrap_or_else(|| home.join(".config").join("flutter")).join(name))
}

fn read_json(path: &Path) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(serde_json::Map::new()),
        Ok(text) => match serde_json::from_str(&text) {
            Ok(serde_json::Value::Object(map)) => Ok(map),
            _ => Err(format!("{} is not a JSON object; fix or delete it and try again.", path.display())),
        },
        Err(_) => Ok(serde_json::Map::new()),
    }
}

fn write_json(path: &Path, map: serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
    }
    let mut text = serde_json::to_string_pretty(&serde_json::Value::Object(map)).map_err(|error| error.to_string())?;
    text.push('\n');
    fs::write(path, text).map_err(|error| format!("Could not write {}: {error}", path.display()))
}

/// Sets `enable-custom-devices`, as `flutter config --enable-custom-devices` does.
fn enable_custom_devices(settings: &Path) -> Result<(), String> {
    let mut map = read_json(settings)?;
    if map.get("enable-custom-devices") == Some(&serde_json::Value::Bool(true)) {
        return Ok(());
    }
    map.insert("enable-custom-devices".into(), serde_json::Value::Bool(true));
    write_json(settings, map)
}

/// Whether a custom device entry is one of Ycode's: `ycode` or `ycode-<name>`.
fn is_ycode_entry(device: &serde_json::Value) -> bool {
    device["id"]
        .as_str()
        .is_some_and(|id| id == DEVICE_ID || id.starts_with(&format!("{DEVICE_ID}-")))
}

/// Replaces Ycode's entries in the custom devices file with `entries`, keeping
/// the other devices. No entries removes them.
fn write_devices(path: &Path, entries: Vec<serde_json::Value>) -> Result<(), String> {
    let mut map = read_json(path)?;
    let mut devices = match map.remove("custom-devices") {
        Some(serde_json::Value::Array(devices)) => devices,
        _ => Vec::new(),
    };
    devices.retain(|device| !is_ycode_entry(device));
    if entries.is_empty() && !path.exists() {
        return Ok(());
    }
    devices.extend(entries);
    map.insert("custom-devices".into(), serde_json::Value::Array(devices));
    write_json(path, map)
}

/// The `ycode` entry and one per named device, running the Ycode executable at `exe`.
fn entries(exe: &str, named: &[crate::devices::Device]) -> Vec<serde_json::Value> {
    std::iter::once(device_entry(exe, None, named))
        .chain(named.iter().map(|device| device_entry(exe, Some(device), named)))
        .collect()
}

/// The Flutter device id of a named device: `ycode-` and its name in lower
/// case letters, digits, and dashes, with the start of its UUID if another
/// device's name gives the same id.
fn named_device_id(device: &crate::devices::Device, all: &[crate::devices::Device]) -> String {
    let slug = |device: &crate::devices::Device| {
        let mut slug = String::new();
        for c in device.name.to_lowercase().chars() {
            if c.is_ascii_alphanumeric() {
                slug.push(c);
            } else if !slug.ends_with('-') {
                slug.push('-');
            }
        }
        slug.trim_matches('-').to_owned()
    };
    let own = slug(device);
    let shared = own.is_empty() || all.iter().any(|other| other.uuid != device.uuid && slug(other) == own);
    match (own.is_empty(), shared) {
        (true, _) => format!("{DEVICE_ID}-{}", device.uuid[..8].to_lowercase()),
        (false, true) => format!("{DEVICE_ID}-{own}-{}", device.uuid[..8].to_lowercase()),
        (false, false) => format!("{DEVICE_ID}-{own}"),
    }
}

/// Rewrites the named devices' entries after devices change, if `ycode
/// flutter setup-device` added Ycode to Flutter's devices.
pub fn refresh_named_devices(named: &[crate::devices::Device]) -> Result<(), String> {
    let path = config_file("custom_devices.json")?;
    let map = read_json(&path)?;
    let exe = map
        .get("custom-devices")
        .and_then(serde_json::Value::as_array)
        .and_then(|devices| devices.iter().find(|device| device["id"] == DEVICE_ID))
        .and_then(|device| device["ping"][0].as_str())
        .map(str::to_owned);
    match exe {
        Some(exe) => write_devices(&path, entries(&exe, named)),
        None => Ok(()),
    }
}

/// A Ycode custom device, running the Ycode executable at `exe` on the named
/// `device`, or without one.
fn device_entry(exe: &str, device: Option<&crate::devices::Device>, all: &[crate::devices::Device]) -> serde_json::Value {
    // The debug kernel is the same for both; match the host's architecture.
    let platform = if cfg!(target_arch = "aarch64") { "linux-arm64" } else { "linux-x64" };
    let command = |args: &[&str]| {
        let mut list = vec![exe.to_owned(), "flutter".into(), "device".into()];
        if let Some(device) = device {
            list.extend(["--device".to_owned(), device.uuid.clone()]);
        }
        list.extend(args.iter().map(|arg| (*arg).to_owned()));
        serde_json::Value::from(list)
    };
    let (id, label) = match device {
        Some(device) => (named_device_id(device, all), format!("Ycode {} ({})", device.name, device.profile.label())),
        None => (DEVICE_ID.to_owned(), "Ycode".to_owned()),
    };
    serde_json::json!({
        "id": id,
        "label": label,
        "sdkNameAndVersion": format!("iOS simulator (Ycode {})", env!("CARGO_PKG_VERSION")),
        "platform": platform,
        "enabled": true,
        "ping": command(&["ping"]),
        "pingSuccessRegex": null,
        "postBuild": null,
        "install": command(&["install", "${localPath}", "${appName}"]),
        "uninstall": command(&["uninstall", "${appName}"]),
        "runDebug": command(&["run", "${appName}", "${engineOptions}"]),
        "forwardPort": null,
        "forwardPortSuccessRegex": null,
        "screenshot": null,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_flutter_config_files_like_the_flutter_tool() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        assert_eq!(
            config_file_in("settings", true, Some(home.clone()), None).unwrap(),
            home.join(".flutter_settings")
        );
        assert_eq!(
            config_file_in("custom_devices.json", false, Some(home.clone()), None).unwrap(),
            home.join(".config/flutter/custom_devices.json")
        );
        assert_eq!(
            config_file_in("settings", false, Some(home.clone()), Some(home.join("xdg"))).unwrap(),
            home.join("xdg/settings")
        );
        fs::write(home.join(".flutter_settings"), "{}").unwrap();
        assert_eq!(
            config_file_in("settings", false, Some(home.clone()), None).unwrap(),
            home.join(".flutter_settings")
        );
    }

    #[test]
    fn setup_replaces_only_the_ycode_device_and_can_rerun() {
        let dir = tempfile::tempdir().unwrap();
        let devices = dir.path().join("flutter/custom_devices.json");
        fs::create_dir_all(devices.parent().unwrap()).unwrap();
        fs::write(&devices, r#"{"$schema":"x","custom-devices":[{"id":"pi"},{"id":"ycode","label":"old"}]}"#).unwrap();
        write_devices(&devices, entries("/opt/ycode", &[])).unwrap();
        write_devices(&devices, entries("/opt/ycode", &[])).unwrap();
        let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&devices).unwrap()).unwrap();
        let list = json["custom-devices"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(json["$schema"], "x");
        assert_eq!(list[0]["id"], "pi");
        assert_eq!(list[1]["runDebug"][0], "/opt/ycode");
        assert_eq!(list[1]["install"][4], "${localPath}");
        write_devices(&devices, Vec::new()).unwrap();
        let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&devices).unwrap()).unwrap();
        assert_eq!(json["custom-devices"].as_array().unwrap().len(), 1);

        let settings = dir.path().join("flutter/settings");
        fs::write(&settings, r#"{"enable-web":true}"#).unwrap();
        enable_custom_devices(&settings).unwrap();
        let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(json["enable-custom-devices"], true);
        assert_eq!(json["enable-web"], true);
    }

    #[test]
    fn registers_one_entry_per_named_device() {
        let device = |uuid: &str, name: &str| crate::devices::Device {
            uuid: uuid.into(),
            name: name.into(),
            profile: crate::simulator_device::DeviceProfile::default(),
            created: 0,
            settings: Default::default(),
            apps: Vec::new(),
        };
        let named = [
            device("AAAAAAAA-0000-4000-8000-000000000000", "My Phone"),
            device("BBBBBBBB-0000-4000-8000-000000000000", "my phone!"),
            device("CCCCCCCC-0000-4000-8000-000000000000", "Pad (dark)"),
        ];
        let list = entries("/opt/ycode", &named);
        let ids: Vec<_> = list.iter().map(|entry| entry["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["ycode", "ycode-my-phone-aaaaaaaa", "ycode-my-phone-bbbbbbbb", "ycode-pad-dark"]);
        assert_eq!(list[3]["runDebug"][3], "--device");
        assert_eq!(list[3]["runDebug"][4], named[2].uuid);
        assert_eq!(list[3]["runDebug"][5], "run");
        assert_eq!(list[0]["runDebug"][3], "run");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("custom_devices.json");
        fs::write(&path, r#"{"custom-devices":[{"id":"pi"},{"id":"ycode-old"}]}"#).unwrap();
        write_devices(&path, list).unwrap();
        write_devices(&path, entries("/opt/ycode", &named[2..])).unwrap();
        let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let ids: Vec<_> = json["custom-devices"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["pi", "ycode", "ycode-pad-dark"]);
    }
}
