//! URLs a guest app asks the system to open.
//!
//! Ycode has no browser or other apps. It models the reference simulator, which has
//! Safari, Mail, Messages, and Phone, so `http`, `https`, `mailto`, `tel`, and `sms`
//! URLs can be opened, along with schemes the app itself declares in
//! `CFBundleURLTypes`. As on iOS 9 and later, `canOpenURL:` also requires the scheme
//! to be listed in the app's `LSApplicationQueriesSchemes`.
//!
//! Opening a URL doesn't leave the app. Ycode prints `Guest opened URL: …` to stderr,
//! keeps the URL for the preview window, and reports success to the app. Set
//! `YCODE_OPEN_URLS=host` to also open `http` and `https` URLs in the host's browser.
//!
//! An in-app browser (`SFSafariViewController`) prints `Guest opened URL in app: …`
//! and reports a successful initial load to its delegate. It stays open until the
//! app dismisses it (`Guest closed in-app browser: …`). With
//! `YCODE_IN_APP_BROWSER=close`, the simulated user taps Done before the page
//! loads: the delegate hears `safariViewControllerDidFinish:` instead.

use std::sync::Mutex;

/// Schemes the reference simulator's built-in apps handle.
pub const SYSTEM_SCHEMES: [&str; 5] = ["http", "https", "mailto", "tel", "sms"];

/// URLs opened in this process, oldest first, until the preview takes them.
#[cfg(not(test))]
static OPENED: Mutex<Vec<String>> = Mutex::new(Vec::new());

// Tests run guests on their own threads; keep each test's URLs apart.
#[cfg(test)]
thread_local! {
    static OPENED: Mutex<Vec<String>> = const { Mutex::new(Vec::new()) };
}

fn record(url: String) {
    let push = |opened: &Mutex<Vec<String>>| {
        if let Ok(mut opened) = opened.lock() {
            opened.push(url);
        }
    };
    #[cfg(not(test))]
    push(&OPENED);
    #[cfg(test)]
    OPENED.with(push);
}

/// The URL schemes an app's Info.plist declares and may query.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UrlSchemes {
    /// Schemes the app handles itself (`CFBundleURLTypes` → `CFBundleURLSchemes`).
    pub handled: Vec<String>,
    /// Schemes the app may pass to `canOpenURL:` (`LSApplicationQueriesSchemes`).
    pub queried: Vec<String>,
}

