//! WebKit for the app: `WKWebView` and the classes around it, backed by the
//! host's web engine (webview_host).
//!
//! The app's `WKWebView` is a `UIView` like any other (it composes as a
//! platform view through simulator_views.rs); what WebKit adds lives here:
//! the configuration objects (`WKWebViewConfiguration`,
//! `WKUserContentController` with its user scripts and script message
//! handlers, `WKPreferences`, `WKWebpagePreferences`, `WKWebsiteDataStore`),
//! loading (`loadRequest:`, `loadHTMLString:baseURL:`,
//! `loadFileURL:allowingReadAccessToURL:`), history (`goBack`, `goForward`,
//! `reload`, `canGoBack`, …), `evaluateJavaScript:completionHandler:`, the
//! page's state (`URL`, `title`, `estimatedProgress`, `isLoading`) with
//! key-value observing of it, and the delegates: the navigation delegate's
//! policy decision and navigation callbacks, `WKScriptMessageHandler`s, and
//! the objects they receive (`WKNavigationAction`, `WKFrameInfo`,
//! `WKScriptMessage`, `WKNavigation`), and the UI delegate's JavaScript
//! dialogs (`alert`, `confirm`, `prompt`). Each web view has a host web view;
//! the page's pixels come back as snapshots that composition draws over the
//! view's bounds, and touches on the view go to the host page.
//!
//! As on iOS, the delegates and completion handlers run on the main thread
//! after the call that caused them returns, and a navigation waits for the
//! navigation delegate's decision.

use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

use crate::{
    simulator_darwin::SyntheticClass,
    simulator_services::{Args, Call, Reply, ServiceObject, ServicesGuest},
    simulator_urlsession::UrlObject,
    webview_host::{self, Command, DialogKind, Event, PageState, Request, Settings, TouchPhase, UserScript},
};

/// WebKit's objects other than the web view itself.
#[derive(Clone, Debug, PartialEq)]
pub enum WebObject {
    Configuration {
        user_content: u64,
        preferences: u64,
        webpage_preferences: u64,
        data_store: u64,
        /// Boolean and integer properties the configuration only keeps.
        values: BTreeMap<Vec<u8>, u64>,
    },
    UserContentController {
        scripts: Vec<u64>,
        handlers: Vec<(Vec<u8>, u64)>,
    },
    Preferences {
        javascript: bool,
        values: BTreeMap<Vec<u8>, u64>,
    },
    WebpagePreferences {
        content_javascript: bool,
    },
    DataStore {
        cookie_store: u64,
        persistent: bool,
    },
    CookieStore,
    UserScript {
        source: Vec<u8>,
        at_start: bool,
        main_frame_only: bool,
    },
    ScriptMessage {
        name: u64,
        body: u64,
        web_view: u64,
        frame: u64,
    },
    NavigationAction {
        request: u64,
        navigation_type: i64,
        target_frame: u64,
        source_frame: u64,
    },
    FrameInfo {
        main_frame: bool,
        request: u64,
        web_view: u64,
        origin: u64,
    },
    SecurityOrigin {
        protocol: Vec<u8>,
        host: Vec<u8>,
        port: i64,
    },
    Navigation,
}

impl WebObject {
    pub fn class(&self) -> SyntheticClass {
        match self {
            Self::Configuration { .. } => SyntheticClass::WkWebViewConfiguration,
            Self::UserContentController { .. } => SyntheticClass::WkUserContentController,
            Self::Preferences { .. } => SyntheticClass::WkPreferences,
            Self::WebpagePreferences { .. } => SyntheticClass::WkWebpagePreferences,
            Self::DataStore { .. } => SyntheticClass::WkWebsiteDataStore,
            Self::CookieStore => SyntheticClass::WkHttpCookieStore,
            Self::UserScript { .. } => SyntheticClass::WkUserScript,
            Self::ScriptMessage { .. } => SyntheticClass::WkScriptMessage,
            Self::NavigationAction { .. } => SyntheticClass::WkNavigationAction,
            Self::FrameInfo { .. } => SyntheticClass::WkFrameInfo,
            Self::SecurityOrigin { .. } => SyntheticClass::WkSecurityOrigin,
            Self::Navigation => SyntheticClass::WkNavigation,
        }
    }
}

/// The WebKit classes this module answers for, other than `WKWebView`.
pub fn is_web_class(class: SyntheticClass) -> bool {
    matches!(
        class,
        SyntheticClass::WkWebViewConfiguration
            | SyntheticClass::WkUserContentController
            | SyntheticClass::WkPreferences
            | SyntheticClass::WkWebpagePreferences
            | SyntheticClass::WkWebsiteDataStore
            | SyntheticClass::WkUserScript
            | SyntheticClass::WkScriptMessage
            | SyntheticClass::WkNavigationAction
            | SyntheticClass::WkFrameInfo
            | SyntheticClass::WkNavigation
            | SyntheticClass::WkSecurityOrigin
            | SyntheticClass::WkHttpCookieStore
            | SyntheticClass::WkNavigationResponse
    )
}

/// The object `[class alloc]` makes.
pub fn new_instance(class: SyntheticClass) -> Option<WebObject> {
    Some(match class {
        SyntheticClass::WkWebViewConfiguration => WebObject::Configuration {
            user_content: 0,
            preferences: 0,
            webpage_preferences: 0,
            data_store: 0,
            values: BTreeMap::new(),
        },
        SyntheticClass::WkUserContentController => WebObject::UserContentController {
            scripts: Vec::new(),
            handlers: Vec::new(),
        },
        SyntheticClass::WkPreferences => WebObject::Preferences {
            javascript: true,
            values: BTreeMap::new(),
        },
        SyntheticClass::WkWebpagePreferences => WebObject::WebpagePreferences {
            content_javascript: true,
        },
        SyntheticClass::WkUserScript => WebObject::UserScript {
            source: Vec::new(),
            at_start: true,
            main_frame_only: true,
        },
        _ => return None,
    })
}

/// The argument register of a block a WebKit message keeps.
pub fn block_argument(selector: &[u8]) -> Option<usize> {
    Some(match selector {
        b"getAllCookies:" => 2,
        b"evaluateJavaScript:completionHandler:"
        | b"takeSnapshotWithConfiguration:completionHandler:"
        | b"setCookie:completionHandler:"
        | b"deleteCookie:completionHandler:"
        | b"fetchDataRecordsOfTypes:completionHandler:" => 3,
        b"removeDataOfTypes:modifiedSince:completionHandler:" => 4,
        _ => return None,
    })
}

/// An observer of a web view's property (`addObserver:forKeyPath:…`).
#[derive(Clone, Debug, PartialEq)]
struct Observer {
    observer: u64,
    key: Vec<u8>,
    options: u64,
    context: u64,
}

