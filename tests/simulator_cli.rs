#[path = "../src/simulator_fixture.rs"]
mod support;

use std::{fs, process::Command};

#[test]
fn runs_arm64_guest_with_an_import_without_apple_tools() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("ARM64 Simulator.app-bin");
    fs::write(&binary, support::import_fixture("_abs")).unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_ycode"))
        .arg("simulate")
        .arg(&binary)
        .output()
        .unwrap();

    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout).trim(),
        "Simulator entry point returned 42"
    );
}

#[test]
fn screenshot_requires_an_output_path_and_a_rendered_frame() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("guest");
    let png = dir.path().join("screenshot.png");
    fs::write(&binary, support::import_fixture("_abs")).unwrap();

    for (output_path, message) in [
        (None, "--screenshot requires an output path"),
        (Some(&png), "did not render a frame to capture"),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_ycode"))
            .arg("simulate")
            .arg(&binary)
            .arg("--screenshot")
            .args(output_path)
            .output()
            .unwrap();

        assert!(!result.status.success());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(message), "{stderr}");
        assert!(!png.exists());
    }
}

#[test]
fn reports_unsupported_imports_and_truncated_binaries() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("unsupported");
    let fixture = support::import_fixture("_ycode_test_missing_import");

    for (input, error) in [
        (
            fixture.as_slice(),
            "Unsupported iOS import _ycode_test_missing_import.",
        ),
        (&fixture[..fixture.len() - 1], "out of bounds"),
    ] {
        fs::write(&binary, input).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_ycode"))
            .arg("simulate")
            .arg(&binary)
            .output()
            .unwrap();

        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(error),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn opens_an_app_bundle_and_rejects_an_executable_outside_it() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Demo.app");
    fs::create_dir(&bundle).unwrap();
    fs::write(bundle.join("Runner"), support::import_fixture("_abs")).unwrap();
    let mut values = plist::Dictionary::new();
    values.insert(
        "CFBundleExecutable".into(),
        plist::Value::String("Runner".into()),
    );
    plist::Value::Dictionary(values.clone())
        .to_file_xml(bundle.join("Info.plist"))
        .unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_ycode"))
            .arg("simulate")
            .arg(&bundle)
            .output()
            .unwrap()
    };
    let result = run();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout).trim(),
        "Simulator entry point returned 42"
    );

    values.insert(
        "CFBundleExecutable".into(),
        plist::Value::String("../test".into()),
    );
    plist::Value::Dictionary(values)
        .to_file_xml(bundle.join("Info.plist"))
        .unwrap();
    let result = run();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("must be a filename"));
}

#[test]
fn runs_macos_tools_only_with_the_tool_command() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("tool");
    let mut fixture = support::import_fixture("_abs");
    // LC_BUILD_VERSION follows the header and the __TEXT segment command.
    assert_eq!(fixture[184..188], 0x32_u32.to_le_bytes());
    fixture[192..196].copy_from_slice(&1_u32.to_le_bytes()); // PLATFORM_MACOS
    fs::write(&binary, fixture).unwrap();

    let simulated = Command::new(env!("CARGO_BIN_EXE_ycode"))
        .arg("simulate")
        .arg(&binary)
        .output()
        .unwrap();
    assert!(!simulated.status.success());

    // main's result, abs(-42), is the exit code.
    let tool = Command::new(env!("CARGO_BIN_EXE_ycode"))
        .args(["tool", "--dir"])
        .arg(dir.path())
        .arg(&binary)
        .arg("ignored argument")
        .output()
        .unwrap();
    assert_eq!(
        tool.status.code(),
        Some(42),
        "{}",
        String::from_utf8_lossy(&tool.stderr)
    );
    assert!(tool.stdout.is_empty());
}

#[test]
fn prints_its_version() {
    let result = Command::new(env!("CARGO_BIN_EXE_ycode")).arg("--version").output().unwrap();
    assert!(result.status.success());
    assert_eq!(
        String::from_utf8(result.stdout).unwrap().trim(),
        format!("ycode {}", env!("CARGO_PKG_VERSION"))
    );
}
