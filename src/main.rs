mod assets_car;
mod desktop;
mod devices;
mod flutter_build;
mod flutter_device;
mod flutter_install;
mod flutter_run;
mod flutter_warmup;
mod ios_signing;
mod mcp;
mod simulator;
mod simulator_accessibility;
mod simulator_arc;
mod simulator_arm64;
mod simulator_bezel;
mod simulator_bitmap;
mod simulator_canvas;
mod simulator_chained;
mod simulator_console;
mod simulator_container;
mod simulator_control;
mod simulator_crypto;
mod simulator_defaults;
mod simulator_device;
mod simulator_dispatch;
mod simulator_darwin;
mod simulator_exports;
mod simulator_file_attributes;
mod simulator_fixture;
mod simulator_fonts;
mod simulator_format;
mod simulator_http;
mod simulator_json;
mod simulator_keyboard;
mod simulator_keychain;
mod simulator_home;
mod simulator_imageio;
mod simulator_lifecycle;
mod simulator_location;
mod simulator_mach_host;
mod simulator_metal;
mod simulator_net;
mod simulator_neon;
mod simulator_nib;
mod simulator_pasteboard;
mod simulator_photos;
mod simulator_objc;
mod simulator_presentation;
mod simulator_privacy;
mod simulator_preview;
mod simulator_preview_home;
mod simulator_preview_keyboard;
mod simulator_preview_location;
mod simulator_preview_photos;
mod simulator_rebase;
mod simulator_record;
mod simulator_services;
mod simulator_system_libs;
mod simulator_settings;
mod simulator_soft_keyboard;
mod simulator_status_bar;
mod simulator_strings;
mod simulator_swift;
mod simulator_threads;
mod simulator_urls;
mod simulator_urlsession;
mod simulator_uuid;
mod simulator_views;
mod simulator_webview;
mod simulator_foundation_more;
mod webview_host;
mod zip_archive;

use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const USAGE: &str = "Usage: ycode [open <flutter-project>]\n    ycode flutter run [<project>] [--device <name>] [--device-profile <name>] [--screenshot <png-path>] [--record <mp4-path>]\n    ycode flutter build ipa [<project>]\n    ycode flutter install [--force]\n    ycode ios signing-request [<folder>]\n    ycode mcp  (Model Context Protocol server for AI agents)\n    ycode flutter setup-device [--remove]\n    ycode <doctor|build> <project-path>\n    ycode simulate <app-bundle | freestanding-mach-o | bundle-id> [--device <name>] [--screenshot <png-path>]\n        [--screenshot-with-frame <png-path>] [--record <mp4-or-gif-path>]\n        [--record-with-frame <mp4-or-gif-path>] [--launch-url <url>] [--open-url <url>]...\n        [--push <apns-json>]... [--tap-notification <identifier>]...\n        [--privacy <grant|revoke|reset services>]...\n        [--location <none|lat,lon[,alt[,accuracy]]|apple|city-run|city-bicycle-ride|freeway-drive|file.gpx[@m/s]>]\n        [--lifecycle <[seconds s:]home|open|lock|unlock|terminate;...>] [--home-screenshot <png-path>]\n    ycode preview [app-bundle | bundle-id] [--device <name>]\n    ycode device <create|list|profiles|rename|clone|erase|delete|set|install|uninstall|apps|container|launch|terminate|shutdown> ...\n        (named persistent devices; `ycode device` for details. YCODE_DEVICE=<name> also selects one)\n    ycode tool [--dir <folder>] <macos-arm64-tool> [arguments]...\n    ycode keyboard-layout [--device-profile <name>] [--landscape] [--keyboard-type <n>] [--return-key <n>] [--no-suggestions]\n    ycode --version\n\n    Flutter: pass the directory containing pubspec.yaml.\n    Tauri 2: pass the project root containing src-tauri.\n\n\
    .NET MAUI: pass the app's .csproj to check support.\n\n    Set YCODE_XCROSS to the path of an xcross executable to override PATH.";

fn main() -> ExitCode {
    match run(env::args_os().skip(1)) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("ycode: {error}");
            ExitCode::FAILURE
        }
    }
}

