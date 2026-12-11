//! WebKit's `WKWebView` on macOS.
//!
//! Each app web view gets a host `WKWebView` in a borderless window of its
//! own, placed off the screens so it never shows on the desktop. WebKit loads
//! and runs the page as usual; `takeSnapshotWithConfiguration:` draws it,
//! sized so that its pixels match the simulated screen's. A tap becomes a
//! mouse down and up sent to the web view, a drag scrolls the page, and text
//! goes into the focused element through JavaScript (an offscreen window
//! can't be the key window that keyboard events need).
//!
//! WebKit, AppKit, and the web view's delegates run on the main thread:
//! commands from another thread (the preview's emulator) are dispatched to
//! the main queue, which the preview's own event loop drains; a headless run
//! owns the main thread and runs the main run loop in [`MacEngine::pump`].
//! WebKit.framework loads when the first web view is made.

use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    ffi::{CStr, c_void},
    ptr,
    sync::Mutex,
    time::Duration,
};

use block2::RcBlock;
use objc2::{
    Encode, Encoding, RefEncode, msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, AnyProtocol, Bool, ClassBuilder, Sel},
    sel,
};

use super::{
    Command, DialogKind, Engine, Event, LoadError, NavigationType, PageState, Request, Settings, TouchPhase,
    UserScript, report,
};

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}
unsafe impl RefEncode for CGRect {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

type CFStringRef = *const c_void;
type CGContextRef = *mut c_void;
type CGColorSpaceRef = *mut c_void;
type CGImageRef = *mut c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: CFStringRef;
    fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source: u8) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> CGColorSpaceRef;
    fn CGColorSpaceRelease(space: CGColorSpaceRef);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CGColorSpaceRef,
        bitmap_info: u32,
    ) -> CGContextRef;
    fn CGContextDrawImage(context: CGContextRef, rect: CGRect, image: CGImageRef);
    fn CGContextSetInterpolationQuality(context: CGContextRef, quality: i32);
    fn CGContextRelease(context: CGContextRef);
}

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn pthread_main_np() -> i32;
    fn dlopen(path: *const i8, mode: i32) -> *mut c_void;
}

/// `kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big`: RGBA bytes.
const RGBA_PREMULTIPLIED: u32 = 1 | (4 << 12);
const RTLD_LAZY: i32 = 1;

fn on_main_thread() -> bool {
    unsafe { pthread_main_np() == 1 }
}

fn class(name: &CStr) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| format!("WebKit has no class {}.", name.to_string_lossy()))
}

fn ns_string(text: &str) -> Retained<AnyObject> {
    unsafe {
        let string: Allocated<AnyObject> = msg_send![class(c"NSString").unwrap(), alloc];
        // NSUTF8StringEncoding.
        let string: Option<Retained<AnyObject>> = msg_send![
            string,
            initWithBytes: text.as_ptr().cast::<c_void>(),
            length: text.len(),
            encoding: 4_usize
        ];
        string.unwrap_or_else(|| msg_send![class(c"NSString").unwrap(), string])
    }
}

fn rust_string(string: *mut AnyObject) -> Option<String> {
    if string.is_null() {
        return None;
    }
    unsafe {
        let utf8: *const i8 = msg_send![string, UTF8String];
        (!utf8.is_null()).then(|| CStr::from_ptr(utf8).to_string_lossy().into_owned())
    }
}

fn url_string(url: *mut AnyObject) -> Option<String> {
    if url.is_null() {
        return None;
    }
    unsafe {
        let text: *mut AnyObject = msg_send![url, absoluteString];
        rust_string(text)
    }
}

fn ns_url(text: &str) -> Option<Retained<AnyObject>> {
    unsafe { msg_send![class(c"NSURL").ok()?, URLWithString: &*ns_string(text)] }
}

/// Converts a JavaScript value WebKit returned (`NSString`, `NSNumber`,
/// `NSArray`, `NSDictionary`, `NSNull`) to JSON.
fn json_value(object: *mut AnyObject) -> serde_json::Value {
    if object.is_null() {
        return serde_json::Value::Null;
    }
    unsafe {
        let serialization = class(c"NSJSONSerialization").unwrap();
        // NSJSONWritingFragmentsAllowed.
        let mut error: *mut AnyObject = ptr::null_mut();
        let valid: Bool = msg_send![serialization, isValidJSONObject: object];
        let is_string: Bool = msg_send![object, isKindOfClass: class(c"NSString").unwrap()];
        let is_number: Bool = msg_send![object, isKindOfClass: class(c"NSNumber").unwrap()];
        if is_number.as_bool() {
            // Booleans are NSNumbers whose objCType is "c".
            let kind: *const i8 = msg_send![object, objCType];
            let double: f64 = msg_send![object, doubleValue];
            if !kind.is_null() && CStr::from_ptr(kind).to_bytes() == b"c" {
                return serde_json::Value::Bool(double != 0.0);
            }
            return serde_json::Number::from_f64(double)
                .map(|number| {
                    if double.fract() == 0.0 && double.abs() < 9.0e15 {
                        serde_json::Value::from(double as i64)
                    } else {
                        serde_json::Value::Number(number)
                    }
                })
                .unwrap_or(serde_json::Value::Null);
        }
        if is_string.as_bool() {
            return serde_json::Value::String(rust_string(object).unwrap_or_default());
        }
        if valid.as_bool() {
            let data: *mut AnyObject = msg_send![
                serialization,
                dataWithJSONObject: object,
                options: 4_usize,
                error: &mut error
            ];
            if !data.is_null() {
                let bytes: *const u8 = msg_send![data, bytes];
                let length: usize = msg_send![data, length];
                if !bytes.is_null()
                    && let Ok(value) =
                        serde_json::from_slice(std::slice::from_raw_parts(bytes, length))
                {
                    return value;
                }
            }
        }
        let is_null: Bool = msg_send![object, isKindOfClass: class(c"NSNull").unwrap()];
        if is_null.as_bool() {
            return serde_json::Value::Null;
        }
        let description: *mut AnyObject = msg_send![object, description];
        serde_json::Value::String(rust_string(description).unwrap_or_default())
    }
}

