//! The host's own web engine behind the app's `WKWebView`s.
//!
//! Ycode doesn't implement a browser: each web view the app makes is backed
//! by a web view of the host's engine, which loads and runs the page —
//! WebKit's `WKWebView` on macOS, Microsoft Edge WebView2 on Windows, and
//! WebKitGTK on Linux. The page is drawn offscreen and captured as pixels,
//! which Ycode composes into the app's frames where the platform view is
//! (simulator_views.rs), so it shows in the preview window, screenshots,
//! recordings, and headless runs alike. Touches and typing on the simulated
//! screen go back to the host view as clicks, scrolling, and text input.
//!
//! The engines need their UI thread: the guest side (simulator_webview.rs)
//! sends [`Command`]s and receives [`Event`]s, and never waits for the
//! engine. On macOS the commands run on the process's main thread; a
//! headless run, whose emulator owns the main thread, pumps the main run
//! loop through [`Engine::pump`] while it idles. Windows and Linux run the
//! engine on a thread of its own with its own message loop.
//!
//! The engine loads lazily, the first time an app makes a web view, so Ycode
//! starts on a host without one; an app on such a host gets the engine's
//! absence as a failed navigation instead.

use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

/// What the app asked a web view to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// A web view of `width` by `height` points, drawn at `scale` pixels per
    /// point, with the configuration's settings.
    Create {
        id: u64,
        width: f64,
        height: f64,
        scale: f64,
        settings: Settings,
    },
    Resize {
        id: u64,
        width: f64,
        height: f64,
        scale: f64,
    },
    LoadHtml {
        id: u64,
        html: String,
        base_url: Option<String>,
    },
    LoadRequest {
        id: u64,
        request: Request,
    },
    /// A file URL, with the folder the page may read.
    LoadFile {
        id: u64,
        url: String,
        read_access: String,
    },
    /// Runs JavaScript; the result comes back as [`Event::Evaluated`] with
    /// `token`.
    Evaluate {
        id: u64,
        script: String,
        token: u64,
    },
    GoBack {
        id: u64,
    },
    GoForward {
        id: u64,
    },
    Reload {
        id: u64,
    },
    Stop {
        id: u64,
    },
    /// The app's answer to an [`Event::Decide`].
    Decide {
        id: u64,
        token: u64,
        allow: bool,
    },
    /// The app's answer to an [`Event::Dialog`]: whether the user
    /// accepted it (OK rather than Cancel) and, for a prompt, the text.
    AnswerDialog {
        id: u64,
        token: u64,
        accept: bool,
        text: Option<String>,
    },
    /// User scripts and script message handlers changed.
    Scripts {
        id: u64,
        scripts: Vec<UserScript>,
        handlers: Vec<String>,
    },
    SetUserAgent {
        id: u64,
        user_agent: Option<String>,
    },
    /// A touch in the web view, in points from its top left.
    Touch {
        id: u64,
        phase: TouchPhase,
        x: f64,
        y: f64,
    },
    /// Text typed into the page's focused element.
    Type {
        id: u64,
        text: String,
    },
    /// A key typed into the page: `"Backspace"` or `"Enter"`.
    Key {
        id: u64,
        key: String,
    },
    /// Draw the page again into an [`Event::Snapshot`].
    Snapshot {
        id: u64,
    },
    /// Not sent yet: a host view lives as long as Ycode runs, even after the
    /// app releases its web view.
    #[allow(dead_code)]
    Destroy {
        id: u64,
    },
}

impl Command {
    pub fn id(&self) -> u64 {
        match self {
            Self::Create { id, .. }
            | Self::Resize { id, .. }
            | Self::LoadHtml { id, .. }
            | Self::LoadRequest { id, .. }
            | Self::LoadFile { id, .. }
            | Self::Evaluate { id, .. }
            | Self::GoBack { id }
            | Self::GoForward { id }
            | Self::Reload { id }
            | Self::Stop { id }
            | Self::Decide { id, .. }
            | Self::AnswerDialog { id, .. }
            | Self::Scripts { id, .. }
            | Self::SetUserAgent { id, .. }
            | Self::Touch { id, .. }
            | Self::Type { id, .. }
            | Self::Key { id, .. }
            | Self::Snapshot { id }
            | Self::Destroy { id } => *id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Began,
    Moved,
    Ended,
    Cancelled,
}

/// A web view configuration's settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub javascript: bool,
    pub user_agent: Option<String>,
    pub scripts: Vec<UserScript>,
    pub handlers: Vec<String>,
    /// Whether pages may reach the network: `YCODE_NETWORK=off` stops
    /// http(s) navigations and subresources.
    pub network: bool,
    /// Whether the page should show the web inspector (`isInspectable`).
    pub inspectable: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            javascript: true,
            user_agent: None,
            scripts: Vec::new(),
            handlers: Vec::new(),
            network: true,
            inspectable: false,
        }
    }
}

/// A `WKUserScript`.
#[derive(Clone, Debug, PartialEq)]
pub struct UserScript {
    pub source: String,
    /// Injected at document start rather than end.
    pub at_start: bool,
    pub main_frame_only: bool,
}