/// `ycode tool`: runs a macOS arm64 command-line tool with `--dir` (default:
/// the current folder) as its home and working directory, `/home/ycode`.
fn run_tool(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    const TOOL_USAGE: &str = "Usage: ycode tool [--dir <folder>] <macos-arm64-tool> [arguments]...";
    let mut work_dir = None;
    let binary = loop {
        let arg = args.next().ok_or(TOOL_USAGE)?;
        if arg == "--dir" && work_dir.is_none() {
            work_dir = Some(PathBuf::from(args.next().ok_or(TOOL_USAGE)?));
        } else {
            break PathBuf::from(arg);
        }
    };
    let arguments = args
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| format!("Argument {} is not valid Unicode.", arg.to_string_lossy()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let work_dir = match work_dir {
        Some(dir) => dir,
        None => env::current_dir().map_err(|error| format!("No current folder: {error}"))?,
    };
    simulator::run_tool(&binary, arguments, &work_dir)
}

/// `ycode keyboard-layout`: prints the on-screen keyboard's frame and keys
/// for a device as JSON, in screen points, so scripts can tap keys.
fn keyboard_layout(args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    const LAYOUT_USAGE: &str = "Usage: ycode keyboard-layout [--device-profile <name>] [--landscape] \
[--keyboard-type <UIKeyboardType>] [--return-key <UIReturnKeyType>] [--no-suggestions]";
    let mut profile = simulator::DeviceProfile::from_env()?;
    let mut orientation = simulator::DeviceOrientation::Portrait;
    let mut traits = simulator_soft_keyboard::Traits::default();
    let mut args = args.map(|arg| arg.to_string_lossy().into_owned());
    let number = |value: Option<String>| value.and_then(|value| value.parse::<u64>().ok()).ok_or(LAYOUT_USAGE);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--device-profile" | "--device" => {
                let name = args.next().ok_or(LAYOUT_USAGE)?;
                profile = simulator::DeviceProfile::from_option(&name)
                    .ok_or_else(|| format!("Unknown device profile {name:?}."))?;
            }
            "--landscape" => orientation = simulator::DeviceOrientation::Landscape,
            "--keyboard-type" => traits.keyboard_type = number(args.next())?,
            "--return-key" => traits.return_key = number(args.next())?,
            "--no-suggestions" => traits.autocorrection = 1,
            _ => return Err(LAYOUT_USAGE.into()),
        }
    }
    let json = simulator_soft_keyboard::layout_json(profile, orientation, traits);
    println!("{}", serde_json::to_string_pretty(&json).map_err(|error| error.to_string())?);
    Ok(ExitCode::SUCCESS)
}

fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    let Some(action) = args.next() else {
        return desktop::launch(None);
    };
    if action == "--help" || action == "-h" {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    if action == "--version" || action == "-V" {
        println!("ycode {}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }
    if action == "keyboard-layout" {
        return keyboard_layout(args);
    }
    if action == "device" {
        return devices::run(args);
    }
    // Run on a named device (`--device <name>` or YCODE_DEVICE): its profile,
    // settings, and app containers.
    let mut args: Vec<OsString> = args.collect();
    let runs_apps = match action.to_str() {
        Some("simulate" | "preview") => true,
        Some("flutter") => args.first().is_some_and(|command| command == "run" || command == "device"),
        _ => false,
    };
    if runs_apps {
        match devices::take_device_option(&mut args)? {
            Some(device) => devices::activate(&device)?,
            None => devices::activate_from_env()?,
        }
    }
    let mut args = args.into_iter();
    if action == "preview" {
        let app_path = args.next().map(PathBuf::from);
        if args.next().is_some() {
            return Err(USAGE.into());
        }
        return match app_path {
            Some(path) => simulator_preview::launch_app(devices::resolve_app(path)?),
            None => simulator_preview::launch(),
        };
    }
    if action == "flutter" {
        return match args.next() {
            Some(command) if command == "run" => flutter_run::run(args),
            Some(command) if command == "build" => flutter_build::run(args),
            Some(command) if command == "install" => flutter_install::run(args),
            Some(command) if command == "device" => flutter_device::device(args),
            Some(command) if command == "setup-device" => flutter_device::setup_device(args),
            _ => Err(format!(
                "Usage: {}\n       {}\n       {}\n       {}",
                flutter_run::USAGE,
                flutter_build::USAGE,
                flutter_install::USAGE,
                flutter_device::USAGE
            )),
        };
    }
    if action == "tool" {
        return run_tool(args);
    }
    if action == "ios" {
        return ios_signing::run(args);
    }
    if action == "mcp" {
        return mcp::run(args);
    }
    let path = PathBuf::from(args.next().ok_or(USAGE)?);
    if action == "simulate" {
        let path = devices::resolve_app(path)?;
        let mut screenshot = None;
        let mut framed_screenshot = None;
        let mut record = None;
        let mut links = simulator::ScriptedLinks::default();
        while let Some(flag) = args.next() {
            let mut value = |message: &str| {
                args.next()
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| message.to_owned())
            };
            match flag.to_str() {
                Some("--screenshot") if screenshot.is_none() => {
                    screenshot = Some(PathBuf::from(value(
                        "--screenshot requires an output path.",
                    )?));
                }
                Some("--screenshot-with-frame") if framed_screenshot.is_none() => {
                    framed_screenshot = Some(PathBuf::from(value(
                        "--screenshot-with-frame requires an output path.",
                    )?));
                }
                Some(flag @ ("--record" | "--record-with-frame")) if record.is_none() => {
                    let path = PathBuf::from(value(&format!("{flag} requires an output path."))?);
                    record = Some((path, flag == "--record-with-frame"));
                }
                Some("--launch-url") if links.launch.is_none() => {
                    let url = value("--launch-url requires a URL.")?;
                    links.launch = Some(url.to_string_lossy().into_owned());
                }
                Some("--open-url") => {
                    let url = value("--open-url requires a URL.")?;
                    links.open.push_back(url.to_string_lossy().into_owned());
                }
                Some("--push") => {
                    links
                        .pushes
                        .push(PathBuf::from(value("--push requires an APNs payload file.")?));
                }
                Some("--tap-notification") => {
                    let id = value("--tap-notification requires a notification identifier.")?;
                    links
                        .tap_notifications
                        .push(id.to_string_lossy().into_owned());
                }
                Some("--location") if links.location.is_none() => {
                    let spec = value("--location requires none, a coordinate, a route, or a GPX file.")?;
                    links.location = Some(spec.to_string_lossy().into_owned());
                }
                Some("--lifecycle") if links.lifecycle.is_none() => {
                    let spec = value("--lifecycle requires events such as \"home;2s:open\".")?;
                    links.lifecycle = Some(spec.to_string_lossy().into_owned());
                }
                Some("--home-screenshot") if links.home_screenshot.is_none() => {
                    links.home_screenshot = Some(PathBuf::from(value(
                        "--home-screenshot requires an output path.",
                    )?));
                }
                Some("--privacy") => {
                    let actions = value("--privacy requires actions such as \"reset all\".")?;
                    links.privacy.push(actions.to_string_lossy().into_owned());
                }
                _ => return Err(USAGE.into()),
            }
        }
        if let Some((out, framed)) = record {
            let device = simulator::DeviceProfile::from_env()?;
            let options = simulator_record::RecordOptions::new(out, framed.then_some(device));
            let out = simulator_record::start(options, None)?;
            eprintln!("Recording the screen to {}.", out.display());
        }
        return simulator::run(
            &path,
            screenshot.as_deref(),
            framed_screenshot.as_deref(),
            links.with_env(),
        );
    }
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    if action == "open" {
        return desktop::launch(Some(path));
    }
    let flutter_action = match action.to_str() {
        Some("doctor") => FlutterAction::Check,
        Some("build") => FlutterAction::Build,
        _ => return Err(USAGE.into()),
    };
    let project = fs::canonicalize(&path)
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    if project.join("src-tauri/Cargo.toml").is_file()
        && project.join("src-tauri/tauri.conf.json").is_file()
    {
        if cfg!(windows) {
            return Err("Run Ycode and the Tauri toolchain inside WSL for local Tauri iOS builds on Windows.".into());
        }
        return run_backend(
            Command::new("bash")
                .args(["-c", include_str!("tauri-ios.sh"), "ycode-tauri"])
                .arg(action)
                .current_dir(project),
            "bash",
        );
    }
    let root = flutter_root(&project)?;
    run_backend(&mut flutter_command(root, flutter_action)?, "xcross")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlutterAction {
    Check,
    Build,
}

impl FlutterAction {
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Check => &["flutter", "doctor"],
            Self::Build => &["flutter", "build", "--release", "--ipa"],
        }
    }
}

fn flutter_command(root: &Path, action: FlutterAction) -> Result<Command, String> {
    let backend = env::var_os("YCODE_XCROSS").unwrap_or_else(|| "xcross".into());
    let executable = if Path::new(&backend).components().count() > 1 {
        fs::canonicalize(&backend)
            .map_err(|error| format!("Could not resolve YCODE_XCROSS: {error}"))?
            .into_os_string()
    } else {
        backend
    };

    let mut command = Command::new(executable);
    command.args(action.args()).current_dir(root);
    Ok(command)
}

fn run_backend(command: &mut Command, name: &str) -> Result<ExitCode, String> {
    let status = command
        .status()
        .map_err(|error| backend_error(name, error))?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
}

fn backend_error(name: &str, error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound if name == "xcross" => {
            "xcross was not found. Install it and add it to PATH, or set YCODE_XCROSS.".into()
        }
        _ => format!("Could not start {name}: {error}"),
    }
}

fn flutter_root(path: &Path) -> Result<&Path, String> {
    if path.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("csproj"))
    {
        return Err("Local .NET MAUI iOS builds are unsupported. Ycode has no local backend for Microsoft's iOS workload.".into());
    }
    if path.is_dir() && path.join("pubspec.yaml").is_file() {
        return Ok(path);
    }
    Err("Enter the Flutter project directory containing pubspec.yaml, a Tauri 2 root containing src-tauri, or a MAUI .csproj.".into())
}