fn error_of(error: *mut AnyObject, url: &str) -> LoadError {
    if error.is_null() {
        return LoadError {
            domain: "WKErrorDomain".into(),
            code: 1,
            description: "An unknown error occurred.".into(),
            url: url.into(),
        };
    }
    unsafe {
        let domain: *mut AnyObject = msg_send![error, domain];
        let code: isize = msg_send![error, code];
        let description: *mut AnyObject = msg_send![error, localizedDescription];
        LoadError {
            domain: rust_string(domain).unwrap_or_default(),
            code: code as i64,
            description: rust_string(description).unwrap_or_default(),
            url: url.into(),
        }
    }
}

/// A JavaScript dialog's completion handler.
enum DialogHandler {
    Alert(RcBlock<dyn Fn()>),
    Confirm(RcBlock<dyn Fn(Bool)>),
    Prompt(RcBlock<dyn Fn(*mut AnyObject)>),
}

impl DialogHandler {
    /// Closes the dialog: OK (`accept`) or Cancel, with a prompt's text.
    fn answer(&self, accept: bool, text: Option<&str>) {
        match self {
            Self::Alert(block) => block.call(()),
            Self::Confirm(block) => block.call((Bool::new(accept),)),
            Self::Prompt(block) => {
                let text = text.filter(|_| accept).map(ns_string);
                let text_ptr = text.as_deref().map_or(ptr::null_mut(), |text| {
                    text as *const AnyObject as *mut AnyObject
                });
                block.call((text_ptr,));
            }
        }
    }
}

/// A host web view and what it keeps for its delegate callbacks.
struct View {
    web_view: Retained<AnyObject>,
    window: Retained<AnyObject>,
    /// WebKit holds its delegates weakly; the view keeps this one.
    _delegate: Retained<AnyObject>,
    handlers: Vec<(String, Retained<AnyObject>)>,
    /// Points.
    size: (f64, f64),
    /// The simulated screen's pixels per point.
    scale: f64,
    settings: Settings,
    decisions: BTreeMap<u64, RcBlock<dyn Fn(isize)>>,
    /// The completion handlers of JavaScript dialogs the app is answering.
    dialogs: BTreeMap<u64, DialogHandler>,
    snapshot_in_flight: bool,
    snapshot_again: bool,
    /// Where the current touch began, and whether it has moved into a
    /// scroll.
    touch: Option<(f64, f64, bool)>,
}

thread_local! {
    /// The web views, on the main thread. They live until the process ends:
    /// tearing WebKit down while the process exits isn't worth the risk.
    static VIEWS: std::mem::ManuallyDrop<RefCell<BTreeMap<u64, View>>> =
        const { std::mem::ManuallyDrop::new(RefCell::new(BTreeMap::new())) };
}

/// Commands waiting for the main thread.
static PENDING: Mutex<VecDeque<Command>> = Mutex::new(VecDeque::new());
static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn start() -> Result<Box<dyn Engine>, String> {
    let path = c"/System/Library/Frameworks/WebKit.framework/WebKit";
    if unsafe { dlopen(path.as_ptr(), RTLD_LAZY) }.is_null() {
        return Err("WebKit.framework could not be loaded.".into());
    }
    class(c"WKWebView")?;
    Ok(Box::new(MacEngine))
}

struct MacEngine;

impl Engine for MacEngine {
    fn send(&self, command: Command) {
        if let Ok(mut pending) = PENDING.lock() {
            pending.push_back(command);
        }
        if on_main_thread() {
            drain(ptr::null_mut());
        } else {
            unsafe {
                dispatch_async_f(
                    ptr::addr_of!(_dispatch_main_q),
                    ptr::null_mut(),
                    drain,
                );
            }
        }
    }

    fn pump(&self, budget: Duration) {
        if !on_main_thread() {
            return;
        }
        drain(ptr::null_mut());
        autoreleasepool(|_| unsafe {
            // Run the main run loop (and the main queue, which WebKit's
            // callbacks arrive on) until nothing is left or the budget ends.
            let seconds = budget.as_secs_f64();
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, 0);
        });
    }
}

extern "C" fn drain(_: *mut c_void) {
    // The lock is released before each command runs.
    #[allow(clippy::while_let_loop)]
    loop {
        let Some(command) = PENDING.lock().ok().and_then(|mut pending| pending.pop_front()) else {
            break;
        };
        autoreleasepool(|_| run(command));
    }
}