/// An app web view.
#[derive(Debug, Default)]
struct View {
    host: u64,
    configuration: u64,
    navigation_delegate: u64,
    ui_delegate: u64,
    scroll_view: u64,
    state: PageState,
    observers: Vec<Observer>,
    /// Points, and pixels per point.
    size: (f64, f64),
    scale: f64,
    created: bool,
    /// The page's pixels: width, height, premultiplied RGBA.
    content: Option<(u32, u32, Vec<u8>)>,
    /// A load or other host work whose result is still to come.
    waiting: bool,
    awaiting_snapshot: bool,
    last_activity: Option<Instant>,
    last_snapshot_request: Option<Instant>,
    user_agent: Option<String>,
    inspectable: bool,
    values: BTreeMap<Vec<u8>, u64>,
}

/// The app's web views and WebKit's pending work.
#[derive(Default)]
pub struct WebViews {
    views: BTreeMap<u64, View>,
    hosts: BTreeMap<u64, u64>,
    next_host: u64,
    /// Decision handler blocks given to the navigation delegate: the web
    /// view and the host's token.
    decisions: BTreeMap<u64, (u64, u64)>,
    /// Completion handlers of `evaluateJavaScript:`, by token.
    evaluations: BTreeMap<u64, u64>,
    /// Completion handler blocks given to the UI delegate for JavaScript
    /// dialogs: the web view, the host's token, and the dialog's kind.
    dialogs: BTreeMap<u64, (u64, u64, DialogKind)>,
    next_token: u64,
    calls: VecDeque<Call>,
    /// Why the host has no web engine, once reported.
    unavailable: Option<String>,
    /// The view the last touch went to, which takes typed text.
    focused: Option<u64>,
    /// A page's pixels changed since [`WebViews::take_drawn`].
    drawn: bool,
}

/// How long host work may keep a headless run waiting for it.
const HOST_PATIENCE: Duration = Duration::from_secs(20);

fn page_state_value(state: &PageState, key: &[u8]) -> Option<plist::Value> {
    Some(match key {
        b"estimatedProgress" => plist::Value::Real(state.progress),
        b"canGoBack" => plist::Value::Boolean(state.can_go_back),
        b"canGoForward" => plist::Value::Boolean(state.can_go_forward),
        b"loading" => plist::Value::Boolean(state.loading),
        b"title" => plist::Value::String(state.title.clone().unwrap_or_default()),
        _ => return None,
    })
}

