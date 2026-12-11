//! WebKitGTK on Linux.
//!
//! Ycode loads GTK 3 and WebKitGTK (`libwebkit2gtk-4.1.so.0`, or the older
//! `libwebkit2gtk-4.0.so.37`) with `dlopen` the first time an app makes a
//! web view, so it starts and runs other apps on hosts without them. Each
//! web view lives in a `GtkOffscreenWindow` sized to the simulated screen's
//! pixels, with the page zoomed by the screen's scale so its CSS layout has
//! the app view's size in points; `webkit_web_view_get_snapshot` captures it.
//! GTK runs on a thread of its own: commands reach it through `g_idle_add`,
//! and its signal handlers report events. Taps, scrolling, and typing go
//! into the page as DOM events through JavaScript, since an offscreen
//! window gets no input from the window system. GTK needs a display
//! (X11 or Wayland); without one web views report that they're unavailable.
//!
//! Untested: this compiles for x86-64 Linux but hasn't run on a Linux host.

use std::{
    collections::{BTreeMap, VecDeque},
    ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
    ptr,
    sync::{Mutex, OnceLock, mpsc},
    time::Duration,
};

use super::{
    Command, DialogKind, Engine, Event, LoadError, NavigationType, PageState, Request, Settings, TouchPhase,
    report,
};

type Pointer = *mut c_void;
type GCallback = unsafe extern "C" fn();

/// The GTK, WebKitGTK, GLib, and cairo functions Ycode calls.
#[allow(non_snake_case)]
struct Api {
    gtk_init_check: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) -> c_int,
    gtk_offscreen_window_new: unsafe extern "C" fn() -> Pointer,
    gtk_container_add: unsafe extern "C" fn(Pointer, Pointer),
    gtk_widget_set_size_request: unsafe extern "C" fn(Pointer, c_int, c_int),
    gtk_window_resize: unsafe extern "C" fn(Pointer, c_int, c_int),
    gtk_widget_show_all: unsafe extern "C" fn(Pointer),
    gtk_widget_destroy: unsafe extern "C" fn(Pointer),
    g_main_context_iteration: unsafe extern "C" fn(Pointer, c_int) -> c_int,
    g_idle_add: unsafe extern "C" fn(unsafe extern "C" fn(Pointer) -> c_int, Pointer) -> c_uint,
    g_timeout_add: unsafe extern "C" fn(c_uint, unsafe extern "C" fn(Pointer) -> c_int, Pointer) -> c_uint,
    g_signal_connect_data:
        unsafe extern "C" fn(Pointer, *const c_char, GCallback, Pointer, Pointer, c_int) -> u64,
    g_object_ref: unsafe extern "C" fn(Pointer) -> Pointer,
    g_object_unref: unsafe extern "C" fn(Pointer),
    g_free: unsafe extern "C" fn(Pointer),
    g_error_free: unsafe extern "C" fn(Pointer),
    webkit_user_content_manager_new: unsafe extern "C" fn() -> Pointer,
    webkit_web_view_new_with_user_content_manager: unsafe extern "C" fn(Pointer) -> Pointer,
    webkit_user_content_manager_register_script_message_handler:
        unsafe extern "C" fn(Pointer, *const c_char) -> c_int,
    webkit_user_content_manager_unregister_script_message_handler:
        unsafe extern "C" fn(Pointer, *const c_char),
    webkit_user_script_new: unsafe extern "C" fn(
        *const c_char,
        c_int,
        c_int,
        *const *const c_char,
        *const *const c_char,
    ) -> Pointer,
    webkit_user_script_unref: unsafe extern "C" fn(Pointer),
    webkit_user_content_manager_add_script: unsafe extern "C" fn(Pointer, Pointer),
    webkit_user_content_manager_remove_all_scripts: unsafe extern "C" fn(Pointer),
    webkit_web_view_get_settings: unsafe extern "C" fn(Pointer) -> Pointer,
    webkit_settings_set_enable_javascript: unsafe extern "C" fn(Pointer, c_int),
    webkit_settings_set_user_agent: unsafe extern "C" fn(Pointer, *const c_char),
    webkit_web_view_set_zoom_level: unsafe extern "C" fn(Pointer, f64),
    webkit_web_view_load_html: unsafe extern "C" fn(Pointer, *const c_char, *const c_char),
    webkit_web_view_load_uri: unsafe extern "C" fn(Pointer, *const c_char),
    webkit_web_view_go_back: unsafe extern "C" fn(Pointer),
    webkit_web_view_go_forward: unsafe extern "C" fn(Pointer),
    webkit_web_view_reload: unsafe extern "C" fn(Pointer),
    webkit_web_view_stop_loading: unsafe extern "C" fn(Pointer),
    webkit_web_view_can_go_back: unsafe extern "C" fn(Pointer) -> c_int,
    webkit_web_view_can_go_forward: unsafe extern "C" fn(Pointer) -> c_int,
    webkit_web_view_is_loading: unsafe extern "C" fn(Pointer) -> c_int,
    webkit_web_view_get_uri: unsafe extern "C" fn(Pointer) -> *const c_char,
    webkit_web_view_get_title: unsafe extern "C" fn(Pointer) -> *const c_char,
    webkit_web_view_get_estimated_load_progress: unsafe extern "C" fn(Pointer) -> f64,
    webkit_web_view_run_javascript:
        unsafe extern "C" fn(Pointer, *const c_char, Pointer, Pointer, Pointer),
    webkit_web_view_run_javascript_finish: unsafe extern "C" fn(Pointer, Pointer, *mut Pointer) -> Pointer,
    webkit_javascript_result_get_js_value: unsafe extern "C" fn(Pointer) -> Pointer,
    webkit_javascript_result_unref: unsafe extern "C" fn(Pointer),
    jsc_value_to_json: unsafe extern "C" fn(Pointer, c_uint) -> *mut c_char,
    jsc_value_is_undefined: unsafe extern "C" fn(Pointer) -> c_int,
    webkit_web_view_get_snapshot: unsafe extern "C" fn(Pointer, c_int, c_int, Pointer, Pointer, Pointer),
    webkit_web_view_get_snapshot_finish: unsafe extern "C" fn(Pointer, Pointer, *mut Pointer) -> Pointer,
    webkit_policy_decision_use: unsafe extern "C" fn(Pointer),
    webkit_policy_decision_ignore: unsafe extern "C" fn(Pointer),
    webkit_navigation_policy_decision_get_navigation_action: unsafe extern "C" fn(Pointer) -> Pointer,
    webkit_navigation_action_get_request: unsafe extern "C" fn(Pointer) -> Pointer,
    webkit_navigation_action_get_navigation_type: unsafe extern "C" fn(Pointer) -> c_int,
    webkit_uri_request_get_uri: unsafe extern "C" fn(Pointer) -> *const c_char,
    webkit_uri_request_get_http_method: unsafe extern "C" fn(Pointer) -> *const c_char,
    webkit_script_dialog_ref: unsafe extern "C" fn(Pointer) -> Pointer,
    webkit_script_dialog_unref: unsafe extern "C" fn(Pointer),
    webkit_script_dialog_close: unsafe extern "C" fn(Pointer),
    webkit_script_dialog_get_dialog_type: unsafe extern "C" fn(Pointer) -> c_int,
    webkit_script_dialog_get_message: unsafe extern "C" fn(Pointer) -> *const c_char,
    webkit_script_dialog_confirm_set_confirmed: unsafe extern "C" fn(Pointer, c_int),
    webkit_script_dialog_prompt_get_default_text: unsafe extern "C" fn(Pointer) -> *const c_char,
    webkit_script_dialog_prompt_set_text: unsafe extern "C" fn(Pointer, *const c_char),
    cairo_surface_flush: unsafe extern "C" fn(Pointer),
    cairo_image_surface_get_data: unsafe extern "C" fn(Pointer) -> *mut u8,
    cairo_image_surface_get_width: unsafe extern "C" fn(Pointer) -> c_int,
    cairo_image_surface_get_height: unsafe extern "C" fn(Pointer) -> c_int,
    cairo_image_surface_get_stride: unsafe extern "C" fn(Pointer) -> c_int,
    cairo_surface_destroy: unsafe extern "C" fn(Pointer),
}