impl UrlSchemes {
    pub fn from_info_plist(info: Option<&plist::Dictionary>) -> Self {
        let strings = |value: Option<&plist::Value>| -> Vec<String> {
            value
                .and_then(plist::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(plist::Value::as_string)
                .map(str::to_ascii_lowercase)
                .collect()
        };
        let Some(info) = info else {
            return Self::default();
        };
        let handled = info
            .get("CFBundleURLTypes")
            .and_then(plist::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(plist::Value::as_dictionary)
            .flat_map(|kind| strings(kind.get("CFBundleURLSchemes")))
            .collect();
        Self {
            handled,
            queried: strings(info.get("LSApplicationQueriesSchemes")),
        }
    }

    /// Whether some app on the simulated device opens URLs with `scheme`.
    fn has_handler(&self, scheme: &str) -> bool {
        SYSTEM_SCHEMES.contains(&scheme) || self.handled.iter().any(|s| s == scheme)
    }

    /// `-[UIApplication canOpenURL:]`.
    pub fn can_open(&self, url: &[u8]) -> bool {
        let Some(scheme) = url_scheme(url) else {
            return false;
        };
        if !self.queried.contains(&scheme) {
            eprintln!(
                "Guest canOpenURL: failed for URL \"{}\": the app's LSApplicationQueriesSchemes doesn't list \"{scheme}\".",
                String::from_utf8_lossy(url)
            );
            return false;
        }
        self.has_handler(&scheme)
    }

    /// `-[UIApplication openURL:options:completionHandler:]`. Records and reports the
    /// URL and returns whether it opened. With `universal_links_only`, only an app
    /// that claims the URL as a universal link may open it, and Ycode has none.
    pub fn open(&self, url: &[u8], universal_links_only: bool) -> bool {
        let text = String::from_utf8_lossy(url).into_owned();
        let opens = !universal_links_only
            && url_scheme(url).is_some_and(|scheme| self.has_handler(&scheme));
        if !opens {
            eprintln!("Guest could not open URL: {text}");
            return false;
        }
        eprintln!("Guest opened URL: {text}");
        if std::env::var("YCODE_OPEN_URLS").is_ok_and(|value| value == "host") {
            open_on_host(&text);
        }
        record(text);
        true
    }
}

/// Records and reports a URL shown in an in-app browser (`SFSafariViewController`).
pub fn show_in_app(url: &[u8]) {
    let text = String::from_utf8_lossy(url).into_owned();
    eprintln!("Guest opened URL in app: {text}");
    record(text);
}

/// Whether the simulated user closes each in-app browser as soon as it appears,
/// before its page finishes loading (`YCODE_IN_APP_BROWSER=close`). By default the
/// page loads and the browser stays open until the app dismisses it.
pub fn user_closes_in_app_browser() -> bool {
    closes_in_app_browser(std::env::var("YCODE_IN_APP_BROWSER").ok().as_deref())
}

fn closes_in_app_browser(setting: Option<&str>) -> bool {
    match setting {
        None | Some("" | "load") => false,
        Some("close") => true,
        Some(other) => {
            eprintln!(
                "Ignoring YCODE_IN_APP_BROWSER={other}: use \"load\" (the default) or \"close\"."
            );
            false
        }
    }
}

/// Reports that the simulated user tapped Done in an in-app browser.
pub fn user_closed_in_app(url: &[u8]) {
    eprintln!("User closed in-app browser: {}", String::from_utf8_lossy(url));
}

/// Reports that the app dismissed an in-app browser.
pub fn close_in_app(url: &[u8]) {
    eprintln!("Guest closed in-app browser: {}", String::from_utf8_lossy(url));
}

/// URLs opened since the last call, oldest first.
pub fn take_opened() -> Vec<String> {
    let take = |opened: &Mutex<Vec<String>>| {
        opened
            .lock()
            .map(|mut opened| std::mem::take(&mut *opened))
            .unwrap_or_default()
    };
    #[cfg(not(test))]
    return take(&OPENED);
    #[cfg(test)]
    OPENED.with(take)
}

/// The lowercased scheme of an absolute URL (RFC 3986: a letter followed by letters,
/// digits, `+`, `-`, or `.`, then `:`).
pub fn url_scheme(url: &[u8]) -> Option<String> {
    let colon = url.iter().position(|&b| b == b':')?;
    let scheme = &url[..colon];
    let valid = scheme.first().is_some_and(u8::is_ascii_alphabetic)
        && scheme
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    valid.then(|| String::from_utf8_lossy(scheme).to_ascii_lowercase())
}

fn open_on_host(url: &str) {
    if !matches!(
        url_scheme(url.as_bytes()).as_deref(),
        Some("http" | "https")
    ) {
        return;
    }
    let mut command = if cfg!(target_os = "windows") {
        let mut command = std::process::Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    } else {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    if let Err(error) = command.spawn() {
        eprintln!("Could not open {url} on the host: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(xml: &str) -> plist::Dictionary {
        plist::from_bytes(xml.as_bytes()).unwrap()
    }

    const PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleURLTypes</key>
  <array><dict><key>CFBundleURLSchemes</key><array><string>MyApp</string></array></dict></array>
  <key>LSApplicationQueriesSchemes</key>
  <array><string>https</string><string>tel</string><string>myapp</string><string>other</string></array>
</dict></plist>"#;

    #[test]
    fn reads_url_schemes_from_info_plist() {
        let schemes = UrlSchemes::from_info_plist(Some(&info(PLIST)));
        assert_eq!(schemes.handled, ["myapp"]);
        assert_eq!(schemes.queried, ["https", "tel", "myapp", "other"]);
        assert_eq!(UrlSchemes::from_info_plist(None), UrlSchemes::default());
    }

    #[test]
    fn parses_url_schemes() {
        assert_eq!(url_scheme(b"HTTPS://example.com").as_deref(), Some("https"));
        assert_eq!(url_scheme(b"tel:+15555550123").as_deref(), Some("tel"));
        assert_eq!(url_scheme(b"a+b.c-d:x").as_deref(), Some("a+b.c-d"));
        assert_eq!(url_scheme(b"/home/ycode/Documents"), None);
        assert_eq!(url_scheme(b"1abc:x"), None);
        assert_eq!(url_scheme(b":x"), None);
        assert_eq!(url_scheme(b"no-colon"), None);
    }

    #[test]
    fn can_open_queried_schemes_with_a_handler() {
        let schemes = UrlSchemes::from_info_plist(Some(&info(PLIST)));
        assert!(schemes.can_open(b"https://example.com"));
        assert!(schemes.can_open(b"tel:+15555550123"));
        assert!(schemes.can_open(b"myapp://route"));
        // Queried but nothing handles it.
        assert!(!schemes.can_open(b"other://x"));
        // Handled by the system but not listed for querying.
        assert!(!schemes.can_open(b"mailto:someone@example.com"));
        assert!(!schemes.can_open(b"not a url"));
    }

    #[test]
    fn opens_urls_with_a_handler_and_records_them() {
        let schemes = UrlSchemes::from_info_plist(Some(&info(PLIST)));
        take_opened();
        assert!(schemes.open(b"mailto:someone@example.com", false));
        assert!(schemes.open(b"myapp://route", false));
        assert!(!schemes.open(b"ycode-unregistered://probe", false));
        assert!(!schemes.open(b"https://example.com", true));
        show_in_app(b"https://example.com/in-app");
        assert_eq!(
            take_opened(),
            [
                "mailto:someone@example.com",
                "myapp://route",
                "https://example.com/in-app"
            ]
        );
        assert!(take_opened().is_empty());
    }

    #[test]
    fn the_simulated_user_closes_in_app_browsers_only_when_asked() {
        assert!(!closes_in_app_browser(None));
        assert!(!closes_in_app_browser(Some("load")));
        assert!(!closes_in_app_browser(Some("")));
        assert!(closes_in_app_browser(Some("close")));
        assert!(!closes_in_app_browser(Some("Close")));
    }
}