fn json_to_plist(value: &serde_json::Value) -> Option<plist::Value> {
    Some(match value {
        serde_json::Value::Null => return None,
        serde_json::Value::Bool(value) => plist::Value::Boolean(*value),
        serde_json::Value::Number(number) => match number.as_i64() {
            Some(value) => plist::Value::Integer(value.into()),
            None => plist::Value::Real(number.as_f64().unwrap_or(0.0)),
        },
        serde_json::Value::String(text) => plist::Value::String(text.clone()),
        serde_json::Value::Array(items) => {
            plist::Value::Array(items.iter().filter_map(json_to_plist).collect())
        }
        serde_json::Value::Object(map) => plist::Value::Dictionary(
            map.iter()
                .filter_map(|(key, value)| Some((key.clone(), json_to_plist(value)?)))
                .collect(),
        ),
    })
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

impl WebViews {
    /// Whether `object` is an app web view (or will be, once initialized).
    pub fn is_web_view(&self, object: u64) -> bool {
        self.views.contains_key(&object)
    }

    /// A `WKWebView` (or an app subclass) was allocated at `object`.
    pub fn register(&mut self, object: u64) {
        self.views.insert(object, View::default());
    }

    /// The page's pixels for composition.
    pub fn content(&self, view: u64) -> Option<(&[u8], u32, u32)> {
        let (width, height, rgba) = self.views.get(&view)?.content.as_ref()?;
        Some((rgba.as_slice(), *width, *height))
    }

    /// Whether host work is outstanding that will produce events, so a
    /// headless run waits for it rather than ending.
    pub fn busy(&self) -> bool {
        let patient = |view: &View| view.last_activity.is_some_and(|at| at.elapsed() < HOST_PATIENCE);
        !self.evaluations.is_empty()
            || self
                .dialogs
                .values()
                .any(|(view, ..)| self.views.get(view).is_some_and(patient))
            || self.views.values().any(|view| {
                (view.waiting || view.awaiting_snapshot)
                    && view
                        .last_activity
                        .is_some_and(|at| at.elapsed() < HOST_PATIENCE)
            })
    }

    /// Whether calls for the main thread are waiting.
    pub fn has_calls(&self) -> bool {
        !self.calls.is_empty()
    }

    pub fn next_call(&mut self) -> Option<Call> {
        self.calls.pop_front()
    }

    fn send(&mut self, command: Command) {
        if webview_host::tracing() {
            let text = format!("{command:?}");
            eprintln!("[ycode-webview] command {}", text.chars().take(300).collect::<String>());
        }
        match webview_host::engine() {
            Ok(engine) => engine.send(command),
            Err(reason) => self.engine_missing(command, reason),
        }
    }

    /// Without a host engine, loads fail with an error that says why and
    /// JavaScript reports an error.
    fn engine_missing(&mut self, command: Command, reason: String) {
        if self.unavailable.is_none() {
            eprintln!("Ycode can't show web pages: {reason}");
            self.unavailable = Some(reason.clone());
        }
        let id = command.id();
        let error = webview_host::LoadError {
            domain: "WKErrorDomain".into(),
            code: 1,
            description: format!("Ycode can't show web pages on this computer: {reason}"),
            url: String::new(),
        };
        match command {
            Command::LoadHtml { .. } | Command::LoadRequest { .. } | Command::LoadFile { .. } => {
                webview_host::report(Event::Failed {
                    id,
                    provisional: true,
                    error,
                    state: PageState::default(),
                });
            }
            Command::Evaluate { token, .. } => webview_host::report(Event::Evaluated {
                id,
                token,
                result: Err(error.description),
            }),
            _ => {}
        }
    }

    /// Makes the host web view the first time the app loads something.
    fn ensure_host(&mut self, view: u64, guest: &dyn ServicesGuest) {
        let Some(state) = self.views.get(&view) else {
            return;
        };
        if state.created {
            return;
        }
        let settings = self.settings(view, guest);
        let state = self.views.get_mut(&view).unwrap();
        state.created = true;
        let (width, height) = (state.size.0.max(1.0), state.size.1.max(1.0));
        let scale = if state.scale > 0.0 { state.scale } else { 3.0 };
        let id = state.host;
        self.send(Command::Create {
            id,
            width,
            height,
            scale,
            settings,
        });
    }

    /// The host settings from the view's configuration.
    fn settings(&self, view: u64, guest: &dyn ServicesGuest) -> Settings {
        let mut settings = Settings {
            network: webview_host::network_allowed(),
            ..Settings::default()
        };
        let Some(state) = self.views.get(&view) else {
            return settings;
        };
        settings.user_agent = state.user_agent.clone();
        settings.inspectable = state.inspectable;
        if let Some(ServiceObject::Web(WebObject::Configuration {
            user_content,
            preferences,
            webpage_preferences,
            ..
        })) = guest.object(state.configuration)
        {
            if let Some(ServiceObject::Web(WebObject::Preferences { javascript, .. })) =
                guest.object(*preferences)
            {
                settings.javascript = *javascript;
            }
            if let Some(ServiceObject::Web(WebObject::WebpagePreferences { content_javascript })) =
                guest.object(*webpage_preferences)
            {
                settings.javascript &= *content_javascript;
            }
            if let Some(ServiceObject::Web(WebObject::UserContentController { scripts, handlers })) =
                guest.object(*user_content)
            {
                settings.scripts = scripts
                    .iter()
                    .filter_map(|script| match guest.object(*script) {
                        Some(ServiceObject::Web(WebObject::UserScript {
                            source,
                            at_start,
                            main_frame_only,
                        })) => Some(UserScript {
                            source: text(source),
                            at_start: *at_start,
                            main_frame_only: *main_frame_only,
                        }),
                        _ => None,
                    })
                    .collect();
                settings.handlers = handlers.iter().map(|(name, _)| text(name)).collect();
            }
        }
        settings
    }

    /// The views whose configuration's content controller is `controller`.
    fn views_with_controller(&self, controller: u64, guest: &dyn ServicesGuest) -> Vec<u64> {
        self.views
            .iter()
            .filter(|(_, view)| {
                matches!(
                    guest.object(view.configuration),
                    Some(ServiceObject::Web(WebObject::Configuration { user_content, .. }))
                        if *user_content == controller
                )
            })
            .map(|(&address, _)| address)
            .collect()
    }

    /// The app changed user scripts or handlers: update the host views.
    fn scripts_changed(&mut self, controller: u64, guest: &dyn ServicesGuest) {
        for view in self.views_with_controller(controller, guest) {
            if !self.views[&view].created {
                continue;
            }
            let settings = self.settings(view, guest);
            let id = self.views[&view].host;
            self.send(Command::Scripts {
                id,
                scripts: settings.scripts,
                handlers: settings.handlers,
            });
        }
    }

    fn start_work(&mut self, view: u64) {
        if let Some(state) = self.views.get_mut(&view) {
            state.waiting = true;
            state.last_activity = Some(Instant::now());
        }
    }

    /// Sizes the host view as composition lays the app's view out.
    pub fn layout(&mut self, view: u64, width: f64, height: f64, scale: f64) {
        let Some(state) = self.views.get_mut(&view) else {
            return;
        };
        if (state.size, state.scale) == ((width, height), scale) || width < 1.0 || height < 1.0 {
            return;
        }
        state.size = (width, height);
        state.scale = scale;
        if state.created {
            state.awaiting_snapshot = true;
            state.last_activity = Some(Instant::now());
            let id = state.host;
            self.send(Command::Resize {
                id,
                width,
                height,
                scale,
            });
        }
    }

    /// The app's web views.
    pub fn views(&self) -> Vec<u64> {
        self.views.keys().copied().collect()
    }

    /// A touch on `view` at (`x`, `y`) in its bounds.
    pub fn touch(&mut self, view: u64, phase: TouchPhase, x: f64, y: f64) {
        let Some(state) = self.views.get_mut(&view) else {
            return;
        };
        if !state.created {
            return;
        }
        if phase == TouchPhase::Ended {
            // The host draws the page again once it handled the click.
            state.awaiting_snapshot = true;
            state.last_activity = Some(Instant::now());
        }
        self.focused = Some(view);
        let id = state.host;
        self.send(Command::Touch { id, phase, x, y });
    }

    /// A touch went somewhere other than a web view.
    pub fn unfocus(&mut self) {
        self.focused = None;
    }

    /// The web view that takes typed text.
    pub fn focused(&self) -> Option<u64> {
        self.focused.filter(|view| self.views.contains_key(view))
    }

    /// Text typed while a web view has focus: `"\u{8}"` deletes backward and
    /// `"\n"` is Return.
    pub fn type_text(&mut self, typed: &str) {
        let Some(view) = self.focused() else {
            return;
        };
        let state = self.views.get_mut(&view).unwrap();
        state.awaiting_snapshot = true;
        state.last_activity = Some(Instant::now());
        let id = state.host;
        let command = match typed {
            "\u{8}" => Command::Key { id, key: "Backspace".into() },
            "\n" => Command::Key { id, key: "Enter".into() },
            _ => Command::Type { id, text: typed.into() },
        };
        self.send(command);
    }

    /// Asks the host to draw the pages again every `interval`, for animated
    /// content in the preview.
    pub fn refresh(&mut self, interval: Duration) {
        let mut due = Vec::new();
        for state in self.views.values_mut() {
            if state.created
                && state.last_snapshot_request.is_none_or(|at| at.elapsed() >= interval)
            {
                state.last_snapshot_request = Some(Instant::now());
                due.push(state.host);
            }
        }
        for id in due {
            self.send(Command::Snapshot { id });
        }
    }

    /// `initWithFrame:configuration:` and the messages a `WKWebView` answers
    /// beyond `UIView`'s. `None` leaves the message to `UIView`.
    pub fn view_message(
        &mut self,
        view: u64,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
    ) -> Result<Option<Reply>, String> {
        let x = &args.x;
        if !self.views.contains_key(&view) {
            return Ok(None);
        }
        let flag = x[2] & 0xff != 0;
        let value = match selector {
            b"initWithFrame:configuration:" => {
                if self.views[&view].host == 0 {
                    self.next_host += 1;
                    let host = self.next_host;
                    self.hosts.insert(host, view);
                    self.views.get_mut(&view).unwrap().host = host;
                }
                // The web view keeps a copy of the configuration.
                let configuration = match guest.object(x[2]).cloned() {
                    Some(ServiceObject::Web(configuration @ WebObject::Configuration { .. })) => {
                        guest.alloc(ServiceObject::Web(configuration))?
                    }
                    _ => {
                        let configuration = new_instance(SyntheticClass::WkWebViewConfiguration)
                            .ok_or("No WKWebViewConfiguration.")?;
                        guest.alloc(ServiceObject::Web(configuration))?
                    }
                };
                // Its parts exist from here on, so that copies of the
                // configuration the app reads back share them, as WebKit's do.
                for getter in [
                    b"userContentController".as_slice(),
                    b"preferences",
                    b"defaultWebpagePreferences",
                    b"websiteDataStore",
                ] {
                    if let Some(ServiceObject::Web(object)) = guest.object(configuration).cloned() {
                        self.instance_message(configuration, &object, getter, args, guest)?;
                    }
                }
                let state = self.views.get_mut(&view).unwrap();
                state.configuration = configuration;
                state.size = (args.d[2].max(0.0), args.d[3].max(0.0));
                view
            }
            b"configuration" => {
                let configuration = self.views[&view].configuration;
                let copy = match guest.object(configuration) {
                    Some(ServiceObject::Web(object)) => object.clone(),
                    _ => new_instance(SyntheticClass::WkWebViewConfiguration).unwrap(),
                };
                guest.alloc(ServiceObject::Web(copy))?
            }
            b"navigationDelegate" => self.views[&view].navigation_delegate,
            b"setNavigationDelegate:" => {
                self.views.get_mut(&view).unwrap().navigation_delegate = x[2];
                0
            }
            b"UIDelegate" => self.views[&view].ui_delegate,
            b"setUIDelegate:" => {
                self.views.get_mut(&view).unwrap().ui_delegate = x[2];
                0
            }
            b"loadHTMLString:baseURL:" => {
                let html = guest.string_bytes(x[2]).unwrap_or_default();
                let base = (x[3] != 0).then(|| guest.url_text(x[3])).flatten();
                self.ensure_host(view, guest);
                self.start_work(view);
                let id = self.views[&view].host;
                self.send(Command::LoadHtml {
                    id,
                    html: text(&html),
                    base_url: base.map(|base| text(&base)),
                });
                guest.alloc(ServiceObject::Web(WebObject::Navigation))?
            }
            b"loadRequest:" => {
                let request = match guest.object(x[2]) {
                    Some(ServiceObject::Url(UrlObject::Request {
                        url,
                        method,
                        headers,
                        body,
                        ..
                    })) => Request {
                        url: text(url),
                        method: text(method),
                        headers: headers
                            .iter()
                            .map(|(name, value)| (text(name), text(value)))
                            .collect(),
                        body: (!body.is_empty()).then(|| body.clone()),
                    },
                    _ => return Err("loadRequest: needs an NSURLRequest.".into()),
                };
                self.ensure_host(view, guest);
                self.start_work(view);
                let id = self.views[&view].host;
                if !webview_host::network_allowed() && webview_host::needs_network(&request.url) {
                    webview_host::report(Event::Failed {
                        id,
                        provisional: true,
                        error: webview_host::offline_error(&request.url),
                        state: self.views[&view].state.clone(),
                    });
                } else {
                    self.send(Command::LoadRequest { id, request });
                }
                guest.alloc(ServiceObject::Web(WebObject::Navigation))?
            }
            b"loadFileURL:allowingReadAccessToURL:" => {
                let url = guest.url_text(x[2]).unwrap_or_default();
                let access = guest.url_text(x[3]).unwrap_or_default();
                self.ensure_host(view, guest);
                self.start_work(view);
                let id = self.views[&view].host;
                self.send(Command::LoadFile {
                    id,
                    url: guest.host_url(&text(&url)),
                    read_access: guest.host_url(&text(&access)),
                });
                guest.alloc(ServiceObject::Web(WebObject::Navigation))?
            }
            b"evaluateJavaScript:completionHandler:" | b"evaluateJavaScript:" => {
                let script = guest.string_bytes(x[2]).unwrap_or_default();
                self.ensure_host(view, guest);
                self.next_token += 1;
                let token = self.next_token;
                let block = if selector == b"evaluateJavaScript:" { 0 } else { x[3] };
                self.evaluations.insert(token, block);
                if let Some(state) = self.views.get_mut(&view) {
                    state.last_activity = Some(Instant::now());
                }
                let id = self.views[&view].host;
                self.send(Command::Evaluate {
                    id,
                    script: text(&script),
                    token,
                });
                0
            }
            b"goBack" | b"goForward" | b"reload" | b"reloadFromOrigin" | b"stopLoading" => {
                let state = &self.views[&view];
                let allowed = match selector {
                    b"goBack" => state.state.can_go_back,
                    b"goForward" => state.state.can_go_forward,
                    _ => state.created,
                };
                if !allowed {
                    0
                } else {
                    let id = state.host;
                    if selector != b"stopLoading" {
                        self.start_work(view);
                    }
                    self.send(match selector {
                        b"goBack" => Command::GoBack { id },
                        b"goForward" => Command::GoForward { id },
                        b"stopLoading" => Command::Stop { id },
                        _ => Command::Reload { id },
                    });
                    if selector == b"stopLoading" {
                        0
                    } else {
                        guest.alloc(ServiceObject::Web(WebObject::Navigation))?
                    }
                }
            }
            b"canGoBack" => u64::from(self.views[&view].state.can_go_back),
            b"canGoForward" => u64::from(self.views[&view].state.can_go_forward),
            b"isLoading" => u64::from(self.views[&view].state.loading),
            b"estimatedProgress" => {
                return Ok(Some(Reply::Float(self.views[&view].state.progress)));
            }
            b"URL" => match self.views[&view].state.url.clone() {
                Some(url) => guest.url(url.as_bytes())?,
                None => 0,
            },
            b"title" => match self.views[&view].state.title.clone() {
                Some(title) => guest.string(title.as_bytes())?,
                None => 0,
            },
            b"customUserAgent" => match self.views[&view].user_agent.clone() {
                Some(agent) => guest.string(agent.as_bytes())?,
                None => 0,
            },
            b"setCustomUserAgent:" => {
                let agent = guest
                    .string_bytes(x[2])
                    .map(|agent| text(&agent))
                    .filter(|agent| !agent.is_empty());
                let state = self.views.get_mut(&view).unwrap();
                state.user_agent = agent.clone();
                if state.created {
                    let id = state.host;
                    self.send(Command::SetUserAgent { id, user_agent: agent });
                }
                0
            }
            b"setInspectable:" => {
                self.views.get_mut(&view).unwrap().inspectable = flag;
                0
            }
            b"isInspectable" => u64::from(self.views[&view].inspectable),
            b"setAllowsBackForwardNavigationGestures:"
            | b"setAllowsLinkPreview:"
            | b"setAllowsMagnification:" => {
                let key = selector[3..selector.len() - 1].to_vec();
                self.views.get_mut(&view).unwrap().values.insert(key, u64::from(flag));
                0
            }
            b"allowsBackForwardNavigationGestures" | b"allowsLinkPreview" => {
                let mut key = selector.to_vec();
                key[0] = key[0].to_ascii_uppercase();
                self.views[&view].values.get(&key).copied().unwrap_or(0)
            }
            b"addObserver:forKeyPath:options:context:" => {
                let key = guest.string_bytes(x[3]).unwrap_or_default();
                let observer = Observer {
                    observer: x[2],
                    key,
                    options: x[4],
                    context: x[5],
                };
                // NSKeyValueObservingOptionInitial.
                if observer.options & 4 != 0 {
                    self.notify(view, &observer, guest)?;
                }
                self.views.get_mut(&view).unwrap().observers.push(observer);
                0
            }
            b"removeObserver:forKeyPath:" | b"removeObserver:forKeyPath:context:" => {
                let key = guest.string_bytes(x[3]).unwrap_or_default();
                let observer = x[2];
                self.views
                    .get_mut(&view)
                    .unwrap()
                    .observers
                    .retain(|entry| !(entry.observer == observer && entry.key == key));
                0
            }
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    /// The scroll view a web view reports, which simulator.rs makes.
    pub fn set_scroll_view(&mut self, view: u64, scroll_view: u64) {
        if let Some(state) = self.views.get_mut(&view) {
            state.scroll_view = scroll_view;
        }
    }

    pub fn scroll_view(&self, view: u64) -> Option<u64> {
        self.views
            .get(&view)
            .map(|state| state.scroll_view)
            .filter(|&scroll| scroll != 0)
    }

    /// Class methods of WebKit's classes.
    pub fn class_message(
        &mut self,
        class: SyntheticClass,
        selector: &[u8],
        guest: &mut dyn ServicesGuest,
    ) -> Result<Option<Reply>, String> {
        let value = match (class, selector) {
            (_, b"alloc" | b"allocWithZone:" | b"new") => match new_instance(class) {
                Some(object) => guest.alloc(ServiceObject::Web(object))?,
                None => return Ok(None),
            },
            (
                SyntheticClass::WkWebsiteDataStore,
                b"defaultDataStore" | b"nonPersistentDataStore",
            ) => {
                let cookie_store = guest.alloc(ServiceObject::Web(WebObject::CookieStore))?;
                guest.alloc(ServiceObject::Web(WebObject::DataStore {
                    cookie_store,
                    persistent: selector == b"defaultDataStore",
                }))?
            }
            (SyntheticClass::WkWebsiteDataStore, b"allWebsiteDataTypes") => guest.array(Vec::new())?,
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    /// Messages to WebKit's objects other than the web view.
    pub fn instance_message(
        &mut self,
        receiver: u64,
        object: &WebObject,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
    ) -> Result<Option<Reply>, String> {
        let x = &args.x;
        let flag = x[2] & 0xff != 0;
        if selector == b"performSelector:"
            && let Some(name) = guest.selector_name(x[2])
        {
            // `performSelector:` of a getter, as for WKFrameInfo's request.
            let inner = Args {
                x: [receiver, x[2], 0, 0, 0, 0, 0, 0],
                d0: 0.0,
                d: [0.0; 8],
                now: args.now,
            };
            return self.instance_message(receiver, object, &name, &inner, guest);
        }
        let value = match (object, selector) {
            (_, b"init") => receiver,
            (WebObject::Configuration { .. }, b"copy" | b"copyWithZone:") => {
                guest.alloc(ServiceObject::Web(object.clone()))?
            }
            (
                WebObject::Configuration {
                    user_content,
                    preferences,
                    webpage_preferences,
                    data_store,
                    ..
                },
                b"userContentController"
                | b"preferences"
                | b"defaultWebpagePreferences"
                | b"websiteDataStore",
            ) => {
                let existing = match selector {
                    b"userContentController" => *user_content,
                    b"preferences" => *preferences,
                    b"defaultWebpagePreferences" => *webpage_preferences,
                    _ => *data_store,
                };
                if existing != 0 {
                    existing
                } else {
                    let made = match selector {
                        b"userContentController" => {
                            new_instance(SyntheticClass::WkUserContentController).unwrap()
                        }
                        b"preferences" => new_instance(SyntheticClass::WkPreferences).unwrap(),
                        b"defaultWebpagePreferences" => {
                            new_instance(SyntheticClass::WkWebpagePreferences).unwrap()
                        }
                        _ => {
                            let cookie_store =
                                guest.alloc(ServiceObject::Web(WebObject::CookieStore))?;
                            WebObject::DataStore {
                                cookie_store,
                                persistent: true,
                            }
                        }
                    };
                    let made = guest.alloc(ServiceObject::Web(made))?;
                    set_configuration_part(receiver, selector, made, guest);
                    made
                }
            }
            (
                WebObject::Configuration { .. },
                b"setUserContentController:"
                | b"setPreferences:"
                | b"setDefaultWebpagePreferences:"
                | b"setWebsiteDataStore:",
            ) => {
                let getter: &[u8] = match selector {
                    b"setUserContentController:" => b"userContentController",
                    b"setPreferences:" => b"preferences",
                    b"setDefaultWebpagePreferences:" => b"defaultWebpagePreferences",
                    _ => b"websiteDataStore",
                };
                set_configuration_part(receiver, getter, x[2], guest);
                0
            }
            (WebObject::Configuration { values, .. }, _)
                if selector.starts_with(b"set") && selector.ends_with(b":") =>
            {
                let key = selector[3..selector.len() - 1].to_vec();
                let mut values = values.clone();
                values.insert(key, x[2]);
                if let Some(ServiceObject::Web(WebObject::Configuration { values: stored, .. })) =
                    guest.object_mut(receiver)
                {
                    *stored = values;
                }
                0
            }
            (WebObject::Configuration { values, .. }, _) if !selector.contains(&b':') => {
                let mut key = selector.to_vec();
                if key.starts_with(b"is") {
                    key.drain(..2);
                } else if let Some(first) = key.first_mut() {
                    *first = first.to_ascii_uppercase();
                }
                values.get(&key).copied().unwrap_or(0)
            }
            (WebObject::UserContentController { scripts, .. }, b"addUserScript:") => {
                let mut scripts = scripts.clone();
                scripts.push(x[2]);
                self.update_controller(receiver, Some(scripts), None, guest);
                0
            }
            (WebObject::UserContentController { .. }, b"removeAllUserScripts") => {
                self.update_controller(receiver, Some(Vec::new()), None, guest);
                0
            }
            (WebObject::UserContentController { scripts, .. }, b"userScripts") => {
                guest.array(scripts.clone())?
            }
            (
                WebObject::UserContentController { handlers, .. },
                b"addScriptMessageHandler:name:",
            ) => {
                let name = guest.string_bytes(x[3]).unwrap_or_default();
                let mut handlers = handlers.clone();
                handlers.retain(|(existing, _)| *existing != name);
                handlers.push((name, x[2]));
                self.update_controller(receiver, None, Some(handlers), guest);
                0
            }
            (
                WebObject::UserContentController { handlers, .. },
                b"removeScriptMessageHandlerForName:",
            ) => {
                let name = guest.string_bytes(x[2]).unwrap_or_default();
                let mut handlers = handlers.clone();
                handlers.retain(|(existing, _)| *existing != name);
                self.update_controller(receiver, None, Some(handlers), guest);
                0
            }
            (WebObject::UserContentController { .. }, b"removeAllScriptMessageHandlers") => {
                self.update_controller(receiver, None, Some(Vec::new()), guest);
                0
            }
            (
                WebObject::UserContentController { .. },
                b"addContentRuleList:" | b"removeAllContentRuleLists",
            ) => 0,
            (WebObject::Preferences { javascript, .. }, b"javaScriptEnabled") => {
                u64::from(*javascript)
            }
            (WebObject::Preferences { .. }, b"setJavaScriptEnabled:") => {
                if let Some(ServiceObject::Web(WebObject::Preferences { javascript, .. })) =
                    guest.object_mut(receiver)
                {
                    *javascript = flag;
                }
                0
            }
            (WebObject::Preferences { values, .. }, _)
                if selector.starts_with(b"set") && selector.ends_with(b":") =>
            {
                let mut values = values.clone();
                values.insert(selector.to_vec(), x[2]);
                if let Some(ServiceObject::Web(WebObject::Preferences { values: stored, .. })) =
                    guest.object_mut(receiver)
                {
                    *stored = values;
                }
                0
            }
            (WebObject::WebpagePreferences { content_javascript }, b"allowsContentJavaScript") => {
                u64::from(*content_javascript)
            }
            (WebObject::WebpagePreferences { .. }, b"setAllowsContentJavaScript:") => {
                if let Some(ServiceObject::Web(WebObject::WebpagePreferences {
                    content_javascript,
                })) = guest.object_mut(receiver)
                {
                    *content_javascript = flag;
                }
                0
            }
            (WebObject::WebpagePreferences { .. }, b"setPreferredContentMode:") => 0,
            (WebObject::UserScript { .. }, b"initWithSource:injectionTime:forMainFrameOnly:") => {
                let source = guest.string_bytes(x[2]).unwrap_or_default();
                if let Some(ServiceObject::Web(WebObject::UserScript {
                    source: stored,
                    at_start,
                    main_frame_only,
                })) = guest.object_mut(receiver)
                {
                    *stored = source;
                    // WKUserScriptInjectionTimeAtDocumentStart.
                    *at_start = x[3] == 0;
                    *main_frame_only = x[4] & 0xff != 0;
                }
                receiver
            }
            (WebObject::UserScript { source, .. }, b"source") => guest.string(source)?,
            (WebObject::UserScript { at_start, .. }, b"injectionTime") => u64::from(!*at_start),
            (WebObject::UserScript { main_frame_only, .. }, b"isForMainFrameOnly") => {
                u64::from(*main_frame_only)
            }
            (WebObject::DataStore { cookie_store, .. }, b"httpCookieStore") => *cookie_store,
            (WebObject::DataStore { persistent, .. }, b"isPersistent") => u64::from(*persistent),
            (WebObject::DataStore { .. }, b"removeDataOfTypes:modifiedSince:completionHandler:") => {
                if x[4] != 0 {
                    self.calls.push_back(Call::Block {
                        block: x[4],
                        args: [0; 3],
                    });
                }
                0
            }
            (WebObject::DataStore { .. }, b"fetchDataRecordsOfTypes:completionHandler:") => {
                if x[3] != 0 {
                    let records = guest.array(Vec::new())?;
                    self.calls.push_back(Call::Block {
                        block: x[3],
                        args: [records, 0, 0],
                    });
                }
                0
            }
            (
                WebObject::CookieStore,
                b"setCookie:completionHandler:" | b"deleteCookie:completionHandler:",
            ) => {
                if x[3] != 0 {
                    self.calls.push_back(Call::Block {
                        block: x[3],
                        args: [0; 3],
                    });
                }
                0
            }
            (WebObject::CookieStore, b"getAllCookies:") => {
                if x[2] != 0 {
                    let cookies = guest.array(Vec::new())?;
                    self.calls.push_back(Call::Block {
                        block: x[2],
                        args: [cookies, 0, 0],
                    });
                }
                0
            }
            (WebObject::ScriptMessage { name, .. }, b"name") => *name,
            (WebObject::ScriptMessage { body, .. }, b"body") => *body,
            (WebObject::ScriptMessage { web_view, .. }, b"webView") => *web_view,
            (WebObject::ScriptMessage { frame, .. }, b"frameInfo") => *frame,
            (WebObject::NavigationAction { request, .. }, b"request") => *request,
            (WebObject::NavigationAction { navigation_type, .. }, b"navigationType") => {
                *navigation_type as u64
            }
            (WebObject::NavigationAction { target_frame, .. }, b"targetFrame") => *target_frame,
            (WebObject::NavigationAction { source_frame, .. }, b"sourceFrame") => *source_frame,
            (
                WebObject::NavigationAction { .. },
                b"modifierFlags" | b"buttonNumber" | b"shouldPerformDownload",
            ) => 0,
            (WebObject::FrameInfo { main_frame, .. }, b"isMainFrame") => u64::from(*main_frame),
            (WebObject::FrameInfo { request, .. }, b"request") => *request,
            (WebObject::FrameInfo { web_view, .. }, b"webView") => *web_view,
            (WebObject::FrameInfo { origin, .. }, b"securityOrigin") => *origin,
            (WebObject::FrameInfo { request, .. }, b"valueForKey:") => {
                if guest.string_bytes(x[2]).as_deref() == Some(b"request".as_slice()) {
                    *request
                } else {
                    0
                }
            }
            (WebObject::SecurityOrigin { protocol, .. }, b"protocol") => guest.string(protocol)?,
            (WebObject::SecurityOrigin { host, .. }, b"host") => guest.string(host)?,
            (WebObject::SecurityOrigin { port, .. }, b"port") => *port as u64,
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    fn update_controller(
        &mut self,
        controller: u64,
        scripts: Option<Vec<u64>>,
        handlers: Option<Vec<(Vec<u8>, u64)>>,
        guest: &mut dyn ServicesGuest,
    ) {
        if let Some(ServiceObject::Web(WebObject::UserContentController {
            scripts: stored_scripts,
            handlers: stored_handlers,
        })) = guest.object_mut(controller)
        {
            if let Some(scripts) = scripts {
                *stored_scripts = scripts;
            }
            if let Some(handlers) = handlers {
                *stored_handlers = handlers;
            }
        }
        self.scripts_changed(controller, guest);
    }

    /// The guest invoked a decision handler block this module made.
    pub fn decided(&mut self, block: u64, policy: u64) -> bool {
        let Some((view, token)) = self.decisions.remove(&block) else {
            return false;
        };
        let Some(state) = self.views.get_mut(&view) else {
            return true;
        };
        // WKNavigationActionPolicyAllow; Cancel and Download don't load.
        let allow = policy == 1;
        if allow {
            state.waiting = true;
            state.last_activity = Some(Instant::now());
        }
        let id = state.host;
        self.send(Command::Decide { id, token, allow });
        true
    }

    /// The guest invoked a JavaScript dialog's completion handler block:
    /// with nothing for an alert, a `BOOL` for a confirm, and an `NSString`
    /// or nil for a prompt.
    pub fn dialog_answered(&mut self, block: u64, argument: u64, guest: &dyn ServicesGuest) -> bool {
        let Some((view, token, kind)) = self.dialogs.remove(&block) else {
            return false;
        };
        let (accept, text) = match kind {
            DialogKind::Alert => (true, None),
            DialogKind::Confirm => (argument & 0xff != 0, None),
            DialogKind::Prompt => {
                let text = (argument != 0)
                    .then(|| guest.string_bytes(argument))
                    .flatten()
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
                (text.is_some(), text)
            }
        };
        let Some(state) = self.views.get_mut(&view) else {
            return true;
        };
        // The page goes on; wait for what it draws.
        state.awaiting_snapshot = true;
        state.last_activity = Some(Instant::now());
        let id = state.host;
        self.send(Command::AnswerDialog { id, token, accept, text });
        self.send(Command::Snapshot { id });
        true
    }

    /// Sends a key-value observer the property's current value.
    fn notify(
        &mut self,
        view: u64,
        observer: &Observer,
        guest: &mut dyn ServicesGuest,
    ) -> Result<(), String> {
        let state = &self.views[&view].state;
        let new_value = match observer.key.as_slice() {
            b"URL" => match &state.url {
                Some(url) => guest.url(url.as_bytes())?,
                None => 0,
            },
            key => match page_state_value(state, key) {
                Some(value) => guest.plist_object(&value)?,
                None => return Ok(()),
            },
        };
        // The change dictionary WebKit sends: NSKeyValueChangeKindKey
        // (NSKeyValueChangeSetting) and, as the observer asked,
        // NSKeyValueChangeNewKey. A nil new value is left out.
        let mut entries = vec![(b"kind".to_vec(), guest.number(1)?)];
        if observer.options & 1 != 0 && new_value != 0 {
            entries.push((b"new".to_vec(), new_value));
        }
        let change = guest.dictionary(entries)?;
        let key = guest.string(&observer.key)?;
        self.calls.push_back(Call::Message {
            receiver: observer.observer,
            candidates: vec![(
                b"observeValueForKeyPath:ofObject:change:context:",
                vec![key, view, change, observer.context],
            )],
            on_missing: None,
        });
        Ok(())
    }

    /// Updates a view's page state and tells observers of what changed.
    fn update_state(
        &mut self,
        view: u64,
        state: PageState,
        guest: &mut dyn ServicesGuest,
    ) -> Result<(), String> {
        let Some(stored) = self.views.get_mut(&view) else {
            return Ok(());
        };
        let old = std::mem::replace(&mut stored.state, state);
        let new = stored.state.clone();
        let observers = stored.observers.clone();
        for observer in observers {
            let changed = match observer.key.as_slice() {
                b"URL" => old.url != new.url,
                b"title" => old.title != new.title,
                b"estimatedProgress" => old.progress != new.progress,
                b"canGoBack" => old.can_go_back != new.can_go_back,
                b"canGoForward" => old.can_go_forward != new.can_go_forward,
                b"loading" => old.loading != new.loading,
                _ => false,
            };
            if changed {
                self.notify(view, &observer, guest)?;
            }
        }
        Ok(())
    }

    /// Turns the host's events into the app's delegate callbacks and
    /// completion handlers. Returns whether a page's pixels changed.
    pub fn poll(&mut self, guest: &mut dyn ServicesGuest) -> Result<bool, String> {
        let mut drawn = false;
        for event in webview_host::take_events() {
            let Some(&view) = self.hosts.get(&event.id()) else {
                continue;
            };
            if let Some(state) = self.views.get_mut(&view) {
                state.last_activity = Some(Instant::now());
            }
            let navigation_delegate =
                self.views.get(&view).map_or(0, |state| state.navigation_delegate);
            let delegate_call = |selector: &'static [u8], args: Vec<u64>| Call::Message {
                receiver: navigation_delegate,
                candidates: vec![(selector, args)],
                on_missing: None,
            };
            match event {
                Event::Decide {
                    id,
                    token,
                    request,
                    navigation_type,
                    main_frame,
                } => {
                    const SELECTOR: &[u8] =
                        b"webView:decidePolicyForNavigationAction:decisionHandler:";
                    if navigation_delegate == 0
                        || !guest.guest_responds(navigation_delegate, SELECTOR)
                    {
                        self.send(Command::Decide {
                            id,
                            token,
                            allow: true,
                        });
                        continue;
                    }
                    let request_object = request_object(&request, guest)?;
                    let frame = frame_info(view, main_frame, &request.url, guest)?;
                    let action = guest.alloc(ServiceObject::Web(WebObject::NavigationAction {
                        request: request_object,
                        navigation_type: navigation_type as i64,
                        target_frame: frame,
                        source_frame: frame,
                    }))?;
                    let block = guest.host_block()?;
                    self.decisions.insert(block, (view, token));
                    // The host waits for the app now.
                    if let Some(state) = self.views.get_mut(&view) {
                        state.waiting = false;
                    }
                    self.calls
                        .push_back(delegate_call(SELECTOR, vec![view, action, block]));
                }
                Event::Started { state, .. } => {
                    self.update_state(view, state, guest)?;
                    let navigation = guest.alloc(ServiceObject::Web(WebObject::Navigation))?;
                    self.calls.push_back(delegate_call(
                        b"webView:didStartProvisionalNavigation:",
                        vec![view, navigation],
                    ));
                }
                Event::Committed { state, .. } => {
                    self.update_state(view, state, guest)?;
                    let navigation = guest.alloc(ServiceObject::Web(WebObject::Navigation))?;
                    self.calls.push_back(delegate_call(
                        b"webView:didCommitNavigation:",
                        vec![view, navigation],
                    ));
                }
                Event::Finished { state, .. } => {
                    if let Some(stored) = self.views.get_mut(&view) {
                        stored.waiting = false;
                        stored.awaiting_snapshot = true;
                    }
                    self.update_state(view, state, guest)?;
                    let navigation = guest.alloc(ServiceObject::Web(WebObject::Navigation))?;
                    self.calls.push_back(delegate_call(
                        b"webView:didFinishNavigation:",
                        vec![view, navigation],
                    ));
                }
                Event::Failed {
                    provisional,
                    error,
                    state,
                    ..
                } => {
                    if let Some(stored) = self.views.get_mut(&view) {
                        stored.waiting = false;
                    }
                    self.update_state(view, state, guest)?;
                    let navigation = guest.alloc(ServiceObject::Web(WebObject::Navigation))?;
                    let error = error_object(&error.domain, error.code, &error.description, guest)?;
                    let selector: &'static [u8] = if provisional {
                        b"webView:didFailProvisionalNavigation:withError:"
                    } else {
                        b"webView:didFailNavigation:withError:"
                    };
                    self.calls
                        .push_back(delegate_call(selector, vec![view, navigation, error]));
                }
                Event::State { state, .. } => self.update_state(view, state, guest)?,
                Event::Message {
                    name,
                    body,
                    main_frame,
                    url,
                    ..
                } => {
                    let configuration =
                        self.views.get(&view).map_or(0, |state| state.configuration);
                    let controller = match guest.object(configuration) {
                        Some(ServiceObject::Web(WebObject::Configuration {
                            user_content, ..
                        })) => *user_content,
                        _ => 0,
                    };
                    let handler = match guest.object(controller) {
                        Some(ServiceObject::Web(WebObject::UserContentController {
                            handlers,
                            ..
                        })) => handlers
                            .iter()
                            .find(|(handler_name, _)| handler_name.as_slice() == name.as_bytes())
                            .map(|(_, handler)| *handler),
                        _ => None,
                    };
                    let Some(handler) = handler else {
                        continue;
                    };
                    let body = match json_to_plist(&body) {
                        Some(value) => guest.plist_object(&value)?,
                        None => 0,
                    };
                    let name = guest.string(name.as_bytes())?;
                    let frame = frame_info(view, main_frame, &url, guest)?;
                    let message = guest.alloc(ServiceObject::Web(WebObject::ScriptMessage {
                        name,
                        body,
                        web_view: view,
                        frame,
                    }))?;
                    if let Some(stored) = self.views.get_mut(&view) {
                        stored.awaiting_snapshot = true;
                    }
                    self.calls.push_back(Call::Message {
                        receiver: handler,
                        candidates: vec![(
                            b"userContentController:didReceiveScriptMessage:",
                            vec![controller, message],
                        )],
                        on_missing: None,
                    });
                }
                Event::Evaluated { token, result, .. } => {
                    let Some(block) = self.evaluations.remove(&token) else {
                        continue;
                    };
                    if let Some(stored) = self.views.get_mut(&view) {
                        stored.awaiting_snapshot = true;
                    }
                    if block == 0 {
                        continue;
                    }
                    let (value, error) = match result {
                        Ok(value) => (
                            match json_to_plist(&value) {
                                Some(value) => guest.plist_object(&value)?,
                                None => 0,
                            },
                            0,
                        ),
                        Err(description) => {
                            // WKErrorJavaScriptResultTypeIsUnsupported, or
                            // WKErrorJavaScriptExceptionOccurred.
                            let code = if description.contains("unsupported type") { 5 } else { 4 };
                            (0, error_object("WKErrorDomain", code, &description, guest)?)
                        }
                    };
                    if webview_host::tracing() {
                        eprintln!("[ycode-webview] completion {block:#x} result {value:#x} error {error:#x}");
                    }
                    self.calls.push_back(Call::Block {
                        block,
                        args: [value, error, 0],
                    });
                }
                Event::Dialog {
                    id,
                    token,
                    kind,
                    message,
                    default_text,
                    url,
                    main_frame,
                } => {
                    let ui_delegate = self.views.get(&view).map_or(0, |state| state.ui_delegate);
                    let selector: &'static [u8] = match kind {
                        DialogKind::Alert => {
                            b"webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:"
                        }
                        DialogKind::Confirm => {
                            b"webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:"
                        }
                        DialogKind::Prompt => {
                            b"webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:"
                        }
                    };
                    if ui_delegate == 0 || !guest.guest_responds(ui_delegate, selector) {
                        // As WebKit does without a UI delegate: the alert
                        // closes, confirm returns false, prompt null.
                        self.send(Command::AnswerDialog {
                            id,
                            token,
                            accept: false,
                            text: None,
                        });
                        continue;
                    }
                    let message = guest.string(message.as_bytes())?;
                    let frame = frame_info(view, main_frame, &url, guest)?;
                    let block = guest.host_block()?;
                    self.dialogs.insert(block, (view, token, kind));
                    let args = match kind {
                        DialogKind::Prompt => {
                            let default_text = match default_text {
                                Some(text) => guest.string(text.as_bytes())?,
                                None => 0,
                            };
                            vec![view, message, default_text, frame, block]
                        }
                        _ => vec![view, message, frame, block],
                    };
                    self.calls.push_back(Call::Message {
                        receiver: ui_delegate,
                        candidates: vec![(selector, args)],
                        on_missing: None,
                    });
                }
                Event::Snapshot {
                    width,
                    height,
                    rgba,
                    ..
                } => {
                    if let Some(stored) = self.views.get_mut(&view) {
                        stored.content = Some((width, height, rgba));
                        stored.awaiting_snapshot = false;
                        drawn = true;
                        self.drawn = true;
                    }
                }
                Event::Terminated { .. } => {
                    self.calls.push_back(delegate_call(
                        b"webViewWebContentProcessDidTerminate:",
                        vec![view],
                    ));
                }
            }
        }
        Ok(drawn)
    }

    /// Whether a page's pixels changed since the last call.
    pub fn take_drawn(&mut self) -> bool {
        std::mem::take(&mut self.drawn)
    }

    /// Lets a macOS headless run's WebKit work on the main thread.
    pub fn pump(&self, budget: Duration) {
        if self.active()
            && let Ok(engine) = webview_host::engine()
        {
            engine.pump(budget);
        }
    }

    /// Whether any host web view exists.
    pub fn active(&self) -> bool {
        self.views.values().any(|view| view.created)
    }
}

fn set_configuration_part(
    configuration: u64,
    getter: &[u8],
    part: u64,
    guest: &mut dyn ServicesGuest,
) {
    if let Some(ServiceObject::Web(WebObject::Configuration {
        user_content,
        preferences,
        webpage_preferences,
        data_store,
        ..
    })) = guest.object_mut(configuration)
    {
        match getter {
            b"userContentController" => *user_content = part,
            b"preferences" => *preferences = part,
            b"defaultWebpagePreferences" => *webpage_preferences = part,
            _ => *data_store = part,
        }
    }
}

fn request_object(request: &Request, guest: &mut dyn ServicesGuest) -> Result<u64, String> {
    guest.alloc(ServiceObject::Url(UrlObject::Request {
        url: request.url.as_bytes().to_vec(),
        method: if request.method.is_empty() {
            b"GET".to_vec()
        } else {
            request.method.as_bytes().to_vec()
        },
        headers: request
            .headers
            .iter()
            .map(|(name, value)| (name.as_bytes().to_vec(), value.as_bytes().to_vec()))
            .collect(),
        body: request.body.clone().unwrap_or_default(),
        timeout: 60.0,
    }))
}

fn frame_info(
    view: u64,
    main_frame: bool,
    url: &str,
    guest: &mut dyn ServicesGuest,
) -> Result<u64, String> {
    let request = request_object(
        &Request {
            url: url.into(),
            method: "GET".into(),
            ..Request::default()
        },
        guest,
    )?;
    let parsed = url::Url::parse(url).ok();
    let origin = guest.alloc(ServiceObject::Web(WebObject::SecurityOrigin {
        protocol: parsed
            .as_ref()
            .map(|url| url.scheme().as_bytes().to_vec())
            .unwrap_or_default(),
        host: parsed
            .as_ref()
            .and_then(|url| url.host_str())
            .unwrap_or_default()
            .as_bytes()
            .to_vec(),
        port: parsed.as_ref().and_then(|url| url.port()).map_or(0, i64::from),
    }))?;
    guest.alloc(ServiceObject::Web(WebObject::FrameInfo {
        main_frame,
        request,
        web_view: view,
        origin,
    }))
}

fn error_object(
    domain: &str,
    code: i64,
    description: &str,
    guest: &mut dyn ServicesGuest,
) -> Result<u64, String> {
    guest.alloc(ServiceObject::Error {
        domain: domain.as_bytes().to_vec(),
        code,
        description: description.as_bytes().to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_values_become_property_lists() {
        let value = serde_json::json!({"a": [1, 2.5, "x", true, null]});
        let plist = json_to_plist(&value).unwrap();
        let dictionary = plist.as_dictionary().unwrap();
        let items = dictionary["a"].as_array().unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0], plist::Value::Integer(1.into()));
        assert_eq!(items[1], plist::Value::Real(2.5));
        assert_eq!(json_to_plist(&serde_json::Value::Null), None);
    }

    #[test]
    fn block_arguments() {
        assert_eq!(block_argument(b"evaluateJavaScript:completionHandler:"), Some(3));
        assert_eq!(block_argument(b"getAllCookies:"), Some(2));
        assert_eq!(
            block_argument(b"removeDataOfTypes:modifiedSince:completionHandler:"),
            Some(4)
        );
        assert_eq!(block_argument(b"loadRequest:"), None);
    }
}
