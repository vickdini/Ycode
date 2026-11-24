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
//! URLs in the app's own `CFBundleURLTypes` schemes open the app itself: Ycode
//! delivers them to the app delegate's `application:openURL:options:`. `https`
//! URLs on a domain the app claims with an `applinks:` associated domain in its
//! entitlements are universal links, which the delegate receives as an
//! `NSUserActivity` through `application:continueUserActivity:restorationHandler:`
//! when they come from outside the app. As on iOS, an app that opens its own
//! universal link gets Safari, and with `UIApplicationOpenURLOptionUniversalLinksOnly`
//! the open fails. The host delivers URLs at launch (`YCODE_LAUNCH_URL`) or while
//! the app runs (`YCODE_OPEN_URL`, or the preview's Open URL field).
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
    /// Domains the app claims for universal links (`applinks:` associated domains),
    /// lowercased, without a `?mode=` suffix. `*.example.com` claims subdomains.
    pub universal_link_domains: Vec<String>,
}

/// Where `openURL:` sends a URL that opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OpenedIn {
    /// A built-in app such as Safari or Phone.
    System,
    /// The app itself, through one of its own URL schemes.
    ThisApp,
}

/// A link Ycode delivers to the app delegate.
#[derive(Clone, Debug, PartialEq)]
pub enum AppLink {
    /// A URL in one of the app's schemes, for `application:openURL:options:`.
    /// `from_self` when the app opened it itself.
    Url { url: String, from_self: bool },
    /// A universal link, for `application:continueUserActivity:restorationHandler:`.
    UniversalLink(String),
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
            universal_link_domains: Vec::new(),
        }
    }

    /// Adds the universal link domains from the app's
    /// `com.apple.developer.associated-domains` entitlement.
    pub fn with_entitlements(mut self, entitlements: Option<&plist::Dictionary>) -> Self {
        self.universal_link_domains = entitlements
            .and_then(|entitlements| entitlements.get("com.apple.developer.associated-domains"))
            .and_then(plist::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(plist::Value::as_string)
            .filter_map(|entry| entry.strip_prefix("applinks:"))
            .map(|domain| {
                let domain = domain.split('?').next().unwrap_or(domain);
                domain.to_ascii_lowercase()
            })
            .collect();
        self
    }

    /// Whether `url` is a universal link the app claims.
    pub fn claims_universal_link(&self, url: &[u8]) -> bool {
        if url_scheme(url).as_deref() != Some("https") {
            return false;
        }
        let Some(host) = url_host(url) else {
            return false;
        };
        self.universal_link_domains.iter().any(|domain| {
            let domain = domain.split(':').next().unwrap_or(domain);
            match domain.strip_prefix("*.") {
                Some(parent) => host
                    .strip_suffix(parent)
                    .is_some_and(|sub| sub.len() > 1 && sub.ends_with('.')),
                None => host == domain,
            }
        })
    }

    /// What delivering `url` to the app from outside it does, such as tapping a
    /// link in another app: a universal link or a URL in one of the app's schemes.
    /// Anything else opens in a built-in app, which Ycode reports, and returns
    /// `None`.
    pub fn incoming(&self, url: &str) -> Option<AppLink> {
        if self.claims_universal_link(url.as_bytes()) {
            return Some(AppLink::UniversalLink(url.to_owned()));
        }
        if url_scheme(url.as_bytes()).is_some_and(|scheme| self.handled.contains(&scheme)) {
            return Some(AppLink::Url {
                url: url.to_owned(),
                from_self: false,
            });
        }
        eprintln!("The app doesn't claim URL {url}; it opens in another app.");
        self.open(url.as_bytes(), false);
        None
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
    /// URL and returns where it opened, or `None`. With `universal_links_only`, only
    /// another app that claims the URL as a universal link may open it, and Ycode
    /// has none. URLs in the app's own schemes open the app itself, which the
    /// caller then delivers to the app delegate.
    pub fn open(&self, url: &[u8], universal_links_only: bool) -> Option<OpenedIn> {
        let text = String::from_utf8_lossy(url).into_owned();
        let scheme = url_scheme(url).filter(|scheme| self.has_handler(scheme));
        let Some(scheme) = scheme.filter(|_| !universal_links_only) else {
            eprintln!("Guest could not open URL: {text}");
            return None;
        };
        eprintln!("Guest opened URL: {text}");
        let target = if self.handled.contains(&scheme) {
            OpenedIn::ThisApp
        } else {
            if std::env::var("YCODE_OPEN_URLS").is_ok_and(|value| value == "host") {
                open_on_host(&text);
            }
            OpenedIn::System
        };
        record(text);
        Some(target)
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

/// The lowercased host of an absolute URL with an authority, without user
/// information or port.
pub fn url_host(url: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(url).ok()?;
    let (_, rest) = text.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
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
        assert_eq!(
            schemes.open(b"mailto:someone@example.com", false),
            Some(OpenedIn::System)
        );
        assert_eq!(schemes.open(b"myapp://route", false), Some(OpenedIn::ThisApp));
        assert_eq!(schemes.open(b"ycode-unregistered://probe", false), None);
        assert_eq!(schemes.open(b"https://example.com", true), None);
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

    const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>com.apple.developer.associated-domains</key>
  <array>
    <string>applinks:Links.Example.com</string>
    <string>applinks:*.wild.example?mode=developer</string>
    <string>webcredentials:links.example.com</string>
  </array>
</dict></plist>"#;

    #[test]
    fn claims_universal_links_on_associated_domains() {
        let schemes = UrlSchemes::from_info_plist(Some(&info(PLIST)))
            .with_entitlements(Some(&info(ENTITLEMENTS)));
        assert_eq!(schemes.universal_link_domains, ["links.example.com", "*.wild.example"]);
        assert!(schemes.claims_universal_link(b"https://links.example.com/a?b#c"));
        assert!(schemes.claims_universal_link(b"https://user@LINKS.example.com:443"));
        assert!(schemes.claims_universal_link(b"https://a.b.wild.example/x"));
        assert!(!schemes.claims_universal_link(b"https://wild.example/x"));
        assert!(!schemes.claims_universal_link(b"http://links.example.com/a"));
        assert!(!schemes.claims_universal_link(b"https://other.example.com/a"));
        assert!(!schemes.claims_universal_link(b"https://evillinks.example.com/a"));
        assert_eq!(
            schemes.incoming("https://links.example.com/a"),
            Some(AppLink::UniversalLink("https://links.example.com/a".into()))
        );
        assert_eq!(
            schemes.incoming("MyApp://route"),
            Some(AppLink::Url {
                url: "MyApp://route".into(),
                from_self: false
            })
        );
        take_opened();
        assert_eq!(schemes.incoming("https://other.example.com/a"), None);
        assert_eq!(take_opened(), ["https://other.example.com/a"]);
        assert!(
            UrlSchemes::default()
                .with_entitlements(None)
                .universal_link_domains
                .is_empty()
        );
    }

    #[test]
    fn parses_url_hosts() {
        assert_eq!(url_host(b"https://u:p@Host.example:8443/p").as_deref(), Some("host.example"));
        assert_eq!(url_host(b"myapp://route/x").as_deref(), Some("route"));
        assert_eq!(url_host(b"https://h.example?q").as_deref(), Some("h.example"));
        assert_eq!(url_host(b"tel:+1555"), None);
        assert_eq!(url_host(b"file:///tmp"), None);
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