fn state_of(web_view: &AnyObject) -> PageState {
    unsafe {
        let url: *mut AnyObject = msg_send![web_view, URL];
        let title: *mut AnyObject = msg_send![web_view, title];
        let loading: Bool = msg_send![web_view, isLoading];
        let progress: f64 = msg_send![web_view, estimatedProgress];
        let back: Bool = msg_send![web_view, canGoBack];
        let forward: Bool = msg_send![web_view, canGoForward];
        PageState {
            url: url_string(url),
            title: rust_string(title),
            loading: loading.as_bool(),
            progress,
            can_go_back: back.as_bool(),
            can_go_forward: forward.as_bool(),
        }
    }
}

fn with_view<R>(id: u64, f: impl FnOnce(&mut View) -> R) -> Option<R> {
    VIEWS.with(|views| views.borrow_mut().get_mut(&id).map(f))
}

fn view_state(id: u64) -> PageState {
    with_view(id, |view| state_of(&view.web_view)).unwrap_or_default()
}

fn run(command: Command) {
    let id = command.id();
    match command {
        Command::Create { id, width, height, scale, settings } => {
            if let Err(error) = create(id, width, height, scale, settings) {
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
            if let Some(view) = VIEWS.with(|views| views.borrow_mut().remove(&id)) {
                // WebKit insists that each dialog's handler is called.
                for handler in view.dialogs.values() {
                    handler.answer(false, None);
                }
                unsafe {
                    let _: () = msg_send![&*view.web_view, stopLoading];
                    let configuration: Retained<AnyObject> = msg_send![&*view.web_view, configuration];
                    let controller: *mut AnyObject = msg_send![&*configuration, userContentController];
                    let _: () = msg_send![controller, removeAllScriptMessageHandlers];
                    let _: () = msg_send![&*view.web_view, setNavigationDelegate: ptr::null_mut::<AnyObject>()];
                    let _: () = msg_send![&*view.web_view, setUIDelegate: ptr::null_mut::<AnyObject>()];
                    let _: () = msg_send![&*view.window, close];
                }
            }
        }
        command => {
            let handled = with_view(id, |view| command_for(view, id, command)).is_some();
            if !handled {
                // The view failed to start; nothing to do.
            }
        }
    }
}

fn command_for(view: &mut View, id: u64, command: Command) {
    let web_view = view.web_view.clone();
    unsafe {
        match command {
            Command::Resize { width, height, scale, .. } => {
                view.size = (width, height);
                view.scale = scale;
                let frame = CGRect {
                    origin: CGPoint { x: -20000.0, y: -20000.0 },
                    size: CGSize { width, height },
                };
                let _: () = msg_send![&*view.window, setFrame: frame, display: Bool::NO];
                request_snapshot(view, id);
            }
            Command::LoadHtml { html, base_url, .. } => {
                let base = base_url.as_deref().and_then(ns_url);
                let base_ptr = base.as_deref().map_or(ptr::null(), |base| base as *const AnyObject);
                let _: *mut AnyObject =
                    msg_send![&*web_view, loadHTMLString: &*ns_string(&html), baseURL: base_ptr];
            }
            Command::LoadRequest { request, .. } => {
                if !view.settings.network && super::needs_network(&request.url) {
                    report(Event::Failed {
                        id,
                        provisional: true,
                        error: super::offline_error(&request.url),
                        state: state_of(&web_view),
                    });
                    return;
                }
                if let Some(request) = url_request(&request) {
                    let _: *mut AnyObject = msg_send![&*web_view, loadRequest: &*request];
                } else {
                    report(Event::Failed {
                        id,
                        provisional: true,
                        error: LoadError {
                            domain: "NSURLErrorDomain".into(),
                            code: -1000,
                            description: "bad URL".into(),
                            url: request.url,
                        },
                        state: state_of(&web_view),
                    });
                }
            }
            Command::LoadFile { url, read_access, .. } => {
                let (Some(file), Some(access)) = (ns_url(&url), ns_url(&read_access)) else {
                    return;
                };
                let _: *mut AnyObject =
                    msg_send![&*web_view, loadFileURL: &*file, allowingReadAccessToURL: &*access];
            }
            Command::Evaluate { script, token, .. } => {
                let block = RcBlock::new(move |result: *mut AnyObject, error: *mut AnyObject| {
                    let result = if error.is_null() {
                        Ok(json_value(result))
                    } else {
                        let error = error_of(error, "");
                        Err(error.description)
                    };
                    report(Event::Evaluated { id, token, result });
                    with_view(id, |view| request_snapshot(view, id));
                });
                let _: () = msg_send![
                    &*web_view,
                    evaluateJavaScript: &*ns_string(&script),
                    completionHandler: &*block
                ];
            }
            Command::GoBack { .. } => {
                let _: *mut AnyObject = msg_send![&*web_view, goBack];
            }
            Command::GoForward { .. } => {
                let _: *mut AnyObject = msg_send![&*web_view, goForward];
            }
            Command::Reload { .. } => {
                let _: *mut AnyObject = msg_send![&*web_view, reload];
            }
            Command::Stop { .. } => {
                let _: () = msg_send![&*web_view, stopLoading];
            }
            Command::Decide { token, allow, .. } => {
                if let Some(block) = view.decisions.remove(&token) {
                    // WKNavigationActionPolicyAllow and Cancel.
                    block.call((if allow { 1 } else { 0 },));
                }
            }
            Command::AnswerDialog { token, accept, text, .. } => {
                if let Some(handler) = view.dialogs.remove(&token) {
                    handler.answer(accept, text.as_deref());
                }
            }
            Command::Scripts { scripts, handlers, .. } => {
                view.settings.scripts = scripts;
                view.settings.handlers = handlers;
                install_scripts(view, id);
            }
            Command::SetUserAgent { user_agent, .. } => {
                let agent = user_agent.as_deref().map(ns_string);
                let agent_ptr = agent.as_deref().map_or(ptr::null(), |agent| agent as *const AnyObject);
                let _: () = msg_send![&*web_view, setCustomUserAgent: agent_ptr];
            }
            Command::Touch { phase, x, y, .. } => touch(view, id, phase, x, y),
            Command::Type { text, .. } => evaluate_quietly(view, id, &super::type_script(&text)),
            Command::Key { key, .. } => evaluate_quietly(view, id, &super::key_script(&key)),
            Command::Snapshot { .. } => request_snapshot(view, id),
            Command::Create { .. } | Command::Destroy { .. } => {}
        }
    }
}

fn url_request(request: &Request) -> Option<Retained<AnyObject>> {
    let url = ns_url(&request.url)?;
    unsafe {
        let mutable: Retained<AnyObject> =
            msg_send![class(c"NSMutableURLRequest").ok()?, requestWithURL: &*url];
        if !request.method.is_empty() {
            let _: () = msg_send![&*mutable, setHTTPMethod: &*ns_string(&request.method)];
        }
        for (name, value) in &request.headers {
            let _: () = msg_send![
                &*mutable,
                setValue: &*ns_string(value),
                forHTTPHeaderField: &*ns_string(name)
            ];
        }
        if let Some(body) = &request.body {
            let data: Retained<AnyObject> = msg_send![
                class(c"NSData").ok()?,
                dataWithBytes: body.as_ptr().cast::<c_void>(),
                length: body.len()
            ];
            let _: () = msg_send![&*mutable, setHTTPBody: &*data];
        }
        Some(mutable)
    }
}

/// Runs JavaScript for input, then shows the result.
fn evaluate_quietly(view: &mut View, id: u64, script: &str) {
    let block = RcBlock::new(move |_: *mut AnyObject, _: *mut AnyObject| {
        with_view(id, |view| request_snapshot(view, id));
    });
    unsafe {
        let _: () = msg_send![
            &*view.web_view,
            evaluateJavaScript: &*ns_string(script),
            completionHandler: &*block
        ];
    }
}

/// A tap clicks where it lifts; a drag scrolls the page instead, as on a
/// touch screen.
fn touch(view: &mut View, id: u64, phase: TouchPhase, x: f64, y: f64) {
    match phase {
        TouchPhase::Began => view.touch = Some((x, y, false)),
        TouchPhase::Moved => {
            if let Some((last_x, last_y, dragging)) = view.touch {
                let (dx, dy) = (x - last_x, y - last_y);
                if dragging || dx.hypot(dy) > 8.0 {
                    evaluate_quietly(view, id, &super::scroll_script(dx, dy));
                    view.touch = Some((x, y, true));
                }
            }
        }
        TouchPhase::Ended => {
            if let Some((_, _, false)) = view.touch.take() {
                click(view, x, y);
                let delayed = id;
                // Let the page handle the click before drawing it again.
                after(Duration::from_millis(60), move || {
                    with_view(delayed, |view| request_snapshot(view, delayed));
                });
            }
        }
        TouchPhase::Cancelled => view.touch = None,
    }
}

fn click(view: &View, x: f64, y: f64) {
    unsafe {
        let window_number: isize = msg_send![&*view.window, windowNumber];
        // Window coordinates start at the bottom left.
        let location = CGPoint { x, y: view.size.1 - y };
        let event_class = class(c"NSEvent").unwrap();
        for (kind, pressure) in [(1_usize, 1.0_f32), (2, 0.0)] {
            // NSEventTypeLeftMouseDown and NSEventTypeLeftMouseUp.
            let event: *mut AnyObject = msg_send![
                event_class,
                mouseEventWithType: kind,
                location: location,
                modifierFlags: 0_usize,
                timestamp: 0.0_f64,
                windowNumber: window_number,
                context: ptr::null_mut::<AnyObject>(),
                eventNumber: 0_isize,
                clickCount: 1_isize,
                pressure: pressure
            ];
            if event.is_null() {
                continue;
            }
            if kind == 1 {
                let _: () = msg_send![&*view.web_view, mouseDown: event];
            } else {
                let _: () = msg_send![&*view.web_view, mouseUp: event];
            }
        }
    }
}

/// Runs `work` on the main queue after `delay`.
fn after(delay: Duration, work: impl FnOnce() + 'static) {
    unsafe extern "C" {
        fn dispatch_after_f(
            when: u64,
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
        fn dispatch_time(when: u64, delta: i64) -> u64;
    }
    extern "C" fn trampoline(context: *mut c_void) {
        let work = unsafe { Box::from_raw(context.cast::<Box<dyn FnOnce()>>()) };
        autoreleasepool(|_| work());
    }
    let work: Box<Box<dyn FnOnce()>> = Box::new(Box::new(work));
    unsafe {
        dispatch_after_f(
            dispatch_time(0, delay.as_nanos() as i64),
            ptr::addr_of!(_dispatch_main_q),
            Box::into_raw(work).cast(),
            trampoline,
        );
    }
}

fn request_snapshot(view: &mut View, id: u64) {
    if view.snapshot_in_flight {
        view.snapshot_again = true;
        return;
    }
    view.snapshot_in_flight = true;
    let (width, height) = (view.size.0, view.size.1);
    let pixels = (
        (width * view.scale).round().max(1.0) as usize,
        (height * view.scale).round().max(1.0) as usize,
    );
    unsafe {
        let configuration: Retained<AnyObject> = msg_send![class(c"WKSnapshotConfiguration").unwrap(), new];
        // The snapshot's width is in points of the window's screen; ask for
        // as many of those as gives the simulated screen's pixels.
        let backing: f64 = msg_send![&*view.window, backingScaleFactor];
        let backing = if backing > 0.0 { backing } else { 1.0 };
        let snapshot_width: Retained<AnyObject> = msg_send![
            class(c"NSNumber").unwrap(),
            numberWithDouble: pixels.0 as f64 / backing
        ];
        let _: () = msg_send![&*configuration, setSnapshotWidth: &*snapshot_width];
        let _: () = msg_send![&*configuration, setAfterScreenUpdates: Bool::YES];
        let block = RcBlock::new(move |image: *mut AnyObject, _error: *mut AnyObject| {
            // Same-document changes such as `location.hash` don't reach
            // the navigation delegate, so the state goes along with each
            // snapshot; the app only hears about what changed.
            report(Event::State { id, state: view_state(id) });
            if let Some(rgba) = image_pixels(image, pixels.0, pixels.1) {
                report(Event::Snapshot {
                    id,
                    width: pixels.0 as u32,
                    height: pixels.1 as u32,
                    rgba,
                });
            }
            let again = with_view(id, |view| {
                view.snapshot_in_flight = false;
                std::mem::take(&mut view.snapshot_again)
            });
            if again == Some(true) {
                with_view(id, |view| request_snapshot(view, id));
            }
        });
        let _: () = msg_send![
            &*view.web_view,
            takeSnapshotWithConfiguration: &*configuration,
            completionHandler: &*block
        ];
    }
}

/// Draws an `NSImage` into premultiplied RGBA of exactly `width` by `height`.
fn image_pixels(image: *mut AnyObject, width: usize, height: usize) -> Option<Vec<u8>> {
    if image.is_null() || width == 0 || height == 0 {
        return None;
    }
    unsafe {
        let cg_image: CGImageRef = msg_send![
            image,
            CGImageForProposedRect: ptr::null_mut::<CGRect>(),
            context: ptr::null_mut::<AnyObject>(),
            hints: ptr::null_mut::<AnyObject>()
        ];
        if cg_image.is_null() {
            return None;
        }
        let mut pixels = vec![0_u8; width * height * 4];
        let space = CGColorSpaceCreateDeviceRGB();
        let context = CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            space,
            RGBA_PREMULTIPLIED,
        );
        CGColorSpaceRelease(space);
        if context.is_null() {
            return None;
        }
        // kCGInterpolationHigh.
        CGContextSetInterpolationQuality(context, 3);
        CGContextDrawImage(
            context,
            CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize { width: width as f64, height: height as f64 },
            },
            cg_image,
        );
        CGContextRelease(context);
        Some(pixels)
    }
}

