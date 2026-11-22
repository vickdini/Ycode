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
fn reports_unsupported_imports_and_truncated_binaries() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("unsupported");
    let fixture = support::import_fixture("_getpid");

    for (input, error) in [
        (fixture.as_slice(), "Unsupported iOS import _getpid."),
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