unsafe impl Send for Api {}
unsafe impl Sync for Api {}

const RTLD_NOW: c_int = 2;
const RTLD_GLOBAL: c_int = 0x100;

fn open(names: &[&str]) -> Option<Pointer> {
    names.iter().find_map(|name| {
        let name = CString::new(*name).ok()?;
        let handle = unsafe { libc::dlopen(name.as_ptr(), RTLD_NOW | RTLD_GLOBAL) };
        (!handle.is_null()).then_some(handle)
    })
}

impl Api {
    // Each field's type gives its function's signature.
    #[allow(clippy::missing_transmute_annotations)]
    fn load() -> Result<Self, String> {
        let gtk = open(&["libgtk-3.so.0"])
            .ok_or("GTK 3 isn't installed (libgtk-3.so.0); install it to show web pages.")?;
        let webkit = open(&["libwebkit2gtk-4.1.so.0", "libwebkit2gtk-4.0.so.37"]).ok_or(
            "WebKitGTK isn't installed; install libwebkit2gtk-4.1-0 (Debian and Ubuntu) or webkit2gtk4.1 (Fedora) to show web pages.",
        )?;
        let glib = open(&["libglib-2.0.so.0"]).ok_or("GLib isn't installed.")?;
        let gobject = open(&["libgobject-2.0.so.0"]).ok_or("GObject isn't installed.")?;
        let cairo = open(&["libcairo.so.2"]).ok_or("cairo isn't installed.")?;
        let jsc = open(&["libjavascriptcoregtk-4.1.so.0", "libjavascriptcoregtk-4.0.so.18"])
            .unwrap_or(webkit);
        macro_rules! load {
            ($handle:expr, $name:ident) => {{
                let symbol = CString::new(stringify!($name)).unwrap();
                let address = unsafe { libc::dlsym($handle, symbol.as_ptr()) };
                if address.is_null() {
                    return Err(format!("WebKitGTK is missing {}.", stringify!($name)));
                }
                unsafe { std::mem::transmute::<*mut c_void, _>(address) }
            }};
        }
        Ok(Self {
            gtk_init_check: load!(gtk, gtk_init_check),
            gtk_offscreen_window_new: load!(gtk, gtk_offscreen_window_new),
            gtk_container_add: load!(gtk, gtk_container_add),
            gtk_widget_set_size_request: load!(gtk, gtk_widget_set_size_request),
            gtk_window_resize: load!(gtk, gtk_window_resize),
            gtk_widget_show_all: load!(gtk, gtk_widget_show_all),
            gtk_widget_destroy: load!(gtk, gtk_widget_destroy),
            g_main_context_iteration: load!(glib, g_main_context_iteration),
            g_idle_add: load!(glib, g_idle_add),
            g_timeout_add: load!(glib, g_timeout_add),
            g_signal_connect_data: load!(gobject, g_signal_connect_data),
            g_object_ref: load!(gobject, g_object_ref),
            g_object_unref: load!(gobject, g_object_unref),
            g_free: load!(glib, g_free),
            g_error_free: load!(glib, g_error_free),
            webkit_user_content_manager_new: load!(webkit, webkit_user_content_manager_new),
            webkit_web_view_new_with_user_content_manager: load!(
                webkit,
                webkit_web_view_new_with_user_content_manager
            ),
            webkit_user_content_manager_register_script_message_handler: load!(
                webkit,
                webkit_user_content_manager_register_script_message_handler
            ),
            webkit_user_content_manager_unregister_script_message_handler: load!(
                webkit,
                webkit_user_content_manager_unregister_script_message_handler
            ),
            webkit_user_script_new: load!(webkit, webkit_user_script_new),
            webkit_user_script_unref: load!(webkit, webkit_user_script_unref),
            webkit_user_content_manager_add_script: load!(webkit, webkit_user_content_manager_add_script),
            webkit_user_content_manager_remove_all_scripts: load!(
                webkit,
                webkit_user_content_manager_remove_all_scripts
            ),
            webkit_web_view_get_settings: load!(webkit, webkit_web_view_get_settings),
            webkit_settings_set_enable_javascript: load!(webkit, webkit_settings_set_enable_javascript),
            webkit_settings_set_user_agent: load!(webkit, webkit_settings_set_user_agent),
            webkit_web_view_set_zoom_level: load!(webkit, webkit_web_view_set_zoom_level),
            webkit_web_view_load_html: load!(webkit, webkit_web_view_load_html),
            webkit_web_view_load_uri: load!(webkit, webkit_web_view_load_uri),
            webkit_web_view_go_back: load!(webkit, webkit_web_view_go_back),
            webkit_web_view_go_forward: load!(webkit, webkit_web_view_go_forward),
            webkit_web_view_reload: load!(webkit, webkit_web_view_reload),
            webkit_web_view_stop_loading: load!(webkit, webkit_web_view_stop_loading),
            webkit_web_view_can_go_back: load!(webkit, webkit_web_view_can_go_back),
            webkit_web_view_can_go_forward: load!(webkit, webkit_web_view_can_go_forward),
            webkit_web_view_is_loading: load!(webkit, webkit_web_view_is_loading),
            webkit_web_view_get_uri: load!(webkit, webkit_web_view_get_uri),
            webkit_web_view_get_title: load!(webkit, webkit_web_view_get_title),
            webkit_web_view_get_estimated_load_progress: load!(
                webkit,
                webkit_web_view_get_estimated_load_progress
            ),
            webkit_web_view_run_javascript: load!(webkit, webkit_web_view_run_javascript),
            webkit_web_view_run_javascript_finish: load!(webkit, webkit_web_view_run_javascript_finish),
            webkit_javascript_result_get_js_value: load!(webkit, webkit_javascript_result_get_js_value),
            webkit_javascript_result_unref: load!(webkit, webkit_javascript_result_unref),
            jsc_value_to_json: load!(jsc, jsc_value_to_json),
            jsc_value_is_undefined: load!(jsc, jsc_value_is_undefined),
            webkit_web_view_get_snapshot: load!(webkit, webkit_web_view_get_snapshot),
            webkit_web_view_get_snapshot_finish: load!(webkit, webkit_web_view_get_snapshot_finish),
            webkit_policy_decision_use: load!(webkit, webkit_policy_decision_use),
            webkit_policy_decision_ignore: load!(webkit, webkit_policy_decision_ignore),
            webkit_navigation_policy_decision_get_navigation_action: load!(
                webkit,
                webkit_navigation_policy_decision_get_navigation_action
            ),
            webkit_navigation_action_get_request: load!(webkit, webkit_navigation_action_get_request),
            webkit_navigation_action_get_navigation_type: load!(
                webkit,
                webkit_navigation_action_get_navigation_type
            ),
            webkit_uri_request_get_uri: load!(webkit, webkit_uri_request_get_uri),
            webkit_uri_request_get_http_method: load!(webkit, webkit_uri_request_get_http_method),
            webkit_script_dialog_ref: load!(webkit, webkit_script_dialog_ref),
            webkit_script_dialog_unref: load!(webkit, webkit_script_dialog_unref),
            webkit_script_dialog_close: load!(webkit, webkit_script_dialog_close),
            webkit_script_dialog_get_dialog_type: load!(webkit, webkit_script_dialog_get_dialog_type),
            webkit_script_dialog_get_message: load!(webkit, webkit_script_dialog_get_message),
            webkit_script_dialog_confirm_set_confirmed: load!(
                webkit,
                webkit_script_dialog_confirm_set_confirmed
            ),
            webkit_script_dialog_prompt_get_default_text: load!(
                webkit,
                webkit_script_dialog_prompt_get_default_text
            ),
            webkit_script_dialog_prompt_set_text: load!(webkit, webkit_script_dialog_prompt_set_text),
            cairo_surface_flush: load!(cairo, cairo_surface_flush),
            cairo_image_surface_get_data: load!(cairo, cairo_image_surface_get_data),
            cairo_image_surface_get_width: load!(cairo, cairo_image_surface_get_width),
            cairo_image_surface_get_height: load!(cairo, cairo_image_surface_get_height),
            cairo_image_surface_get_stride: load!(cairo, cairo_image_surface_get_stride),
            cairo_surface_destroy: load!(cairo, cairo_surface_destroy),
        })
    }
}