/// Makes sure AppKit has an application object, without a Dock icon when
/// Ycode made it (a headless run).
fn ensure_application() {
    unsafe {
        #[link(name = "AppKit", kind = "framework")]
        unsafe extern "C" {
            static NSApp: *mut AnyObject;
        }
        let existed = !NSApp.is_null();
        let app: *mut AnyObject = msg_send![class(c"NSApplication").unwrap(), sharedApplication];
        if !existed && !app.is_null() {
            // NSApplicationActivationPolicyProhibited.
            let _: Bool = msg_send![app, setActivationPolicy: 2_isize];
        }
    }
}

fn create(id: u64, width: f64, height: f64, scale: f64, settings: Settings) -> Result<(), String> {
    ensure_application();
    let delegate_class = delegate_class()?;
    unsafe {
        let configuration: Retained<AnyObject> = msg_send![class(c"WKWebViewConfiguration")?, new];
        let preferences: *mut AnyObject = msg_send![&*configuration, preferences];
        let _: () = msg_send![preferences, setJavaScriptEnabled: Bool::new(settings.javascript)];
        let delegate: Retained<AnyObject> = msg_send![delegate_class, new];
        set_id(&delegate, id);
        let frame = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize { width, height },
        };
        let web_view: Allocated<AnyObject> = msg_send![class(c"WKWebView")?, alloc];
        let web_view: Option<Retained<AnyObject>> =
            msg_send![web_view, initWithFrame: frame, configuration: &*configuration];
        let web_view = web_view.ok_or("WKWebView could not be made.")?;
        let _: () = msg_send![&*web_view, setNavigationDelegate: &*delegate];
        let _: () = msg_send![&*web_view, setUIDelegate: &*delegate];
        if settings.inspectable {
            let responds: Bool = msg_send![&*web_view, respondsToSelector: sel!(setInspectable:)];
            if responds.as_bool() {
                let _: () = msg_send![&*web_view, setInspectable: Bool::YES];
            }
        }
        if let Some(agent) = &settings.user_agent {
            let _: () = msg_send![&*web_view, setCustomUserAgent: &*ns_string(agent)];
        }
        // A borderless window off every screen, which keeps the page
        // "visible" to WebKit without showing it.
        let window: Allocated<AnyObject> = msg_send![class(c"NSWindow")?, alloc];
        let window_frame = CGRect {
            origin: CGPoint { x: -20000.0, y: -20000.0 },
            size: CGSize { width, height },
        };
        let window: Option<Retained<AnyObject>> = msg_send![
            window,
            initWithContentRect: window_frame,
            styleMask: 0_usize,
            backing: 2_usize,
            defer: Bool::NO
        ];
        let window = window.ok_or("The web view's window could not be made.")?;
        let _: () = msg_send![&*window, setReleasedWhenClosed: Bool::NO];
        let _: () = msg_send![&*window, setIgnoresMouseEvents: Bool::YES];
        let _: () = msg_send![&*window, setContentView: &*web_view];
        let _: () = msg_send![&*window, orderFrontRegardless];
        let mut view = View {
            web_view,
            window,
            _delegate: delegate,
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
        install_scripts(&mut view, id);
        VIEWS.with(|views| views.borrow_mut().insert(id, view));
    }
    Ok(())
}

