mod simulator;

use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const USAGE: &str = "Usage: ycode <doctor|build> <project-path>\n    ycode simulate <freestanding-mach-o>\n\n    Flutter: pass the directory containing pubspec.yaml.\n    Tauri 2: pass the project root containing src-tauri.\n\n\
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

fn run(mut args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    let action = args.next().ok_or(USAGE)?;
    if action == "--help" || action == "-h" {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    let path = PathBuf::from(args.next().ok_or(USAGE)?);
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    if action == "simulate" {
        return simulator::run(&path);
    }
    let command: &[&str] = match action.to_str() {
        Some("doctor") => &["flutter", "doctor"],
        Some("build") => &["flutter", "build", "--release", "--ipa"],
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
    let backend = env::var_os("YCODE_XCROSS").unwrap_or_else(|| "xcross".into());
    let executable = if Path::new(&backend).components().count() > 1 {
        fs::canonicalize(&backend)
            .map_err(|error| format!("Could not resolve YCODE_XCROSS: {error}"))?
            .into_os_string()
    } else {
        backend
    };

    run_backend(
        Command::new(executable).args(command).current_dir(root),
        "xcross",
    )
}

fn run_backend(command: &mut Command, name: &str) -> Result<ExitCode, String> {
    let status = command.status().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound if name == "xcross" => {
            "xcross was not found. Install it and add it to PATH, or set YCODE_XCROSS.".into()
        }
        _ => format!("Could not start {name}: {error}"),
    })?;
    Ok(status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from))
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