static API: OnceLock<Api> = OnceLock::new();

fn api() -> &'static Api {
    API.get().expect("WebKitGTK is loaded before it runs")
}

/// A host web view, on the GTK thread.
struct View {
    window: Pointer,
    web_view: Pointer,
    manager: Pointer,
    handlers: Vec<CString>,
    size: (f64, f64),
    scale: f64,
    settings: Settings,
    decisions: BTreeMap<u64, Pointer>,
    /// JavaScript dialogs (`WebKitScriptDialog`s, referenced) waiting for
    /// the app's answer, by token, with their kind.
    dialogs: BTreeMap<u64, (Pointer, DialogKind)>,
    snapshot_in_flight: bool,
    snapshot_again: bool,
    touch: Option<(f64, f64, bool)>,
}

/// Data a signal handler gets: the view's id and, for script messages, the
/// handler's name.
struct HandlerData {
    id: u64,
    name: String,
}

thread_local! {
    static VIEWS: std::cell::RefCell<BTreeMap<u64, View>> = const { std::cell::RefCell::new(BTreeMap::new()) };
}

static PENDING: Mutex<VecDeque<Command>> = Mutex::new(VecDeque::new());
static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn start() -> Result<Box<dyn Engine>, String> {
    let loaded = Api::load()?;
    let _ = API.set(loaded);
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("ycode-webkitgtk".into())
        .spawn(move || {
            let api = api();
            let started = unsafe { (api.gtk_init_check)(ptr::null_mut(), ptr::null_mut()) } != 0;
            let _ = ready_tx.send(started);
            if !started {
                return;
            }
            loop {
                unsafe { (api.g_main_context_iteration)(ptr::null_mut(), 1) };
            }
        })
        .map_err(|error| format!("The WebKitGTK thread could not start: {error}"))?;
    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(true) => Ok(Box::new(GtkEngine)),
        Ok(false) => Err("GTK found no display (set DISPLAY or WAYLAND_DISPLAY) to show web pages.".into()),
        Err(_) => Err("GTK did not start.".into()),
    }
}