/// Puts the configuration's user scripts and script message handlers on
/// the host view.
fn install_scripts(view: &mut View, id: u64) {
    unsafe {
        let configuration: Retained<AnyObject> = msg_send![&*view.web_view, configuration];
        let controller: Retained<AnyObject> = msg_send![&*configuration, userContentController];
        let _: () = msg_send![&*controller, removeAllUserScripts];
        for (name, _) in view.handlers.drain(..) {
            let _: () = msg_send![&*controller, removeScriptMessageHandlerForName: &*ns_string(&name)];
        }
        for UserScript { source, at_start, main_frame_only } in &view.settings.scripts {
            let script: Allocated<AnyObject> = msg_send![class(c"WKUserScript").unwrap(), alloc];
            // WKUserScriptInjectionTimeAtDocumentStart and AtDocumentEnd.
            let script: Retained<AnyObject> = msg_send![
                script,
                initWithSource: &*ns_string(source),
                injectionTime: if *at_start { 0_isize } else { 1 },
                forMainFrameOnly: Bool::new(*main_frame_only)
            ];
            let _: () = msg_send![&*controller, addUserScript: &*script];
        }
        let Ok(handler_class) = handler_class() else {
            return;
        };
        for name in view.settings.handlers.clone() {
            let handler: Retained<AnyObject> = msg_send![handler_class, new];
            set_id(&handler, id);
            let _: () = msg_send![
                &*controller,
                addScriptMessageHandler: &*handler,
                name: &*ns_string(&name)
            ];
            view.handlers.push((name, handler));
        }
    }
}

