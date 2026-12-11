//! Microsoft Edge WebView2 on Windows.
//!
//! WebView2 runs on a thread of its own, a single-threaded COM apartment
//! with a message loop; commands reach it through the thread's message
//! queue. Each web view is a WebView2 controller in a borderless popup
//! window placed off the screens, sized to the simulated screen's pixels
//! and zoomed by its scale so the page's CSS layout has the app view's size
//! in points; `CapturePreview` captures it as PNG. The page's script message
//! handlers are WebKit's `window.webkit.messageHandlers.<name>.postMessage`,
//! which a document-start script forwards to `chrome.webview.postMessage`.
//! A navigation's `NavigationStarting` is deferred until the app's
//! navigation delegate decides, and a JavaScript dialog's
//! `ScriptDialogOpening` until the app's UI delegate answers it. Taps,
//! scrolling, and typing go into the page as DOM events through JavaScript.
//!
//! The WebView2 runtime ships with Windows 11 and current Windows 10. Ycode
//! doesn't link Microsoft's loader: it loads `WebView2Loader.dll` (next to
//! `ycode.exe`, or on the search path) when the first web view is made, and
//! reports web views unavailable without it.
//!
//! Untested: this compiles for x86-64 Windows but hasn't run on Windows.

use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    ffi::c_void,
    sync::{Mutex, OnceLock, mpsc},
    time::Duration,
};