/// A `URLRequest`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

/// What a navigation is, as `WKNavigationType` says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationType {
    LinkActivated = 0,
    // WebView2 doesn't say when a navigation submits a form.
    #[cfg_attr(windows, allow(dead_code))]
    FormSubmitted = 1,
    BackForward = 2,
    Reload = 3,
    #[cfg_attr(windows, allow(dead_code))]
    FormResubmitted = 4,
    Other = -1,
}

/// A failed load, as an `NSError` in `NSURLErrorDomain` (or WebKit's).
#[derive(Clone, Debug, PartialEq)]
pub struct LoadError {
    pub domain: String,
    pub code: i64,
    pub description: String,
    pub url: String,
}

/// The page's state after an event, which `WKWebView`'s properties report.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageState {
    pub url: Option<String>,
    pub title: Option<String>,
    pub loading: bool,
    pub progress: f64,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// A JavaScript dialog: `alert`, `confirm`, or `prompt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

/// What the host engine reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A navigation needs the app's decision; answer with
    /// [`Command::Decide`].
    Decide {
        id: u64,
        token: u64,
        request: Request,
        navigation_type: NavigationType,
        main_frame: bool,
    },
    Started {
        id: u64,
        state: PageState,
    },
    Committed {
        id: u64,
        state: PageState,
    },
    Finished {
        id: u64,
        state: PageState,
    },
    Failed {
        id: u64,
        /// Before the page committed (`didFailProvisionalNavigation`).
        provisional: bool,
        error: LoadError,
        state: PageState,
    },
    /// Properties changed without a navigation event (title, progress).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    State {
        id: u64,
        state: PageState,
    },
    /// The page posted a message to a script message handler.
    Message {
        id: u64,
        name: String,
        body: serde_json::Value,
        main_frame: bool,
        url: String,
    },
    Evaluated {
        id: u64,
        token: u64,
        result: Result<serde_json::Value, String>,
    },
    /// The page opened a JavaScript dialog, which waits for the app's
    /// [`Command::AnswerDialog`] with `token`.
    Dialog {
        id: u64,
        token: u64,
        kind: DialogKind,
        message: String,
        /// A prompt's default text.
        default_text: Option<String>,
        /// The URL of the frame that opened it.
        url: String,
        main_frame: bool,
    },
    /// The page's pixels: premultiplied RGBA, `width` by `height`.
    Snapshot {
        id: u64,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    /// The web content process ended.
    Terminated {
        id: u64,
    },
}

impl Event {
    pub fn id(&self) -> u64 {
        match self {
            Self::Decide { id, .. }
            | Self::Started { id, .. }
            | Self::Committed { id, .. }
            | Self::Finished { id, .. }
            | Self::Failed { id, .. }
            | Self::State { id, .. }
            | Self::Message { id, .. }
            | Self::Evaluated { id, .. }
            | Self::Dialog { id, .. }
            | Self::Snapshot { id, .. }
            | Self::Terminated { id } => *id,
        }
    }
}

/// A host web engine.
pub trait Engine: Send + Sync {
    /// Queues a command; it runs on the engine's thread.
    fn send(&self, command: Command);
    /// Lets the engine run for up to `budget` on the calling thread when
    /// that is its UI thread (macOS headless runs); otherwise does nothing.
    fn pump(&self, _budget: std::time::Duration) {}
}

/// Events the engines report, for the emulator to collect.
static EVENTS: Mutex<VecDeque<Event>> = Mutex::new(VecDeque::new());

/// Called by engines from their own threads.
/// `YCODE_TRACE_WEBVIEW`: log the commands and events of host web views.
pub fn tracing() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("YCODE_TRACE_WEBVIEW").is_some())
}

/// Prints a backend detail when `YCODE_TRACE_WEBVIEW` is set.
#[allow(dead_code)]
pub(crate) fn trace(detail: std::fmt::Arguments<'_>) {
    if tracing() {
        eprintln!("[ycode-webview] {detail}");
    }
}

pub(crate) fn report(event: Event) {
    if tracing() {
        let text = match &event {
            Event::Snapshot { id, width, height, .. } => format!("Snapshot {{ id: {id}, {width}x{height} }}"),
            event => format!("{event:?}"),
        };
        eprintln!("[ycode-webview] event {}", text.chars().take(300).collect::<String>());
    }
    if let Ok(mut events) = EVENTS.lock() {
        events.push_back(event);
    }
}

/// Takes the events reported since the last call.
pub fn take_events() -> Vec<Event> {
    EVENTS
        .lock()
        .map(|mut events| events.drain(..).collect())
        .unwrap_or_default()
}

/// Whether events are waiting, without taking them.
pub fn has_events() -> bool {
    EVENTS.lock().is_ok_and(|events| !events.is_empty())
}