fn set_id(object: &AnyObject, id: u64) {
    let ivar = object.class().instance_variable(c"ycodeId").expect("the ycodeId ivar");
    unsafe { *ivar.load_ptr::<u64>(object) = id };
}

fn id_of(object: &AnyObject) -> u64 {
    let ivar = object.class().instance_variable(c"ycodeId").expect("the ycodeId ivar");
    unsafe { *ivar.load::<u64>(object) }
}

fn navigation_type(kind: isize) -> NavigationType {
    match kind {
        0 => NavigationType::LinkActivated,
        1 => NavigationType::FormSubmitted,
        2 => NavigationType::BackForward,
        3 => NavigationType::Reload,
        4 => NavigationType::FormResubmitted,
        _ => NavigationType::Other,
    }
}

fn request_of(request: *mut AnyObject) -> Request {
    if request.is_null() {
        return Request::default();
    }
    unsafe {
        let url: *mut AnyObject = msg_send![request, URL];
        let method: *mut AnyObject = msg_send![request, HTTPMethod];
        let headers: *mut AnyObject = msg_send![request, allHTTPHeaderFields];
        let mut pairs = Vec::new();
        if !headers.is_null()
            && let serde_json::Value::Object(map) = json_value(headers)
        {
            for (name, value) in map {
                if let serde_json::Value::String(value) = value {
                    pairs.push((name, value));
                }
            }
        }
        Request {
            url: url_string(url).unwrap_or_default(),
            method: rust_string(method).unwrap_or_else(|| "GET".into()),
            headers: pairs,
            body: None,
        }
    }
}

