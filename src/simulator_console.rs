//! The app's console, as Xcode's debug console shows it: what the guest logs
//! with `syslog` and `NSLog`, printed on Ycode's standard output, and the
//! launch arguments `NSProcessInfo.arguments` reports after the executable.
//!
//! The Flutter engine logs with `syslog`, including Dart `print` output
//! (`flutter: …`) and the line that gives the Dart VM service's address, which
//! `flutter run` reads to attach its debugger and hot reload.
//!
//! - `YCODE_APP_LOG` (any value) turns the console on.
//! - `YCODE_APP_ARGUMENTS` holds whitespace-separated launch arguments, such as
//!   the Flutter engine switches (`--enable-checked-mode=true --start-paused=true`).

use std::io::Write;

/// Whether the guest's log lines go to standard output.
pub fn enabled() -> bool {
    std::env::var_os("YCODE_APP_LOG").is_some()
}

/// Prints one log message, without trailing newlines, on standard output.
pub fn line(message: &str) {
    let message = message.trim_end_matches(['\n', '\r']);
    if is_noise(message) {
        return;
    }
    crate::flutter_warmup::observe_log(message);
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

/// The Flutter engine's complaint that it couldn't advertise the VM service
/// with Bonjour, which Ycode doesn't offer: tools connect to the address in
/// the `The Dart VM service is listening on …` line instead.
fn is_noise(message: &str) -> bool {
    message.contains("Failed to register Dart VM Service port with mDNS")
        || message.contains("On iOS 14+, local network broadcast in apps need to be declared")
}

/// The launch arguments after the executable's name.
pub fn launch_arguments() -> Vec<String> {
    parse_arguments(&std::env::var("YCODE_APP_ARGUMENTS").unwrap_or_default())
}

fn parse_arguments(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_launch_arguments_on_whitespace() {
        assert_eq!(
            parse_arguments(" --enable-checked-mode=true\t--start-paused=true \n"),
            ["--enable-checked-mode=true", "--start-paused=true"]
        );
        assert!(parse_arguments("").is_empty());
    }

    #[test]
    fn hides_the_bonjour_failure_but_not_the_vm_service_address() {
        assert!(is_noise("[ERROR:flutter/shell/platform/darwin/ios/framework/Source/FlutterDartVMServicePublisher.mm(105)] Failed to register Dart VM Service port with mDNS with error -65537."));
        assert!(!is_noise("flutter: The Dart VM service is listening on http://127.0.0.1:53243/A4KthK8uWaA=/"));
    }
}