use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CapturePreviewCompletedHandler,
    ContentLoadingEventHandler, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DocumentTitleChangedEventHandler,
    ExecuteScriptCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    HistoryChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    ProcessFailedEventHandler, ScriptDialogOpeningEventHandler, SourceChangedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
};
use windows::{
    Win32::{
        Foundation::{HGLOBAL, HWND, LPARAM, RECT, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, IStream, STREAM_SEEK_SET, StructuredStorage::CreateStreamOnHGlobal},
            LibraryLoader::{GetProcAddress, LoadLibraryW},
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Threading::GetCurrentThreadId,
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, MSG, PostThreadMessageW,
            SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos, ShowWindow,
            TranslateMessage, WM_APP, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
    core::{HSTRING, Interface, PCWSTR, PWSTR, w},
};

use super::{
    Command, DialogKind, Engine, Event, LoadError, NavigationType, PageState, Request, Settings, TouchPhase,
    report,
};

/// `CreateCoreWebView2EnvironmentWithOptions` from WebView2Loader.dll.
type CreateEnvironment = unsafe extern "system" fn(
    PCWSTR,
    PCWSTR,
    *mut c_void,
    *mut c_void,
) -> windows::core::HRESULT;

struct View {
    window: HWND,
    controller: ICoreWebView2Controller,
    web_view: ICoreWebView2,
    size: (f64, f64),
    scale: f64,
    settings: Settings,
    script_ids: Vec<String>,
    /// Navigations waiting for the app's decision, by token: their URLs.
    /// WebView2 decides `NavigationStarting` synchronously, so such a
    /// navigation is cancelled and started again once the app allows it.
    decisions: BTreeMap<u64, String>,
    /// URLs the app allowed, which navigate without asking again.
    approved: Vec<String>,
    /// Loads the app started itself, which WebKit also asks the delegate
    /// about; WebView2 goes ahead with them.
    own_loads: usize,
    /// JavaScript dialogs waiting for the app's answer, by token, with the
    /// deferral that holds the page.
    dialogs: BTreeMap<u64, (ICoreWebView2ScriptDialogOpeningEventArgs, ICoreWebView2Deferral)>,
    snapshot_in_flight: bool,
    snapshot_again: bool,
    touch: Option<(f64, f64, bool)>,
    progress: f64,
    /// HTML the app loaded with an http(s) base URL, by that URL without its
    /// fragment: WebView2 navigates to the URL and answers its request with
    /// the HTML, so the page has the base URL as WebKit gives it.
    html_pages: Vec<(String, String)>,
}

thread_local! {
    static ENVIRONMENT: RefCell<Option<ICoreWebView2Environment>> = const { RefCell::new(None) };
    static VIEWS: RefCell<BTreeMap<u64, View>> = const { RefCell::new(BTreeMap::new()) };
}

static PENDING: Mutex<VecDeque<Command>> = Mutex::new(VecDeque::new());
static THREAD: OnceLock<u32> = OnceLock::new();
static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn start() -> Result<Box<dyn Engine>, String> {
    let create = unsafe {
        let library = LoadLibraryW(w!("WebView2Loader.dll")).map_err(|_| {
            "WebView2Loader.dll wasn't found next to ycode.exe or on the search path; web views need it and the WebView2 runtime.".to_owned()
        })?;
        let address = GetProcAddress(library, windows::core::s!("CreateCoreWebView2EnvironmentWithOptions"))
            .ok_or("WebView2Loader.dll has no CreateCoreWebView2EnvironmentWithOptions.")?;
        std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateEnvironment>(address)
    };
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("ycode-webview2".into())
        .spawn(move || run_thread(create, ready_tx))
        .map_err(|error| format!("The WebView2 thread could not start: {error}"))?;
    match ready_rx.recv_timeout(Duration::from_secs(30)) {
        Ok(Ok(())) => Ok(Box::new(WebView2)),
        Ok(Err(error)) => Err(error),
        Err(_) => Err("The WebView2 runtime did not start.".into()),
    }
}

fn run_thread(create: CreateEnvironment, ready: mpsc::Sender<Result<(), String>>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = THREAD.set(GetCurrentThreadId());
        let ready_on_create = ready.clone();
        let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |result, environment| {
                match (result, environment) {
                    (Ok(()), Some(environment)) => {
                        ENVIRONMENT.with(|slot| *slot.borrow_mut() = Some(environment));
                        let _ = ready_on_create.send(Ok(()));
                    }
                    (result, _) => {
                        let _ = ready_on_create.send(Err(format!(
                            "The WebView2 runtime isn't available ({result:?}); install it from Microsoft's site."
                        )));
                    }
                }
                Ok(())
            },
        ));
        let result = create(PCWSTR::null(), PCWSTR::null(), std::ptr::null_mut(), handler.as_raw());
        if result.is_err() {
            let _ = ready.send(Err(format!(
                "The WebView2 runtime isn't available ({result:?}); install it from Microsoft's site."
            )));
            return;
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if message.hwnd.is_invalid() && message.message == WM_APP {
                drain();
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

struct WebView2;

impl Engine for WebView2 {
    fn send(&self, command: Command) {
        if let Ok(mut pending) = PENDING.lock() {
            pending.push_back(command);
        }
        if let Some(&thread) = THREAD.get() {
            unsafe {
                let _ = PostThreadMessageW(thread, WM_APP, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn drain() {
    // The lock is released before each command runs.
    #[allow(clippy::while_let_loop)]
    loop {
        let Some(command) = PENDING.lock().ok().and_then(|mut pending| pending.pop_front()) else {
            break;
        };
        run(command);
    }
}

fn take_string(value: PWSTR) -> Option<String> {
    if value.is_null() {
        return None;
    }
    Some(webview2_com::take_pwstr(value))
}

fn state_of(web_view: &ICoreWebView2, progress: f64) -> PageState {
    unsafe {
        let mut source = PWSTR::null();
        let _ = web_view.Source(&mut source);
        let mut title = PWSTR::null();
        let _ = web_view.DocumentTitle(&mut title);
        let mut back = windows::core::BOOL(0);
        let _ = web_view.CanGoBack(&mut back);
        let mut forward = windows::core::BOOL(0);
        let _ = web_view.CanGoForward(&mut forward);
        PageState {
            url: take_string(source),
            title: take_string(title),
            loading: progress < 1.0,
            progress,
            can_go_back: back.as_bool(),
            can_go_forward: forward.as_bool(),
        }
    }
}

thread_local! {
    /// Commands for views WebView2 is still making, which it does
    /// asynchronously: they run once the view exists.
    static WAITING: RefCell<BTreeMap<u64, Vec<Command>>> = const { RefCell::new(BTreeMap::new()) };
}

fn with_view<R>(id: u64, f: impl FnOnce(&mut View) -> R) -> Option<R> {
    VIEWS.with(|views| views.borrow_mut().get_mut(&id).map(f))
}

/// A URL without its `#fragment`, which requests don't carry.
fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(page, _)| page)
}

fn view_state(id: u64) -> PageState {
    with_view(id, |view| state_of(&view.web_view, view.progress)).unwrap_or_default()
}

fn pixels(size: (f64, f64), scale: f64) -> (i32, i32) {
    (
        (size.0 * scale).round().max(1.0) as i32,
        (size.1 * scale).round().max(1.0) as i32,
    )
}

fn run(command: Command) {
    let id = command.id();
    match command {
        Command::Create { id, width, height, scale, settings } => {
            WAITING.with(|waiting| {
                waiting.borrow_mut().entry(id).or_default();
            });
            if let Err(error) = create(id, width, height, scale, settings) {
                WAITING.with(|waiting| waiting.borrow_mut().remove(&id));
                report(Event::Failed {
                    id,
                    provisional: true,
                    error: LoadError {
                        domain: "WKErrorDomain".into(),
                        code: 1,
                        description: error,
                        url: String::new(),
                    },
                    state: PageState::default(),
                });
            }
        }
        Command::Destroy { id } => {
            WAITING.with(|waiting| waiting.borrow_mut().remove(&id));
            if let Some(view) = VIEWS.with(|views| views.borrow_mut().remove(&id)) {
                unsafe {
                    for (_, deferral) in view.dialogs.values() {
                        let _ = deferral.Complete();
                    }
                    let _ = view.controller.Close();
                    let _ = DestroyWindow(view.window);
                }
            }
        }
        command => {
            let waiting = WAITING.with(|waiting| match waiting.borrow_mut().get_mut(&id) {
                Some(queue) => {
                    queue.push(command);
                    None
                }
                None => Some(command),
            });
            if let Some(command) = waiting {
                with_view(id, |view| command_for(view, id, command));
            }
        }
    }
}

/// Runs the commands that came while view `id` was being made.
fn release_waiting(id: u64) {
    let mut commands = WAITING.with(|waiting| waiting.borrow_mut().remove(&id)).unwrap_or_default();
    // Scripts and the user agent apply to documents made after them, so they
    // go before the loads that came with them.
    commands.sort_by_key(|command| !matches!(command, Command::Scripts { .. } | Command::SetUserAgent { .. }));
    for command in commands {
        with_view(id, |view| command_for(view, id, command));
    }
}

fn command_for(view: &mut View, id: u64, command: Command) {
    let web_view = view.web_view.clone();
    unsafe {
        match command {
            Command::Resize { width, height, scale, .. } => {
                view.size = (width, height);
                view.scale = scale;
                let (w, h) = pixels(view.size, scale);
                let _ = SetWindowPos(view.window, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = view.controller.SetBounds(RECT { left: 0, top: 0, right: w, bottom: h });
                let _ = view.controller.SetZoomFactor(scale);
                request_snapshot(view, id);
            }
            Command::LoadHtml { html, base_url, .. } => {
                view.own_loads += 1;
                match base_url.filter(|url| url.starts_with("http://") || url.starts_with("https://")) {
                    // NavigateToString pages are about:blank documents, so
                    // an http(s) base URL is navigated to instead and its
                    // request answered with the HTML.
                    Some(url) => {
                        let page = without_fragment(&url).to_owned();
                        let _ = web_view
                            .AddWebResourceRequestedFilter(&HSTRING::from(page.as_str()), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT);
                        view.html_pages.retain(|(known, _)| *known != page);
                        view.html_pages.push((page, html));
                        let result = web_view.Navigate(&HSTRING::from(url));
                        super::trace(format_args!("Navigate to the HTML's base URL {result:?}"));
                    }
                    None => {
                        let result = web_view.NavigateToString(&HSTRING::from(html));
                        super::trace(format_args!("NavigateToString {result:?}"));
                    }
                }
            }
            Command::LoadRequest { request, .. } => {
                if !view.settings.network && super::needs_network(&request.url) {
                    report(Event::Failed {
                        id,
                        provisional: true,
                        error: super::offline_error(&request.url),
                        state: state_of(&web_view, view.progress),
                    });
                    return;
                }
                // Methods, headers, and bodies other than a GET's aren't
                // passed on yet.
                view.own_loads += 1;
                let _ = web_view.Navigate(&HSTRING::from(request.url));
            }
            Command::LoadFile { url, .. } => {
                view.own_loads += 1;
                let _ = web_view.Navigate(&HSTRING::from(url));
            }
            Command::Evaluate { script, token, .. } => evaluate(view, id, &script, Some(token)),
            Command::GoBack { .. } => {
                let _ = web_view.GoBack();
            }
            Command::GoForward { .. } => {
                let _ = web_view.GoForward();
            }
            Command::Reload { .. } => {
                let _ = web_view.Reload();
            }
            Command::Stop { .. } => {
                let _ = web_view.Stop();
            }
            Command::Decide { token, allow, .. } => {
                if let Some(url) = view.decisions.remove(&token)
                    && allow
                {
                    view.approved.push(url.clone());
                    let _ = web_view.Navigate(&HSTRING::from(url));
                }
            }
            Command::AnswerDialog { token, accept, text, .. } => {
                if let Some((args, deferral)) = view.dialogs.remove(&token) {
                    if accept {
                        if let Some(text) = text {
                            let _ = args.SetResultText(&HSTRING::from(text));
                        }
                        let _ = args.Accept();
                    }
                    let _ = deferral.Complete();
                }
            }
            Command::Scripts { scripts, handlers, .. } => {
                view.settings.scripts = scripts;
                view.settings.handlers = handlers;
                install_scripts(view, id);
                // WebView2 runs added scripts only in documents made after
                // them; WebKit's message handlers work in the open page at
                // once, so run the bridge and the start scripts there too.
                let mut now = vec![bridge_script(&view.settings.handlers)];
                now.extend(view.settings.scripts.iter().filter(|script| script.at_start).map(|script| script.source.clone()));
                for source in now {
                    evaluate(view, id, &source, None);
                }
            }
            Command::SetUserAgent { user_agent, .. } => {
                if let Ok(settings) = web_view.Settings()
                    && let Ok(settings) = settings.cast::<ICoreWebView2Settings2>()
                {
                    let _ = settings.SetUserAgent(&HSTRING::from(user_agent.unwrap_or_default()));
                }
            }
            Command::Touch { phase, x, y, .. } => touch(view, id, phase, x, y),
            Command::Type { text, .. } => evaluate(view, id, &super::type_script(&text), None),
            Command::Key { key, .. } => evaluate(view, id, &super::key_script(&key), None),
            Command::Snapshot { .. } => request_snapshot(view, id),
            Command::Create { .. } | Command::Destroy { .. } => {}
        }
    }
}

fn touch(view: &mut View, id: u64, phase: TouchPhase, x: f64, y: f64) {
    match phase {
        TouchPhase::Began => view.touch = Some((x, y, false)),
        TouchPhase::Moved => {
            if let Some((last_x, last_y, dragging)) = view.touch {
                let (dx, dy) = (x - last_x, y - last_y);
                if dragging || dx.hypot(dy) > 8.0 {
                    evaluate(view, id, &super::scroll_script(dx, dy), None);
                    view.touch = Some((x, y, true));
                }
            }
        }
        TouchPhase::Ended => {
            if let Some((_, _, false)) = view.touch.take() {
                evaluate(view, id, &super::click_script(x, y), None);
            }
        }
        TouchPhase::Cancelled => view.touch = None,
    }
}

fn evaluate(view: &mut View, id: u64, script: &str, token: Option<u64>) {
    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
        if let Some(token) = token {
            let result = match result {
                Ok(()) => Ok(serde_json::from_str(&json).unwrap_or(serde_json::Value::Null)),
                Err(error) => Err(format!("A JavaScript exception occurred: {error}")),
            };
            report(Event::Evaluated { id, token, result });
        }
        with_view(id, |view| request_snapshot(view, id));
        Ok(())
    }));
    unsafe {
        let _ = view.web_view.ExecuteScript(&HSTRING::from(script), &handler);
    }
}

fn request_snapshot(view: &mut View, id: u64) {
    if view.snapshot_in_flight {
        view.snapshot_again = true;
        return;
    }
    let Ok(stream) = (unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) }) else {
        return;
    };
    view.snapshot_in_flight = true;
    let captured = stream.clone();
    let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
        if result.is_ok()
            && let Some(png) = stream_bytes(&captured)
            && let Ok(image) = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        {
            let image = image.to_rgba8();
            let (width, height) = image.dimensions();
            let mut rgba = image.into_raw();
            for pixel in rgba.as_chunks_mut::<4>().0 {
                let alpha = u16::from(pixel[3]);
                for channel in &mut pixel[..3] {
                    *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
                }
            }
            report(Event::Snapshot { id, width, height, rgba });
        }
        let again = with_view(id, |view| {
            view.snapshot_in_flight = false;
            std::mem::take(&mut view.snapshot_again)
        });
        if again == Some(true) {
            with_view(id, |view| request_snapshot(view, id));
        }
        Ok(())
    }));
    unsafe {
        if view
            .web_view
            .CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler)
            .is_err()
        {
            view.snapshot_in_flight = false;
        }
    }
}