struct GtkEngine;

impl Engine for GtkEngine {
    fn send(&self, command: Command) {
        if let Ok(mut pending) = PENDING.lock() {
            pending.push_back(command);
        }
        unsafe { (api().g_idle_add)(drain, ptr::null_mut()) };
    }
}

unsafe extern "C" fn drain(_: Pointer) -> c_int {
    // The lock is released before each command runs.
    #[allow(clippy::while_let_loop)]
    loop {
        let Some(command) = PENDING.lock().ok().and_then(|mut pending| pending.pop_front()) else {
            break;
        };
        run(command);
    }
    0
}

fn c_string(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

fn rust_string(text: *const c_char) -> Option<String> {
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned())
}

fn state_of(web_view: Pointer) -> PageState {
    let api = api();
    unsafe {
        PageState {
            url: rust_string((api.webkit_web_view_get_uri)(web_view)),
            title: rust_string((api.webkit_web_view_get_title)(web_view)),
            loading: (api.webkit_web_view_is_loading)(web_view) != 0,
            progress: (api.webkit_web_view_get_estimated_load_progress)(web_view),
            can_go_back: (api.webkit_web_view_can_go_back)(web_view) != 0,
            can_go_forward: (api.webkit_web_view_can_go_forward)(web_view) != 0,
        }
    }
}

fn with_view<R>(id: u64, f: impl FnOnce(&mut View) -> R) -> Option<R> {
    VIEWS.with(|views| views.borrow_mut().get_mut(&id).map(f))
}

fn view_state(id: u64) -> PageState {
    with_view(id, |view| state_of(view.web_view)).unwrap_or_default()
}

fn connect(instance: Pointer, signal: &str, handler: GCallback, data: Pointer) {
    let signal = c_string(signal);
    unsafe { (api().g_signal_connect_data)(instance, signal.as_ptr(), handler, data, ptr::null_mut(), 0) };
}