/// The host's engine, started the first time it's asked for. The error
/// says why the host has none, such as WebKitGTK not being installed.
pub fn engine() -> Result<&'static dyn Engine, String> {
    static ENGINE: OnceLock<Result<Box<dyn Engine>, String>> = OnceLock::new();
    ENGINE
        .get_or_init(start)
        .as_ref()
        .map(|engine| engine.as_ref())
        .map_err(Clone::clone)
}

fn start() -> Result<Box<dyn Engine>, String> {
    if std::env::var_os("YCODE_WEBVIEW").is_some_and(|value| value == "off") {
        return Err("Web views are turned off (YCODE_WEBVIEW=off).".into());
    }
    #[cfg(target_os = "macos")]
    {
        macos::start()
    }
    #[cfg(windows)]
    {
        windows::start()
    }
    #[cfg(target_os = "linux")]
    {
        linux::start()
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        Err("This host has no supported web engine.".into())
    }
}

/// Whether pages may reach the network, as `YCODE_NETWORK` says.
pub fn network_allowed() -> bool {
    !std::env::var("YCODE_NETWORK").is_ok_and(|value| matches!(value.as_str(), "off" | "offline" | "0"))
}

/// Whether a URL needs the network: http(s) to a host other than the
/// loopback interface.
pub fn needs_network(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
        return false;
    }
    !matches!(
        parsed.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    )
}

/// The `NSURLErrorNotConnectedToInternet` error a load gets offline.
pub fn offline_error(url: &str) -> LoadError {
    LoadError {
        domain: "NSURLErrorDomain".into(),
        code: -1009,
        description: "The Internet connection appears to be offline.".into(),
        url: url.into(),
    }
}

/// JavaScript that types `text` into the focused element, for engines
/// without native text input to an offscreen view.
pub fn type_script(text: &str) -> String {
    format!(
        "(function(t){{var e=document.activeElement;if(!e)return;\
         if(!document.execCommand('insertText',false,t)){{\
         if('value' in e){{var s=e.selectionStart||e.value.length;\
         e.value=e.value.slice(0,s)+t+e.value.slice(e.selectionEnd||s);\
         e.selectionStart=e.selectionEnd=s+t.length;}}\
         e.dispatchEvent(new InputEvent('input',{{bubbles:true,data:t}}));}}}})({})",
        serde_json::Value::String(text.into())
    )
}

/// JavaScript for a key typed into the focused element.
pub fn key_script(key: &str) -> String {
    match key {
        "Backspace" => "(function(){if(!document.execCommand('delete',false)){var e=document.activeElement;if(e&&'value' in e){var s=e.selectionStart;if(s>0){e.value=e.value.slice(0,s-1)+e.value.slice(s);e.selectionStart=e.selectionEnd=s-1;}e.dispatchEvent(new InputEvent('input',{bubbles:true}));}}})()".into(),
        _ => "(function(){var e=document.activeElement;if(!e)return;\
              var o={key:'Enter',code:'Enter',keyCode:13,which:13,bubbles:true,cancelable:true};\
              var go=e.dispatchEvent(new KeyboardEvent('keydown',o));\
              e.dispatchEvent(new KeyboardEvent('keypress',o));\
              e.dispatchEvent(new KeyboardEvent('keyup',o));\
              if(go){if(e.tagName==='TEXTAREA'||e.isContentEditable){document.execCommand('insertLineBreak');}\
              else if(e.form){if(e.form.requestSubmit)e.form.requestSubmit();else e.form.submit();}}})()".into(),
    }
}

/// JavaScript that clicks the element at (`x`, `y`) in the page, for engines
/// whose offscreen views get no native input: pointer and mouse events
/// around the element's `click()`, which also follows links.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn click_script(x: f64, y: f64) -> String {
    format!(
        "(function(x,y){{var e=document.elementFromPoint(x,y);if(!e)return;\
         var o={{bubbles:true,cancelable:true,composed:true,clientX:x,clientY:y,view:window,button:0}};\
         e.dispatchEvent(new PointerEvent('pointerdown',o));e.dispatchEvent(new MouseEvent('mousedown',o));\
         if(e.focus)e.focus();\
         e.dispatchEvent(new PointerEvent('pointerup',o));e.dispatchEvent(new MouseEvent('mouseup',o));\
         e.click();}})({x},{y})"
    )
}

/// JavaScript that scrolls the page by a drag of (`dx`, `dy`) points: the
/// content follows the finger.
pub fn scroll_script(dx: f64, dy: f64) -> String {
    format!("window.scrollBy({},{})", -dx, -dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_urls() {
        assert!(needs_network("https://example.com/"));
        assert!(needs_network("http://192.0.2.1/x"));
        assert!(!needs_network("http://localhost:8080/"));
        assert!(!needs_network("http://127.0.0.1/"));
        assert!(!needs_network("file:///tmp/index.html"));
        assert!(!needs_network("about:blank"));
        assert!(!needs_network("data:text/html,hi"));
    }

    #[test]
    fn scripts_quote_their_text() {
        let script = type_script("a\"b'c\n");
        assert!(script.ends_with("(\"a\\\"b'c\\n\")"));
        assert_eq!(scroll_script(10.0, -20.0), "window.scrollBy(-10,20)");
    }
}