fn stream_bytes(stream: &IStream) -> Option<Vec<u8>> {
    unsafe {
        let memory = windows::Win32::System::Com::StructuredStorage::GetHGlobalFromStream(stream).ok()?;
        let size = GlobalSize(memory);
        let data = GlobalLock(memory);
        if data.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(data.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(memory);
        Some(bytes)
    }
}

/// WebKit's script message handler API on top of WebView2's web messages.
fn bridge_script(handlers: &[String]) -> String {
    let names = serde_json::to_string(handlers).unwrap_or_else(|_| "[]".into());
    format!(
        "(function(){{var h={{}};{names}.forEach(function(n){{h[n]={{postMessage:function(b){{\
         window.chrome.webview.postMessage(JSON.stringify({{name:n,body:b===undefined?null:b}}));}}}};}});\
         window.webkit=window.webkit||{{}};window.webkit.messageHandlers=h;}})();"
    )
}

fn install_scripts(view: &mut View, id: u64) {
    unsafe {
        for script_id in view.script_ids.drain(..) {
            let _ = view.web_view.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(script_id));
        }
        let mut sources = vec![bridge_script(&view.settings.handlers)];
        for script in &view.settings.scripts {
            sources.push(if script.at_start {
                script.source.clone()
            } else {
                format!(
                    "document.addEventListener('DOMContentLoaded',function(){{{}}});",
                    script.source
                )
            });
        }
        for source in sources {
            let handler = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                move |_, script_id| {
                    with_view(id, |view| view.script_ids.push(script_id));
                    Ok(())
                },
            ));
            let _ = view
                .web_view
                .AddScriptToExecuteOnDocumentCreated(&HSTRING::from(source), &handler);
        }
    }
}