fn run(command: Command) {
    let api = api();
    let id = command.id();
    match command {
        Command::Create { id, width, height, scale, settings } => create(id, width, height, scale, settings),
        Command::Destroy { id } => {
            if let Some(view) = VIEWS.with(|views| views.borrow_mut().remove(&id)) {
                unsafe {
                    (api.webkit_web_view_stop_loading)(view.web_view);
                    for decision in view.decisions.values() {
                        (api.webkit_policy_decision_ignore)(*decision);
                        (api.g_object_unref)(*decision);
                    }
                    for &(dialog, _) in view.dialogs.values() {
                        (api.webkit_script_dialog_close)(dialog);
                        (api.webkit_script_dialog_unref)(dialog);
                    }
                    (api.gtk_widget_destroy)(view.window);
                }
            }
        }
        command => {
            with_view(id, |view| command_for(view, id, command));
        }
    }
}

fn pixels(size: (f64, f64), scale: f64) -> (c_int, c_int) {
    (
        (size.0 * scale).round().max(1.0) as c_int,
        (size.1 * scale).round().max(1.0) as c_int,
    )
}

fn command_for(view: &mut View, id: u64, command: Command) {
    let api = api();
    let web_view = view.web_view;
    unsafe {
        match command {
            Command::Resize { width, height, scale, .. } => {
                view.size = (width, height);
                view.scale = scale;
                let (w, h) = pixels(view.size, scale);
                (api.gtk_widget_set_size_request)(web_view, w, h);
                (api.gtk_window_resize)(view.window, w, h);
                (api.webkit_web_view_set_zoom_level)(web_view, scale);
                request_snapshot(view, id);
            }
            Command::LoadHtml { html, base_url, .. } => {
                let html = c_string(&html);
                let base = base_url.as_deref().map(c_string);
                (api.webkit_web_view_load_html)(
                    web_view,
                    html.as_ptr(),
                    base.as_ref().map_or(ptr::null(), |base| base.as_ptr()),
                );
            }
            Command::LoadRequest { request, .. } => {
                if !view.settings.network && super::needs_network(&request.url) {
                    report(Event::Failed {
                        id,
                        provisional: true,
                        error: super::offline_error(&request.url),
                        state: state_of(web_view),
                    });
                    return;
                }
                // Methods, headers, and bodies other than a GET's aren't
                // passed on yet.
                let url = c_string(&request.url);
                (api.webkit_web_view_load_uri)(web_view, url.as_ptr());
            }
            Command::LoadFile { url, .. } => {
                let url = c_string(&url);
                (api.webkit_web_view_load_uri)(web_view, url.as_ptr());
            }
            Command::Evaluate { script, token, .. } => evaluate(view, id, &script, Some(token)),
            Command::GoBack { .. } => (api.webkit_web_view_go_back)(web_view),
            Command::GoForward { .. } => (api.webkit_web_view_go_forward)(web_view),
            Command::Reload { .. } => (api.webkit_web_view_reload)(web_view),
            Command::Stop { .. } => (api.webkit_web_view_stop_loading)(web_view),
            Command::Decide { token, allow, .. } => {
                if let Some(decision) = view.decisions.remove(&token) {
                    if allow {
                        (api.webkit_policy_decision_use)(decision);
                    } else {
                        (api.webkit_policy_decision_ignore)(decision);
                    }
                    (api.g_object_unref)(decision);
                }
            }
            Command::AnswerDialog { token, accept, text, .. } => {
                if let Some((dialog, kind)) = view.dialogs.remove(&token) {
                    match kind {
                        DialogKind::Alert => {}
                        DialogKind::Confirm => {
                            (api.webkit_script_dialog_confirm_set_confirmed)(dialog, c_int::from(accept));
                        }
                        // Without text, prompt() returns null.
                        DialogKind::Prompt => {
                            if let Some(text) = text.filter(|_| accept) {
                                let text = c_string(&text);
                                (api.webkit_script_dialog_prompt_set_text)(dialog, text.as_ptr());
                            }
                        }
                    }
                    (api.webkit_script_dialog_close)(dialog);
                    (api.webkit_script_dialog_unref)(dialog);
                }
            }
            Command::Scripts { scripts, handlers, .. } => {
                view.settings.scripts = scripts;
                view.settings.handlers = handlers;
                install_scripts(view, id);
            }
            Command::SetUserAgent { user_agent, .. } => {
                let settings = (api.webkit_web_view_get_settings)(web_view);
                let agent = user_agent.as_deref().map(c_string);
                (api.webkit_settings_set_user_agent)(
                    settings,
                    agent.as_ref().map_or(ptr::null(), |agent| agent.as_ptr()),
                );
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

/// Context of an evaluation's callback.
struct Evaluation {
    id: u64,
    token: Option<u64>,
}

fn evaluate(view: &mut View, id: u64, script: &str, token: Option<u64>) {
    let script = c_string(script);
    let context = Box::into_raw(Box::new(Evaluation { id, token })).cast::<c_void>();
    unsafe {
        (api().webkit_web_view_run_javascript)(
            view.web_view,
            script.as_ptr(),
            ptr::null_mut(),
            evaluated as Pointer,
            context,
        );
    }
}

unsafe extern "C" fn evaluated(source: Pointer, result: Pointer, context: Pointer) {
    let api = api();
    let evaluation = unsafe { Box::from_raw(context.cast::<Evaluation>()) };
    let mut error: Pointer = ptr::null_mut();
    let value = unsafe { (api.webkit_web_view_run_javascript_finish)(source, result, &mut error) };
    let outcome = if value.is_null() {
        let message = if error.is_null() {
            "A JavaScript exception occurred.".to_owned()
        } else {
            // GError: domain (u32), code (i32), message.
            let message = unsafe { *(error.cast::<u8>().add(8).cast::<*const c_char>()) };
            let text = rust_string(message).unwrap_or_default();
            unsafe { (api.g_error_free)(error) };
            text
        };
        Err(message)
    } else {
        let js = unsafe { (api.webkit_javascript_result_get_js_value)(value) };
        let json = if unsafe { (api.jsc_value_is_undefined)(js) } != 0 {
            serde_json::Value::Null
        } else {
            let text = unsafe { (api.jsc_value_to_json)(js, 0) };
            let parsed = rust_string(text)
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(serde_json::Value::Null);
            if !text.is_null() {
                unsafe { (api.g_free)(text.cast()) };
            }
            parsed
        };
        unsafe { (api.webkit_javascript_result_unref)(value) };
        Ok(json)
    };
    if let Some(token) = evaluation.token {
        report(Event::Evaluated {
            id: evaluation.id,
            token,
            result: outcome,
        });
    }
    let id = evaluation.id;
    // Draw the page once it has handled the script.
    unsafe {
        (api.g_timeout_add)(60, snapshot_later, Box::into_raw(Box::new(id)).cast());
    }
}

unsafe extern "C" fn snapshot_later(context: Pointer) -> c_int {
    let id = *unsafe { Box::from_raw(context.cast::<u64>()) };
    with_view(id, |view| request_snapshot(view, id));
    0
}

fn request_snapshot(view: &mut View, id: u64) {
    if view.snapshot_in_flight {
        view.snapshot_again = true;
        return;
    }
    view.snapshot_in_flight = true;
    let context = Box::into_raw(Box::new(id)).cast::<c_void>();
    unsafe {
        // WEBKIT_SNAPSHOT_REGION_VISIBLE, WEBKIT_SNAPSHOT_OPTIONS_NONE.
        (api().webkit_web_view_get_snapshot)(
            view.web_view,
            0,
            0,
            ptr::null_mut(),
            snapshot_taken as Pointer,
            context,
        );
    }
}

unsafe extern "C" fn snapshot_taken(source: Pointer, result: Pointer, context: Pointer) {
    let api = api();
    let id = *unsafe { Box::from_raw(context.cast::<u64>()) };
    let mut error: Pointer = ptr::null_mut();
    let surface = unsafe { (api.webkit_web_view_get_snapshot_finish)(source, result, &mut error) };
    if !error.is_null() {
        unsafe { (api.g_error_free)(error) };
    }
    if !surface.is_null() {
        unsafe {
            (api.cairo_surface_flush)(surface);
            let width = (api.cairo_image_surface_get_width)(surface).max(0) as usize;
            let height = (api.cairo_image_surface_get_height)(surface).max(0) as usize;
            let stride = (api.cairo_image_surface_get_stride)(surface).max(0) as usize;
            let data = (api.cairo_image_surface_get_data)(surface);
            if !data.is_null() && width > 0 && height > 0 {
                // CAIRO_FORMAT_ARGB32: premultiplied, native-endian words,
                // so B, G, R, A bytes on little-endian hosts.
                let mut rgba = Vec::with_capacity(width * height * 4);
                for row in 0..height {
                    let line = std::slice::from_raw_parts(data.add(row * stride), width * 4);
                    for pixel in line.as_chunks::<4>().0 {
                        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
                    }
                }
                report(Event::Snapshot {
                    id,
                    width: width as u32,
                    height: height as u32,
                    rgba,
                });
            }
            (api.cairo_surface_destroy)(surface);
        }
    }
    let again = with_view(id, |view| {
        view.snapshot_in_flight = false;
        std::mem::take(&mut view.snapshot_again)
    });
    if again == Some(true) {
        with_view(id, |view| request_snapshot(view, id));
    }
}

fn create(id: u64, width: f64, height: f64, scale: f64, settings: Settings) {
    let api = api();
    unsafe {
        let manager = (api.webkit_user_content_manager_new)();
        let web_view = (api.webkit_web_view_new_with_user_content_manager)(manager);
        let window = (api.gtk_offscreen_window_new)();
        if web_view.is_null() || window.is_null() {
            report(Event::Failed {
                id,
                provisional: true,
                error: LoadError {
                    domain: "WKErrorDomain".into(),
                    code: 1,
                    description: "WebKitGTK could not make a web view.".into(),
                    url: String::new(),
                },
                state: PageState::default(),
            });
            return;
        }
        let web_settings = (api.webkit_web_view_get_settings)(web_view);
        (api.webkit_settings_set_enable_javascript)(web_settings, c_int::from(settings.javascript));
        if let Some(agent) = &settings.user_agent {
            let agent = c_string(agent);
            (api.webkit_settings_set_user_agent)(web_settings, agent.as_ptr());
        }
        (api.gtk_container_add)(window, web_view);
        let data = Box::into_raw(Box::new(HandlerData { id, name: String::new() })).cast::<c_void>();
        connect(web_view, "load-changed", std::mem::transmute::<Pointer, GCallback>(load_changed as Pointer), data);
        connect(web_view, "load-failed", std::mem::transmute::<Pointer, GCallback>(load_failed as Pointer), data);
        connect(web_view, "decide-policy", std::mem::transmute::<Pointer, GCallback>(decide_policy as Pointer), data);
        connect(web_view, "notify::title", std::mem::transmute::<Pointer, GCallback>(notified as Pointer), data);
        // Same-document changes such as `location.hash` move the URI
        // without a load event.
        connect(web_view, "notify::uri", std::mem::transmute::<Pointer, GCallback>(notified as Pointer), data);
        connect(web_view, "script-dialog", std::mem::transmute::<Pointer, GCallback>(script_dialog as Pointer), data);
        connect(
            web_view,
            "web-process-terminated",
            std::mem::transmute::<Pointer, GCallback>(web_process_terminated as Pointer),
            data,
        );
        let mut view = View {
            window,
            web_view,
            manager,
            handlers: Vec::new(),
            size: (width, height),
            scale,
            settings,
            decisions: BTreeMap::new(),
            dialogs: BTreeMap::new(),
            snapshot_in_flight: false,
            snapshot_again: false,
            touch: None,
        };
        let (w, h) = pixels(view.size, scale);
        (api.gtk_widget_set_size_request)(web_view, w, h);
        (api.webkit_web_view_set_zoom_level)(web_view, scale);
        (api.gtk_widget_show_all)(window);
        install_scripts(&mut view, id);
        VIEWS.with(|views| views.borrow_mut().insert(id, view));
    }
}

fn install_scripts(view: &mut View, id: u64) {
    let api = api();
    unsafe {
        (api.webkit_user_content_manager_remove_all_scripts)(view.manager);
        for name in view.handlers.drain(..) {
            (api.webkit_user_content_manager_unregister_script_message_handler)(view.manager, name.as_ptr());
        }
        for script in &view.settings.scripts {
            let source = c_string(&script.source);
            // WEBKIT_USER_CONTENT_INJECT_TOP_FRAME (1) or ALL_FRAMES (0);
            // WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START (0) or END (1).
            let user_script = (api.webkit_user_script_new)(
                source.as_ptr(),
                c_int::from(script.main_frame_only),
                c_int::from(!script.at_start),
                ptr::null(),
                ptr::null(),
            );
            (api.webkit_user_content_manager_add_script)(view.manager, user_script);
            (api.webkit_user_script_unref)(user_script);
        }
        for name in view.settings.handlers.clone() {
            let c_name = c_string(&name);
            (api.webkit_user_content_manager_register_script_message_handler)(view.manager, c_name.as_ptr());
            let data = Box::into_raw(Box::new(HandlerData { id, name: name.clone() })).cast::<c_void>();
            connect(
                view.manager,
                &format!("script-message-received::{name}"),
                std::mem::transmute::<Pointer, GCallback>(message_received as Pointer),
                data,
            );
            view.handlers.push(c_name);
        }
    }
}

fn data_of(data: Pointer) -> &'static HandlerData {
    unsafe { &*data.cast::<HandlerData>() }
}

/// WebKitLoadEvent: started, redirected, committed, finished.
unsafe extern "C" fn load_changed(web_view: Pointer, event: c_int, data: Pointer) {
    let id = data_of(data).id;
    let state = state_of(web_view);
    match event {
        0 => report(Event::Started { id, state }),
        2 => report(Event::Committed { id, state }),
        3 => {
            report(Event::Finished { id, state });
            with_view(id, |view| request_snapshot(view, id));
        }
        _ => {}
    }
}

unsafe extern "C" fn load_failed(
    web_view: Pointer,
    event: c_int,
    uri: *const c_char,
    error: Pointer,
    data: Pointer,
) -> c_int {
    let id = data_of(data).id;
    let (code, message) = if error.is_null() {
        (0, String::new())
    } else {
        unsafe {
            let code = *(error.cast::<u8>().add(4).cast::<i32>());
            let message = *(error.cast::<u8>().add(8).cast::<*const c_char>());
            (code, rust_string(message).unwrap_or_default())
        }
    };
    report(Event::Failed {
        id,
        // Before WEBKIT_LOAD_COMMITTED.
        provisional: event < 2,
        error: LoadError {
            domain: "NSURLErrorDomain".into(),
            code: if code == 0 { -1 } else { -i64::from(code).abs() },
            description: message,
            url: rust_string(uri).unwrap_or_default(),
        },
        state: state_of(web_view),
    });
    0
}

/// WebKit tells the navigation delegate when the web content process ends.
/// WebKitGTK's reasons: crashed (0), exceeded its memory limit (1), or ended by
/// the API (2), which only Ycode itself would do.
unsafe extern "C" fn web_process_terminated(_: Pointer, reason: c_int, data: Pointer) {
    if reason != 2 {
        report(Event::Terminated { id: data_of(data).id });
    }
}

unsafe extern "C" fn notified(web_view: Pointer, _: Pointer, data: Pointer) {
    report(Event::State {
        id: data_of(data).id,
        state: state_of(web_view),
    });
}

/// WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION (0) waits for the app;
/// new windows (1) are ignored and responses (2) are allowed.
unsafe extern "C" fn decide_policy(_: Pointer, decision: Pointer, kind: c_int, data: Pointer) -> c_int {
    let api = api();
    let id = data_of(data).id;
    if kind != 0 {
        unsafe {
            if kind == 1 {
                (api.webkit_policy_decision_ignore)(decision);
            } else {
                (api.webkit_policy_decision_use)(decision);
            }
        }
        return 1;
    }
    let (url, method, navigation_type) = unsafe {
        let action = (api.webkit_navigation_policy_decision_get_navigation_action)(decision);
        let request = (api.webkit_navigation_action_get_request)(action);
        (
            rust_string((api.webkit_uri_request_get_uri)(request)).unwrap_or_default(),
            rust_string((api.webkit_uri_request_get_http_method)(request)).unwrap_or_else(|| "GET".into()),
            (api.webkit_navigation_action_get_navigation_type)(action),
        )
    };
    let network = with_view(id, |view| view.settings.network).unwrap_or(true);
    if !network && super::needs_network(&url) {
        unsafe { (api.webkit_policy_decision_ignore)(decision) };
        report(Event::Failed {
            id,
            provisional: true,
            error: super::offline_error(&url),
            state: view_state(id),
        });
        return 1;
    }
    let token = NEXT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let kept = with_view(id, |view| {
        view.decisions.insert(token, unsafe { (api.g_object_ref)(decision) });
    });
    if kept.is_none() {
        unsafe { (api.webkit_policy_decision_use)(decision) };
        return 1;
    }
    // WebKitNavigationType: link clicked, form submitted, back/forward,
    // reload, form resubmitted, other.
    let navigation_type = match navigation_type {
        0 => NavigationType::LinkActivated,
        1 => NavigationType::FormSubmitted,
        2 => NavigationType::BackForward,
        3 => NavigationType::Reload,
        4 => NavigationType::FormResubmitted,
        _ => NavigationType::Other,
    };
    report(Event::Decide {
        id,
        token,
        request: Request {
            url,
            method,
            headers: Vec::new(),
            body: None,
        },
        navigation_type,
        main_frame: true,
    });
    1
}

/// `alert`, `confirm`, and `prompt` (WebKitScriptDialogType 0 to 2) wait
/// for the app's answer: the dialog is kept and closed later, which WebKitGTK
/// allows once the handler returns TRUE. "Leave this page?" (3) has no iOS
/// counterpart, so the page leaves.
unsafe extern "C" fn script_dialog(web_view: Pointer, dialog: Pointer, data: Pointer) -> c_int {
    let api = api();
    let id = data_of(data).id;
    let kind = match unsafe { (api.webkit_script_dialog_get_dialog_type)(dialog) } {
        0 => DialogKind::Alert,
        1 => DialogKind::Confirm,
        2 => DialogKind::Prompt,
        _ => {
            unsafe { (api.webkit_script_dialog_confirm_set_confirmed)(dialog, 1) };
            return 1;
        }
    };
    let (message, default_text) = unsafe {
        (
            rust_string((api.webkit_script_dialog_get_message)(dialog)).unwrap_or_default(),
            if kind == DialogKind::Prompt {
                rust_string((api.webkit_script_dialog_prompt_get_default_text)(dialog))
            } else {
                None
            },
        )
    };
    let token = NEXT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let kept = with_view(id, |view| {
        view.dialogs.insert(token, (unsafe { (api.webkit_script_dialog_ref)(dialog) }, kind));
    });
    if kept.is_none() {
        // Handled: the dialog closes when the handler returns.
        return 1;
    }
    let url = state_of(web_view).url.unwrap_or_default();
    report(Event::Dialog {
        id,
        token,
        kind,
        message,
        default_text,
        url,
        main_frame: true,
    });
    1
}

unsafe extern "C" fn message_received(_: Pointer, result: Pointer, data: Pointer) {
    let api = api();
    let handler = data_of(data);
    let body = unsafe {
        let js = (api.webkit_javascript_result_get_js_value)(result);
        let text = (api.jsc_value_to_json)(js, 0);
        let parsed = rust_string(text)
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(serde_json::Value::Null);
        if !text.is_null() {
            (api.g_free)(text.cast());
        }
        parsed
    };
    let url = with_view(handler.id, |view| state_of(view.web_view).url).flatten().unwrap_or_default();
    report(Event::Message {
        id: handler.id,
        name: handler.name.clone(),
        body,
        main_frame: true,
        url,
    });
    with_view(handler.id, |view| request_snapshot(view, handler.id));
}