unsafe extern "C-unwind" fn decide_policy(
    this: &AnyObject,
    _: Sel,
    _web_view: *mut AnyObject,
    action: *mut AnyObject,
    handler: *mut AnyObject,
) {
    let id = id_of(this);
    let Some(block) = (unsafe { RcBlock::<dyn Fn(isize)>::copy(handler.cast()) }) else {
        return;
    };
    unsafe {
        let request: *mut AnyObject = msg_send![action, request];
        let request = request_of(request);
        let kind: isize = msg_send![action, navigationType];
        let frame: *mut AnyObject = msg_send![action, targetFrame];
        let main_frame = frame.is_null() || {
            let main: Bool = msg_send![frame, isMainFrame];
            main.as_bool()
        };
        let network = with_view(id, |view| view.settings.network).unwrap_or(true);
        if !network && super::needs_network(&request.url) {
            // WKNavigationActionPolicyCancel; the app sees the offline error.
            block.call((0,));
            if main_frame {
                report(Event::Failed {
                    id,
                    provisional: true,
                    error: super::offline_error(&request.url),
                    state: view_state(id),
                });
            }
            return;
        }
        let token = NEXT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if with_view(id, |view| view.decisions.insert(token, block.clone())).is_none() {
            block.call((1,));
            return;
        }
        report(Event::Decide {
            id,
            token,
            request,
            navigation_type: navigation_type(kind),
            main_frame,
        });
    }
}

unsafe extern "C-unwind" fn did_start(this: &AnyObject, _: Sel, _: *mut AnyObject, _: *mut AnyObject) {
    let id = id_of(this);
    report(Event::Started { id, state: view_state(id) });
}

unsafe extern "C-unwind" fn did_commit(this: &AnyObject, _: Sel, _: *mut AnyObject, _: *mut AnyObject) {
    let id = id_of(this);
    report(Event::Committed { id, state: view_state(id) });
}

unsafe extern "C-unwind" fn did_finish(this: &AnyObject, _: Sel, _: *mut AnyObject, _: *mut AnyObject) {
    let id = id_of(this);
    report(Event::Finished { id, state: view_state(id) });
    with_view(id, |view| request_snapshot(view, id));
}

unsafe extern "C-unwind" fn did_fail(
    this: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
    _: *mut AnyObject,
    error: *mut AnyObject,
) {
    let id = id_of(this);
    let state = view_state(id);
    report(Event::Failed {
        id,
        provisional: false,
        error: error_of(error, state.url.as_deref().unwrap_or_default()),
        state,
    });
}

unsafe extern "C-unwind" fn did_fail_provisional(
    this: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
    _: *mut AnyObject,
    error: *mut AnyObject,
) {
    let id = id_of(this);
    let state = view_state(id);
    let url = unsafe {
        let info: *mut AnyObject = if error.is_null() { ptr::null_mut() } else { msg_send![error, userInfo] };
        let key = ns_string("NSErrorFailingURLStringKey");
        let failing: *mut AnyObject = if info.is_null() { ptr::null_mut() } else { msg_send![info, objectForKey: &*key] };
        rust_string(failing).unwrap_or_default()
    };
    report(Event::Failed {
        id,
        provisional: true,
        error: error_of(error, &url),
        state,
    });
}

unsafe extern "C-unwind" fn did_terminate(this: &AnyObject, _: Sel, _: *mut AnyObject) {
    report(Event::Terminated { id: id_of(this) });
}

/// Whether a `WKFrameInfo` is the main frame, and its URL.
fn frame_of(frame: *mut AnyObject) -> (bool, String) {
    if frame.is_null() {
        return (true, String::new());
    }
    unsafe {
        let main: Bool = msg_send![frame, isMainFrame];
        let request: *mut AnyObject = msg_send![frame, request];
        (main.as_bool(), request_of(request).url)
    }
}

/// Hands a JavaScript dialog to the app, which answers it with
/// [`Command::AnswerDialog`]; the page waits until then, as it waits for a
/// user on a device.
fn open_dialog(
    id: u64,
    kind: DialogKind,
    message: *mut AnyObject,
    default_text: Option<String>,
    frame: *mut AnyObject,
    handler: DialogHandler,
) {
    let token = NEXT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (main_frame, url) = frame_of(frame);
    let Some(handler) = with_view(id, |view| view.dialogs.insert(token, handler)) else {
        return;
    };
    // A token is never reused, so nothing was replaced.
    debug_assert!(handler.is_none());
    report(Event::Dialog {
        id,
        token,
        kind,
        message: rust_string(message).unwrap_or_default(),
        default_text,
        url,
        main_frame,
    });
}

unsafe extern "C-unwind" fn alert_panel(
    this: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
    message: *mut AnyObject,
    frame: *mut AnyObject,
    handler: *mut AnyObject,
) {
    if let Some(block) = unsafe { RcBlock::<dyn Fn()>::copy(handler.cast()) } {
        open_dialog(id_of(this), DialogKind::Alert, message, None, frame, DialogHandler::Alert(block));
    }
}

unsafe extern "C-unwind" fn confirm_panel(
    this: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
    message: *mut AnyObject,
    frame: *mut AnyObject,
    handler: *mut AnyObject,
) {
    if let Some(block) = unsafe { RcBlock::<dyn Fn(Bool)>::copy(handler.cast()) } {
        let handler = DialogHandler::Confirm(block);
        open_dialog(id_of(this), DialogKind::Confirm, message, None, frame, handler);
    }
}