fn create(id: u64, width: f64, height: f64, scale: f64, settings: Settings) -> Result<(), String> {
    let environment = ENVIRONMENT
        .with(|slot| slot.borrow().clone())
        .ok_or("The WebView2 environment isn't ready.")?;
    let (w, h) = pixels((width, height), scale);
    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Ycode web view"),
            WS_POPUP,
            -32000,
            -32000,
            w,
            h,
            None,
            None,
            None,
            None,
        )
    }
    .map_err(|error| format!("The web view's window could not be made: {error}"))?;
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
    }
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
        let Some(controller) = controller.filter(|_| result.is_ok()) else {
            WAITING.with(|waiting| waiting.borrow_mut().remove(&id));
            report(Event::Failed {
                id,
                provisional: true,
                error: LoadError {
                    domain: "WKErrorDomain".into(),
                    code: 1,
                    description: format!("WebView2 could not make a web view ({result:?})."),
                    url: String::new(),
                },
                state: PageState::default(),
            });
            return Ok(());
        };
        unsafe {
            controller.SetBounds(RECT { left: 0, top: 0, right: w, bottom: h })?;
            controller.SetZoomFactor(scale)?;
            controller.SetIsVisible(true)?;
            let web_view = controller.CoreWebView2()?;
            let web_settings = web_view.Settings()?;
            web_settings.SetIsScriptEnabled(settings.javascript)?;
            web_settings.SetIsWebMessageEnabled(true)?;
            web_settings.SetAreDefaultScriptDialogsEnabled(false)?;
            if let Some(agent) = &settings.user_agent
                && let Ok(settings2) = web_settings.cast::<ICoreWebView2Settings2>()
            {
                let _ = settings2.SetUserAgent(&HSTRING::from(agent.as_str()));
            }
            connect(&web_view, id)?;
            let mut view = View {
                window,
                controller,
                web_view,
                size: (width, height),
                scale,
                settings,
                script_ids: Vec::new(),
                decisions: BTreeMap::new(),
                dialogs: BTreeMap::new(),
                approved: Vec::new(),
                own_loads: 0,
                snapshot_in_flight: false,
                snapshot_again: false,
                touch: None,
                progress: 0.0,
                html_pages: Vec::new(),
            };
            install_scripts(&mut view, id);
            VIEWS.with(|views| views.borrow_mut().insert(id, view));
        }
        release_waiting(id);
        // Commands for this view that came while it was being made.
        drain();
        Ok(())
    }));
    unsafe { environment.CreateCoreWebView2Controller(window, &handler) }
        .map_err(|error| format!("WebView2 could not make a web view: {error}"))
}

fn connect(web_view: &ICoreWebView2, id: u64) -> windows::core::Result<()> {
    let mut token = 0_i64;
    unsafe {
        web_view.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                super::trace(format_args!("NavigationStarting {id}"));
                let Some(args) = args else { return Ok(()) };
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                let url = take_string(uri).unwrap_or_default();
                let (network, own_html) = with_view(id, |view| {
                    let page = without_fragment(&url);
                    (view.settings.network, view.html_pages.iter().any(|(known, _)| known == page))
                })
                .unwrap_or((true, false));
                if !network && !own_html && super::needs_network(&url) {
                    args.SetCancel(true)?;
                    report(Event::Failed {
                        id,
                        provisional: true,
                        error: super::offline_error(&url),
                        state: view_state(id),
                    });
                    return Ok(());
                }
                let navigation_type = args
                    .cast::<ICoreWebView2NavigationStartingEventArgs3>()
                    .ok()
                    .and_then(|args| {
                        let mut kind = COREWEBVIEW2_NAVIGATION_KIND::default();
                        args.NavigationKind(&mut kind).ok()?;
                        Some(match kind {
                            COREWEBVIEW2_NAVIGATION_KIND_RELOAD => NavigationType::Reload,
                            COREWEBVIEW2_NAVIGATION_KIND_BACK_OR_FORWARD => NavigationType::BackForward,
                            _ => NavigationType::Other,
                        })
                    })
                    .unwrap_or(NavigationType::Other);
                let mut user = windows::core::BOOL(0);
                let _ = args.IsUserInitiated(&mut user);
                let navigation_type = if navigation_type == NavigationType::Other && user.as_bool() {
                    NavigationType::LinkActivated
                } else {
                    navigation_type
                };
                // The app's own loads, history moves, and navigations it
                // already allowed go ahead; others wait for its decision.
                let token = NEXT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let go_ahead = with_view(id, |view| {
                    if let Some(index) = view.approved.iter().position(|approved| *approved == url) {
                        view.approved.remove(index);
                        return true;
                    }
                    if view.own_loads > 0 || navigation_type == NavigationType::BackForward {
                        view.own_loads = view.own_loads.saturating_sub(1);
                        return true;
                    }
                    view.decisions.insert(token, url.clone());
                    false
                })
                .unwrap_or(true);
                if go_ahead {
                    with_view(id, |view| view.progress = 0.1);
                    report(Event::Started { id, state: view_state(id) });
                    return Ok(());
                }
                args.SetCancel(true)?;
                report(Event::Decide {
                    id,
                    token,
                    request: Request {
                        url,
                        method: "GET".into(),
                        headers: Vec::new(),
                        body: None,
                    },
                    navigation_type,
                    main_frame: true,
                });
                Ok(())
            })),
            &mut token,
        )?;
        web_view.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new(move |_, _| {
                with_view(id, |view| view.progress = 0.5);
                report(Event::Committed { id, state: view_state(id) });
                Ok(())
            })),
            &mut token,
        )?;
        web_view.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                super::trace(format_args!("NavigationCompleted {id}"));
                with_view(id, |view| view.progress = 1.0);
                let state = view_state(id);
                let mut success = windows::core::BOOL(1);
                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                if let Some(args) = &args {
                    let _ = args.IsSuccess(&mut success);
                    let _ = args.WebErrorStatus(&mut status);
                }
                if success.as_bool() {
                    report(Event::Finished { id, state });
                    with_view(id, |view| request_snapshot(view, id));
                } else {
                    report(Event::Failed {
                        id,
                        provisional: false,
                        error: LoadError {
                            domain: "NSURLErrorDomain".into(),
                            code: -1000 - i64::from(status.0),
                            description: format!("The page didn't load (WebView2 error {}).", status.0),
                            url: state.url.clone().unwrap_or_default(),
                        },
                        state,
                    });
                }
                Ok(())
            })),
            &mut token,
        )?;
        // Same-document changes such as `location.hash` move the source
        // and the history without a navigation.
        web_view.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut uri = PWSTR::null();
                args.Request()?.Uri(&mut uri)?;
                let url = take_string(uri).unwrap_or_default();
                let page = without_fragment(&url).to_owned();
                let Some(html) = with_view(id, |view| {
                    view.html_pages.iter().find(|(known, _)| *known == page).map(|(_, html)| html.clone())
                })
                .flatten() else {
                    return Ok(());
                };
                let Some(environment) = ENVIRONMENT.with(|slot| slot.borrow().clone()) else {
                    return Ok(());
                };
                let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
                let bytes = html.as_bytes();
                stream.Write(bytes.as_ptr().cast(), bytes.len() as u32, None).ok()?;
                stream.Seek(0, STREAM_SEEK_SET, None)?;
                let response = environment.CreateWebResourceResponse(
                    &stream,
                    200,
                    w!("OK"),
                    w!("Content-Type: text/html; charset=utf-8"),
                )?;
                args.SetResponse(&response)?;
                Ok(())
            })),
            &mut token,
        )?;
        web_view.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |_, _| {
                report(Event::State { id, state: view_state(id) });
                Ok(())
            })),
            &mut token,
        )?;
        web_view.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                report(Event::State { id, state: view_state(id) });
                Ok(())
            })),
            &mut token,
        )?;
        web_view.add_DocumentTitleChanged(
            &DocumentTitleChangedEventHandler::create(Box::new(move |_, _| {
                report(Event::State { id, state: view_state(id) });
                Ok(())
            })),
            &mut token,
        )?;
        web_view.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut message = PWSTR::null();
                args.TryGetWebMessageAsString(&mut message)?;
                let text = take_string(message).unwrap_or_default();
                if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&text) {
                    let name = map.get("name").and_then(|name| name.as_str()).unwrap_or_default().to_owned();
                    let body = map.get("body").cloned().unwrap_or(serde_json::Value::Null);
                    report(Event::Message {
                        id,
                        name,
                        body,
                        main_frame: true,
                        url: view_state(id).url.unwrap_or_default(),
                    });
                    with_view(id, |view| request_snapshot(view, id));
                }
                Ok(())
            })),
            &mut token,
        )?;
        // With the default dialogs off, `alert`, `confirm`, and `prompt`
        // raise ScriptDialogOpening; a deferral holds the page until the
        // app answers. A dialog that isn't accepted is cancelled.
        web_view.add_ScriptDialogOpening(
            &ScriptDialogOpeningEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_SCRIPT_DIALOG_KIND::default();
                args.Kind(&mut kind)?;
                let kind = match kind {
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT => DialogKind::Alert,
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM => DialogKind::Confirm,
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT => DialogKind::Prompt,
                    // iOS has no "leave this page?" dialog: the page leaves.
                    _ => return args.Accept(),
                };
                let mut message = PWSTR::null();
                args.Message(&mut message)?;
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                let default_text = if kind == DialogKind::Prompt {
                    let mut text = PWSTR::null();
                    args.DefaultText(&mut text)?;
                    take_string(text)
                } else {
                    None
                };
                let deferral = args.GetDeferral()?;
                let token = NEXT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if with_view(id, |view| view.dialogs.insert(token, (args.clone(), deferral.clone()))).is_none() {
                    return deferral.Complete();
                }
                report(Event::Dialog {
                    id,
                    token,
                    kind,
                    message: take_string(message).unwrap_or_default(),
                    default_text,
                    url: take_string(uri).unwrap_or_default(),
                    main_frame: true,
                });
                Ok(())
            })),
            &mut token,
        )?;
        // WebKit tells the navigation delegate when the web content process
        // ends; WebView2's counterpart is a render process that exited.
        web_view.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                args.ProcessFailedKind(&mut kind)?;
                super::trace(format_args!("ProcessFailed {id} kind {}", kind.0));
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                    || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                {
                    report(Event::Terminated { id });
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}