unsafe extern "C-unwind" fn prompt_panel(
    this: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
    prompt: *mut AnyObject,
    default_text: *mut AnyObject,
    frame: *mut AnyObject,
    handler: *mut AnyObject,
) {
    if let Some(block) = unsafe { RcBlock::<dyn Fn(*mut AnyObject)>::copy(handler.cast()) } {
        let handler = DialogHandler::Prompt(block);
        let default_text = rust_string(default_text);
        open_dialog(id_of(this), DialogKind::Prompt, prompt, default_text, frame, handler);
    }
}

unsafe extern "C-unwind" fn did_receive_message(
    this: &AnyObject,
    _: Sel,
    _: *mut AnyObject,
    message: *mut AnyObject,
) {
    let id = id_of(this);
    unsafe {
        let name: *mut AnyObject = msg_send![message, name];
        let body: *mut AnyObject = msg_send![message, body];
        let frame: *mut AnyObject = msg_send![message, frameInfo];
        let (main_frame, url) = frame_of(frame);
        report(Event::Message {
            id,
            name: rust_string(name).unwrap_or_default(),
            body: json_value(body),
            main_frame,
            url,
        });
    }
    with_view(id, |view| request_snapshot(view, id));
}

fn delegate_class() -> Result<&'static AnyClass, String> {
    static CLASS: std::sync::OnceLock<Result<usize, String>> = std::sync::OnceLock::new();
    CLASS
        .get_or_init(|| {
            if let Some(existing) = AnyClass::get(c"YcodeWebViewDelegate") {
                return Ok(existing as *const AnyClass as usize);
            }
            let mut builder = ClassBuilder::new(c"YcodeWebViewDelegate", AnyClass::get(c"NSObject").ok_or("No NSObject.")?)
                .ok_or("The web view delegate class could not be made.")?;
            builder.add_ivar::<u64>(c"ycodeId");
            for name in [c"WKNavigationDelegate", c"WKUIDelegate"] {
                if let Some(protocol) = AnyProtocol::get(name) {
                    builder.add_protocol(protocol);
                }
            }
            unsafe {
                builder.add_method(
                    sel!(webView:decidePolicyForNavigationAction:decisionHandler:),
                    decide_policy as unsafe extern "C-unwind" fn(_, _, _, _, _),
                );
                builder.add_method(
                    sel!(webView:didStartProvisionalNavigation:),
                    did_start as unsafe extern "C-unwind" fn(_, _, _, _),
                );
                builder.add_method(
                    sel!(webView:didCommitNavigation:),
                    did_commit as unsafe extern "C-unwind" fn(_, _, _, _),
                );
                builder.add_method(
                    sel!(webView:didFinishNavigation:),
                    did_finish as unsafe extern "C-unwind" fn(_, _, _, _),
                );
                builder.add_method(
                    sel!(webView:didFailNavigation:withError:),
                    did_fail as unsafe extern "C-unwind" fn(_, _, _, _, _),
                );
                builder.add_method(
                    sel!(webView:didFailProvisionalNavigation:withError:),
                    did_fail_provisional as unsafe extern "C-unwind" fn(_, _, _, _, _),
                );
                builder.add_method(
                    sel!(webViewWebContentProcessDidTerminate:),
                    did_terminate as unsafe extern "C-unwind" fn(_, _, _),
                );
                builder.add_method(
                    sel!(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:),
                    alert_panel as unsafe extern "C-unwind" fn(_, _, _, _, _, _),
                );
                builder.add_method(
                    sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:),
                    confirm_panel as unsafe extern "C-unwind" fn(_, _, _, _, _, _),
                );
                builder.add_method(
                    sel!(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:),
                    prompt_panel as unsafe extern "C-unwind" fn(_, _, _, _, _, _, _),
                );
            }
            Ok(builder.register() as *const AnyClass as usize)
        })
        .as_ref()
        .map(|&address| unsafe { &*(address as *const AnyClass) })
        .map_err(Clone::clone)
}

fn handler_class() -> Result<&'static AnyClass, String> {
    static CLASS: std::sync::OnceLock<Result<usize, String>> = std::sync::OnceLock::new();
    CLASS
        .get_or_init(|| {
            if let Some(existing) = AnyClass::get(c"YcodeScriptMessageHandler") {
                return Ok(existing as *const AnyClass as usize);
            }
            let mut builder = ClassBuilder::new(c"YcodeScriptMessageHandler", AnyClass::get(c"NSObject").ok_or("No NSObject.")?)
                .ok_or("The script message handler class could not be made.")?;
            builder.add_ivar::<u64>(c"ycodeId");
            if let Some(protocol) = AnyProtocol::get(c"WKScriptMessageHandler") {
                builder.add_protocol(protocol);
            }
            unsafe {
                builder.add_method(
                    sel!(userContentController:didReceiveScriptMessage:),
                    did_receive_message as unsafe extern "C-unwind" fn(_, _, _, _),
                );
            }
            Ok(builder.register() as *const AnyClass as usize)
        })
        .as_ref()
        .map(|&address| unsafe { &*(address as *const AnyClass) })
        .map_err(Clone::clone)
}
