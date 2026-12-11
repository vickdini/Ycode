//! Lets `ycode mcp` drive a running app: when `YCODE_CONTROL` names the
//! address the MCP server listens on, the simulator connects to it, proves
//! itself with `YCODE_CONTROL_TOKEN`, and runs the commands it sends, one
//! JSON object per line, answering each with one JSON line:
//!
//! - `{"cmd": "screenshot"}`: the frame as a PNG (base64) scaled to points,
//!   so its coordinates are the ones taps use, or in pixels with `"full": true`;
//! - `{"cmd": "tap", "x": …, "y": …}`, in points;
//! - `{"cmd": "swipe", "x1", "y1", "x2", "y2", "ms"}`;
//! - `{"cmd": "type", "text": …}`: typed key by key;
//! - `{"cmd": "keys", "keys": …}`: a `YCODE_KEYS` script, such as `enter` or `cmd+a`;
//! - `{"cmd": "open_url", "url": …}`, `{"cmd": "home"}`, `{"cmd": "open_app"}`;
//! - `{"cmd": "start_recording", "path": …, "with_frame": …}` and
//!   `{"cmd": "stop_recording"}`: a video of the screen (simulator_record.rs);
//! - `{"cmd": "ui_tree"}`: the accessibility tree (simulator_accessibility.rs)
//!   as `{"screen": {"width", "height"}, "elements": [{"id", "role", "label",
//!   "value", "hint", "identifier", "traits", "frame", "center", "children"}]}`,
//!   in points; `"text": true` adds it as compact text;
//! - `{"cmd": "tap_element", "label" | "id" | "identifier": …, "role", "index",
//!   "scroll"}`: reads the tree and taps the centre of the one element that
//!   matches, first scrolling it into view (unless `"scroll": false`);
//! - `{"cmd": "perform_action", <element>, "action", "direction", "name",
//!   "text"}`: performs an accessibility action as VoiceOver does
//!   (`activate`, `increment`, `decrement`, `scroll`, `escape`, `custom`,
//!   `set_text`) and reports what changed in the tree and what the app
//!   announced; `{"cmd": "scroll", "direction", <element>?}` is the scroll
//!   action;
//! - `{"cmd": "focus", <element> | "move": "next" | "previous" | "first" |
//!   "last"}`: moves the screen reader's focus, as VoiceOver's swipes do;
//! - `{"cmd": "announcements", "all", "new_only"}`: what the app posted with
//!   `UIAccessibilityPostNotification`;
//! - `{"cmd": "keyboard", "hardware": bool, "software": true | false |
//!   "toggle"}`: I/O ▸ Keyboard's Connect Hardware Keyboard and Toggle
//!   Software Keyboard; answers with both settings, whether the on-screen
//!   keyboard is showing, and its keys (simulator_soft_keyboard.rs).
//!
//! The element in these commands is named as for `tap_element`.
//!
//! The window and headless runs both serve it; the screenshot comes from a
//! closure each provides.

use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    sync::mpsc,
    thread,
    time::Duration,
};

use base64::Engine;

use crate::{
    simulator::{SimulatorCommand, TouchEvent},
    simulator_accessibility::{Answer, Message, Query, Tree, UiElement, Want},
    simulator_canvas::RenderedFrame,
    simulator_device::{DeviceOrientation, DeviceProfile},
    simulator_keyboard::KeyInput,
    simulator_lifecycle::LifecycleEvent,
};

/// The latest frame, when the app has drawn one.
pub type FrameSource = Box<dyn Fn() -> Option<RenderedFrame> + Send>;

/// Connects to the MCP server in `YCODE_CONTROL`, if set, and serves its
/// commands on a thread until it disconnects.
pub fn serve_from_env(commands: mpsc::Sender<SimulatorCommand>, device: DeviceProfile, frames: FrameSource) {
    let Some(address) = std::env::var("YCODE_CONTROL").ok().filter(|value| !value.is_empty()) else {
        return;
    };
    let token = std::env::var("YCODE_CONTROL_TOKEN").unwrap_or_default();
    thread::spawn(move || {
        if let Err(error) = serve(&address, &token, &commands, device, &frames) {
            eprintln!("ycode: the MCP control connection ended: {error}");
        }
    });
}

fn serve(
    address: &str,
    token: &str,
    commands: &mpsc::Sender<SimulatorCommand>,
    device: DeviceProfile,
    frames: &FrameSource,
) -> std::io::Result<()> {
    let stream = TcpStream::connect(address)?;
    let mut writer = stream.try_clone()?;
    writeln!(writer, "{}", serde_json::json!({ "hello": token }))?;
    let mut state = ReaderState::default();
    for line in BufReader::new(stream).lines() {
        let line = line?;
        let reply = match serde_json::from_str::<serde_json::Value>(&line) {
            Ok(request) => run(&request, commands, device, frames, &mut state).unwrap_or_else(|error| {
                serde_json::json!({ "ok": false, "error": error })
            }),
            Err(error) => serde_json::json!({ "ok": false, "error": error.to_string() }),
        };
        writeln!(writer, "{reply}")?;
    }
    Ok(())
}

/// `xcrun simctl status_bar`: `{"cmd": "status_bar", "clear": true,
/// "override": {"time": "9:41", "batteryLevel": 50, …}}` clears the
/// overrides, then adds those given (simctl's flag names), and replies with
/// the overrides now in force.
fn status_bar(request: &serde_json::Value) -> Result<serde_json::Value, String> {
    use crate::simulator_status_bar::{self as status_bar, Overrides};
    let mut overrides = Overrides::default();
    match &request["override"] {
        serde_json::Value::Null => {}
        serde_json::Value::Object(pairs) => {
            for (key, value) in pairs {
                let value = match value {
                    serde_json::Value::String(text) => text.clone(),
                    serde_json::Value::Number(number) => number.to_string(),
                    _ => return Err(format!("override {key} must be a string or a number")),
                };
                overrides.set(key, &value)?;
            }
        }
        _ => return Err("override must be an object of simctl status_bar flags and values".into()),
    }
    if request["clear"].as_bool().unwrap_or(false) {
        status_bar::clear_overrides();
    }
    status_bar::add_overrides(&overrides);
    let now = status_bar::overrides();
    Ok(serde_json::json!({ "ok": true, "overrides": now.to_spec(), "text": now.describe() }))
}

fn number(request: &serde_json::Value, key: &str) -> Result<f64, String> {
    request[key].as_f64().ok_or_else(|| format!("{key} must be a number"))
}

fn run(
    request: &serde_json::Value,
    commands: &mpsc::Sender<SimulatorCommand>,
    device: DeviceProfile,
    frames: &FrameSource,
    state: &mut ReaderState,
) -> Result<serde_json::Value, String> {
    let send = |command| commands.send(command).map_err(|_| "the app has stopped".to_owned());
    let app = App { commands, device, frames };
    match request["cmd"].as_str().unwrap_or("") {
        "screenshot" => {
            let frame = frames().ok_or("the app hasn't drawn a frame yet")?;
            screenshot(&frame, device, request["full"].as_bool().unwrap_or(false))
        }
        "tap" => {
            let (x, y) = (number(request, "x")?, number(request, "y")?);
            // Back to back: on a slow host, a pause in real time can become
            // a long press in the app's time.
            send(SimulatorCommand::Touch(TouchEvent::Began { x, y }))?;
            send(SimulatorCommand::Touch(TouchEvent::Ended { x, y }))?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "swipe" => {
            let (x1, y1) = (number(request, "x1")?, number(request, "y1")?);
            let (x2, y2) = (number(request, "x2")?, number(request, "y2")?);
            let ms = request["ms"].as_u64().unwrap_or(300).clamp(50, 5000);
            const STEPS: u64 = 12;
            send(SimulatorCommand::Touch(TouchEvent::Began { x: x1, y: y1 }))?;
            for step in 1..=STEPS {
                thread::sleep(Duration::from_millis(ms / STEPS));
                let t = step as f64 / STEPS as f64;
                let (x, y) = (x1 + (x2 - x1) * t, y1 + (y2 - y1) * t);
                send(SimulatorCommand::Touch(TouchEvent::Moved { x, y }))?;
            }
            send(SimulatorCommand::Touch(TouchEvent::Ended { x: x2, y: y2 }))?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "type" | "keys" => {
            let steps = if request["cmd"] == "type" {
                type_steps(request["text"].as_str().ok_or("text must be a string")?)?
            } else {
                crate::simulator_keyboard::parse_script(request["keys"].as_str().ok_or("keys must be a string")?)?
            };
            for step in steps {
                for input in step {
                    send(SimulatorCommand::Keyboard(input))?;
                }
                thread::sleep(Duration::from_millis(20));
            }
            Ok(serde_json::json!({ "ok": true }))
        }
        "ui_tree" => {
            let tree = ui_tree(commands, device, frames)?;
            state.follow_notifications(&tree);
            let mut reply = tree.to_json();
            reply["ok"] = serde_json::json!(true);
            let focused = state.focused(&tree);
            if let Some(element) = focused {
                reply["focused"] = serde_json::json!(element.id);
            }
            if request["text"].as_bool().unwrap_or(false) {
                let mut text = tree.to_text();
                if let Some(element) = focused {
                    text.push_str(&format!("Screen reader focus: {}\n", element.describe()));
                }
                reply["text"] = serde_json::json!(text);
            }
            Ok(reply)
        }
        "tap_element" => {
            let query = Query::from_json(request);
            let (tree, element, scrolled) = if request["scroll"].as_bool().unwrap_or(true) {
                app.locate(&query, true)?
            } else {
                let tree = app.tree()?;
                let element = tree.find(&query)?.clone();
                (tree, element, 0)
            };
            let [x, y] = element.tap_point(tree.screen).ok_or_else(|| {
                format!("{} is off screen; scroll it into view first.", element.describe())
            })?;
            app.tap(x, y)?;
            let mut reply = serde_json::json!({ "ok": true, "x": x, "y": y, "element": element.to_json(tree.screen) });
            if scrolled > 0 {
                reply["scrolled"] = scrolled.into();
            }
            Ok(reply)
        }
        "perform_action" | "scroll" => {
            let action = if request["cmd"] == "scroll" { "scroll" } else { request["action"].as_str().unwrap_or("") };
            perform(&app, state, action, request)
        }
        "focus" => focus(&app, state, request),
        "keyboard" => {
            use crate::simulator_soft_keyboard::{self as soft, KeyboardSetting};
            let mut settings = Vec::new();
            if let Some(connected) = request["hardware"].as_bool() {
                settings.push(KeyboardSetting::HardwareConnected(connected));
            }
            match &request["software"] {
                serde_json::Value::Null => {}
                serde_json::Value::Bool(show) => settings.push(KeyboardSetting::Software(*show)),
                serde_json::Value::String(value) if value == "toggle" => {
                    settings.push(KeyboardSetting::ToggleSoftware)
                }
                _ => return Err("software must be true, false, or \"toggle\"".into()),
            }
            let changed = !settings.is_empty();
            for setting in settings {
                soft::apply(setting);
                send(SimulatorCommand::SoftwareKeyboard(setting))?;
            }
            if changed {
                // Let the app show or hide the keyboard first.
                thread::sleep(Duration::from_millis(500));
            }
            let mut reply = serde_json::json!({
                "ok": true,
                "hardware": soft::hardware_connected(),
                "software": soft::software_wanted(),
                "visible": soft::visible(),
            });
            if let Some(keys) = soft::visible_keys() {
                reply["keys"] = keys;
            }
            Ok(reply)
        }
        "announcements" => {
            let all = request["all"].as_bool().unwrap_or(false);
            let since = if request["new_only"].as_bool().unwrap_or(false) { state.announcements_seen } else { 0 };
            let (posted, latest) = crate::simulator_accessibility::posted_since(since);
            state.announcements_seen = latest;
            let tree = app.tree().ok();
            let items: Vec<serde_json::Value> = posted
                .iter()
                .filter(|item| all || matches!(item.kind.as_str(), "announcement" | "screen changed"))
                .map(|item| item.to_json(tree.as_ref()))
                .collect();
            Ok(serde_json::json!({ "ok": true, "notifications": items, "latest": latest }))
        }
        "open_url" => {
            let url = request["url"].as_str().ok_or("url must be a string")?;
            send(SimulatorCommand::OpenUrl(url.to_owned()))?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "status_bar" => status_bar(request),
        "home" => {
            send(SimulatorCommand::Lifecycle(LifecycleEvent::Home))?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "open_app" => {
            send(SimulatorCommand::Lifecycle(LifecycleEvent::Open))?;
            Ok(serde_json::json!({ "ok": true }))
        }
        "start_recording" => {
            let path = request["path"].as_str().filter(|path| !path.is_empty()).ok_or("path must be a string")?;
            let framed = request["with_frame"].as_bool().unwrap_or(false).then_some(device);
            let options = crate::simulator_record::RecordOptions::new(path.into(), framed);
            let path = crate::simulator_record::start(options, frames().as_ref())?;
            Ok(serde_json::json!({ "ok": true, "path": path.to_string_lossy() }))
        }
        "stop_recording" => {
            let summary = crate::simulator_record::stop()?;
            let mut reply = summary.to_json();
            reply["ok"] = true.into();
            Ok(reply)
        }
        other => Err(format!("unknown command {other:?}")),
    }
}

/// What the control connection remembers between commands, as VoiceOver
/// does: the element it has focused and the notifications already reported.
#[derive(Default)]
struct ReaderState {
    focus: Option<u64>,
    /// The last notification whose element moved the focus.
    notifications_followed: u64,
    announcements_seen: u64,
}

impl ReaderState {
    /// Moves the focus where the app asked VoiceOver to with a screen or
    /// layout change that names an element.
    fn follow_notifications(&mut self, tree: &Tree) {
        let (posted, _) = crate::simulator_accessibility::posted_since(self.notifications_followed);
        for item in posted {
            self.notifications_followed = item.sequence;
            if item.element != 0
                && matches!(item.kind.as_str(), "screen changed" | "layout changed")
                && tree.by_object(item.element).is_some_and(|element| element.is_element)
            {
                self.focus = Some(item.element);
            }
        }
    }

    fn focused<'a>(&self, tree: &'a Tree) -> Option<&'a UiElement> {
        self.focus.and_then(|object| tree.by_object(object))
    }
}

/// `UIAccessibilityScrollDirection` values by name.
const SCROLL_DIRECTIONS: [(&str, u64); 6] =
    [("right", 1), ("left", 2), ("up", 3), ("down", 4), ("next", 5), ("previous", 6)];
/// The most pages a search for an element scrolls in each direction.
const MAX_SCROLL_PAGES: usize = 40;

/// The running app, as the accessibility commands use it.
struct App<'a> {
    commands: &'a mpsc::Sender<SimulatorCommand>,
    device: DeviceProfile,
    frames: &'a FrameSource,
}

impl App<'_> {
    fn tree(&self) -> Result<Tree, String> {
        ui_tree(self.commands, self.device, self.frames)
    }

    /// Sends UIAccessibility messages on the app's main thread and returns
    /// their answers; with `until_yes`, up to the first that answers `YES`.
    fn send(&self, messages: Vec<Message>, until_yes: bool) -> Result<Vec<Answer>, String> {
        let (reply, answer) = mpsc::channel();
        self.commands
            .send(SimulatorCommand::AccessibilityMessages { messages, until_yes, reply })
            .map_err(|_| "the app has stopped".to_owned())?;
        answer
            .recv_timeout(Duration::from_secs(60))
            .map_err(|_| "the app didn't answer the accessibility action".to_owned())
    }

    fn tap(&self, x: f64, y: f64) -> Result<(), String> {
        let send = |command| self.commands.send(command).map_err(|_| "the app has stopped".to_owned());
        send(SimulatorCommand::Touch(TouchEvent::Began { x, y }))?;
        send(SimulatorCommand::Touch(TouchEvent::Ended { x, y }))
    }

    /// The tree once the app has answered a change: read until it differs
    /// from `before` and then holds still for one read, or until `seconds`.
    fn settle(&self, before: &Tree, seconds: f64) -> Result<Tree, String> {
        let deadline = std::time::Instant::now() + Duration::from_secs_f64(seconds);
        let mut last: Option<Tree> = None;
        loop {
            thread::sleep(Duration::from_millis(200));
            let tree = self.tree()?;
            let still = last.as_ref() == Some(&tree);
            if (tree != *before && still) || std::time::Instant::now() > deadline {
                return Ok(tree);
            }
            last = Some(tree);
        }
    }

    /// Sends `accessibilityScroll:` to the first of `targets` that takes it.
    /// Returns the object that scrolled.
    fn scroll(&self, targets: &[u64], direction: u64) -> Result<Option<u64>, String> {
        let messages: Vec<Message> = targets
            .iter()
            .map(|&receiver| message(receiver, b"accessibilityScroll:", Some(direction), Want::Word))
            .collect();
        let answers = self.send(messages, true)?;
        Ok(answers.last().filter(|answer| answer.is_yes()).map(|_| targets[answers.len() - 1]))
    }

    /// Finds the element `query` names, scrolling as VoiceOver would to
    /// bring it into the tree (and onto the screen if `on_screen`): an
    /// element off screen is scrolled toward; one not in the tree yet (Flutter
    /// builds only the rows near the screen) is searched for page by page,
    /// down, then up. Returns the tree, the element, and the pages scrolled.
    fn locate(&self, query: &Query, on_screen: bool) -> Result<(Tree, UiElement, usize), String> {
        let mut tree = self.tree()?;
        let mut pages = 0;
        let mut search = [4, 3].into_iter().peekable();
        let mut toward: Option<(u64, f64)> = None;
        let mut revealed = std::collections::BTreeSet::new();
        // Whether the element has been in the tree (then a still tree after
        // a scroll doesn't mean the search reached an end).
        let mut found = false;
        loop {
            match tree.find(query) {
                Ok(element) if !on_screen || element.tap_point(tree.screen).is_some() => {
                    return Ok((tree.clone(), element.clone(), pages));
                }
                Ok(element) => {
                    if pages >= MAX_SCROLL_PAGES {
                        return Err(format!("{} stayed off screen after {pages} scrolls.", element.describe()));
                    }
                    let empty = element.frame[2] <= 0.0 || element.frame[3] <= 0.0;
                    if empty && revealed.insert(element.object) {
                        // A hidden element (built, but outside the viewport)
                        // has no frame. VoiceOver reaches it by moving its
                        // focus there, and Flutter's engine then shows it
                        // on screen; the focus goes again at once.
                        self.send(
                            vec![
                                message(element.object, b"accessibilityElementDidBecomeFocused", None, Want::Word),
                                message(element.object, b"accessibilityElementDidLoseFocus", None, Want::Word),
                            ],
                            false,
                        )?;
                    } else {
                        // Scroll toward it: the way its frame lies, the other
                        // way if that took it further; for a hidden element,
                        // the way it lies in reading order.
                        let distance = off_screen_distance(element, tree.screen);
                        let direction = match toward {
                            _ if empty => direction_by_order(&tree, element),
                            Some((direction, before)) if distance > before + 0.5 => opposite(direction),
                            Some((direction, _)) => direction,
                            None => direction_toward(element, tree.screen),
                        };
                        let mut targets = vec![element.object];
                        targets.extend(&element.ancestors);
                        if self.scroll(&targets, direction)?.is_none() {
                            return Err(format!(
                                "{} is off screen, and nothing around it scrolls {}.",
                                element.describe(),
                                direction_name(direction)
                            ));
                        }
                        if !empty {
                            toward = Some((direction, distance));
                        }
                    }
                    found = true;
                }
                Err(error) if error.starts_with("No element matches") && query.id.is_none() => {
                    // Not built yet: page through the scrollable content.
                    let Some(&direction) = search.peek() else { return Err(error) };
                    let scrolled = pages < MAX_SCROLL_PAGES && self.scroll(&tree.all_objects(), direction)?.is_some();
                    if !scrolled {
                        search.next();
                        continue;
                    }
                }
                Err(error) => return Err(error),
            }
            pages += 1;
            let before = tree;
            tree = self.settle(&before, 3.0)?;
            if tree == before && !found {
                // The content didn't move: that end is reached.
                search.next();
            }
        }
    }
}

fn message(receiver: u64, selector: &'static [u8], argument: Option<u64>, want: Want) -> Message {
    Message { receiver, selector: std::borrow::Cow::Borrowed(selector), argument, want }
}

/// How far `element` is from the screen, in points.
fn off_screen_distance(element: &UiElement, screen: [f64; 2]) -> f64 {
    let [x, y, width, height] = element.frame;
    let dx = (-(x + width)).max(x - screen[0]).max(0.0);
    let dy = (-(y + height)).max(y - screen[1]).max(0.0);
    dx + dy
}

/// The `UIAccessibilityScrollDirection` that brings `element` closer.
/// Flutter's engine maps up and down to the semantics scroll actions that
/// reveal content above and below, and right and left to those that reveal
/// content on the left and right.
fn direction_toward(element: &UiElement, screen: [f64; 2]) -> u64 {
    let [x, y, width, height] = element.frame;
    if y + height <= 0.0 {
        3
    } else if y >= screen[1] {
        4
    } else if x + width <= 0.0 {
        1
    } else {
        2
    }
}

/// Up if `element` comes before the elements on screen in reading order,
/// else down.
fn direction_by_order(tree: &Tree, element: &UiElement) -> u64 {
    let all = tree.elements();
    let position = all.iter().position(|candidate| candidate.object == element.object);
    let first_shown = all.iter().position(|candidate| candidate.tap_point(tree.screen).is_some());
    match (position, first_shown) {
        (Some(position), Some(first)) if position < first => 3,
        _ => 4,
    }
}

fn opposite(direction: u64) -> u64 {
    match direction {
        1 => 2,
        2 => 1,
        3 => 4,
        4 => 3,
        5 => 6,
        _ => 5,
    }
}

fn direction_name(direction: u64) -> &'static str {
    SCROLL_DIRECTIONS.iter().find(|(_, value)| *value == direction).map_or("?", |(name, _)| name)
}

fn collect_adjustable<'a>(element: &'a UiElement, out: &mut Vec<&'a UiElement>) {
    if element.role == "adjustable" {
        out.push(element);
    }
    element.children.iter().for_each(|child| collect_adjustable(child, out));
}

/// Whether the request names an element.
fn names_element(query: &Query) -> bool {
    query.label.is_some() || query.id.is_some() || query.identifier.is_some()
}

/// What VoiceOver would say for the element: label, value, role, hint.
fn spoken(element: &UiElement) -> String {
    let mut parts = Vec::new();
    for text in [&element.label, &element.value] {
        if !text.is_empty() {
            parts.push(text.clone());
        }
    }
    if !matches!(element.role, "element" | "group" | "text") {
        parts.push(element.role.to_owned());
    }
    if !element.hint.is_empty() {
        parts.push(element.hint.clone());
    }
    parts.join(", ")
}

/// Performs `action` on the element the request names (or, for scroll and
/// escape, on whatever takes it) and reports what changed.
fn perform(
    app: &App,
    state: &mut ReaderState,
    action: &str,
    request: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let query = Query::from_json(request);
    let (_, since) = crate::simulator_accessibility::posted_since(u64::MAX);
    let needs_element = !matches!(action, "scroll" | "escape");
    if !names_element(&query) && needs_element {
        return Err(format!("Name the element for {action:?} with label, id, or identifier."));
    }
    let on_screen = matches!(action, "activate" | "set_text");
    let (before, mut element, scrolled) = if names_element(&query) {
        let (tree, element, scrolled) = app.locate(&query, on_screen)?;
        (tree, Some(element), scrolled)
    } else {
        (app.tree()?, None, 0)
    };
    // A label is often on a node around the slider: VoiceOver would be on
    // the adjustable element inside, so act on it when there is one.
    if matches!(action, "increment" | "decrement")
        && let Some(named) = element.as_ref().filter(|element| element.role != "adjustable")
    {
        let mut inside = Vec::new();
        named.children.iter().for_each(|child| collect_adjustable(child, &mut inside));
        if let [only] = inside.as_slice() {
            element = Some((*only).clone());
        }
    }
    let screen = before.screen;
    // The element, then the containers around it: where VoiceOver offers an
    // action the element doesn't take.
    let chain: Vec<u64> = match &element {
        Some(element) => std::iter::once(element.object).chain(element.ancestors.iter().copied()).collect(),
        None => before.all_objects(),
    };
    let target = element.as_ref().map(|element| element.object).unwrap_or_default();
    let done: String = match action {
        "activate" => {
            let element = element.as_ref().expect("activate names an element");
            let answers = app.send(vec![message(target, b"accessibilityActivate", None, Want::Word)], false)?;
            if answers.first().is_some_and(Answer::is_yes) {
                "accessibilityActivate returned YES".into()
            } else {
                // As iOS does when accessibilityActivate returns NO: a tap at
                // the activation point (the frame's centre unless the
                // element says otherwise).
                let point = app.send(vec![message(target, b"accessibilityActivationPoint", None, Want::Point)], false)?;
                let [x, y] = match point.first() {
                    Some(Answer::Point(point)) => *point,
                    _ => element
                        .tap_point(screen)
                        .ok_or_else(|| format!("{} is off screen.", element.describe()))?,
                };
                app.tap(x, y)?;
                format!("accessibilityActivate returned NO; tapped the activation point ({}, {})", x.round(), y.round())
            }
        }
        "increment" | "decrement" => {
            let selector: &'static [u8] =
                if action == "increment" { b"accessibilityIncrement" } else { b"accessibilityDecrement" };
            let adjustable = element.as_ref().is_some_and(|element| element.role == "adjustable");
            let answers = app.send(vec![message(target, selector, None, Want::Word)], false)?;
            if !adjustable || matches!(answers.first(), Some(Answer::Missing) | None) {
                return Err(format!(
                    "{} doesn't implement {}; only adjustable elements (sliders, steppers) do.",
                    element.as_ref().map(UiElement::describe).unwrap_or_default(),
                    String::from_utf8_lossy(selector)
                ));
            }
            format!("sent {}", String::from_utf8_lossy(selector))
        }
        "scroll" => {
            let name = request["direction"].as_str().unwrap_or("down");
            let direction = SCROLL_DIRECTIONS
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| *value)
                .ok_or_else(|| format!("direction must be one of up, down, left, right, next, previous, not {name:?}"))?;
            let scrolled = app.scroll(&chain, direction)?.ok_or_else(|| match &element {
                Some(element) => format!("Neither {} nor anything around it scrolls {name}.", element.describe()),
                None => format!("Nothing on the screen scrolls {name} (the end may be reached)."),
            })?;
            match before.by_object(scrolled) {
                Some(element) => format!("{} scrolled {name}", element.describe()),
                None => format!("scrolled {name}"),
            }
        }
        "escape" => {
            let messages = chain
                .iter()
                .map(|&receiver| message(receiver, b"accessibilityPerformEscape", None, Want::Word))
                .collect();
            let answers = app.send(messages, true)?;
            if !answers.last().is_some_and(Answer::is_yes) {
                return Err("Nothing took the escape action (accessibilityPerformEscape returned NO everywhere).".into());
            }
            let handler = chain[answers.len() - 1];
            match before.by_object(handler) {
                Some(element) => format!("{} performed escape", element.describe()),
                None => "escaped".into(),
            }
        }
        "custom" => {
            let element = element.as_ref().expect("custom names an element");
            let wanted = request["name"].as_str().ok_or("name must be the custom action's name")?;
            let lower = wanted.trim().to_lowercase();
            let action = element
                .custom_actions
                .iter()
                .find(|action| action.name.trim().to_lowercase() == lower)
                .or_else(|| element.custom_actions.iter().find(|action| action.name.to_lowercase().contains(&lower)))
                .ok_or_else(|| {
                    format!("{} has no custom action {wanted:?}; it has {:?}.", element.describe(), element.action_names())
                })?;
            if action.target == 0 || action.selector.is_empty() {
                return Err(format!("The custom action {:?} uses a handler block, which Ycode can't invoke yet.", action.name));
            }
            let invoke = Message {
                receiver: action.target,
                selector: std::borrow::Cow::Owned(action.selector.clone().into_bytes()),
                argument: Some(action.object),
                want: Want::Word,
            };
            let answers = app.send(vec![invoke], false)?;
            match answers.first() {
                Some(answer) if answer.is_yes() => format!("invoked custom action {:?}", action.name),
                Some(Answer::Missing) | None => {
                    return Err(format!("The custom action's target doesn't implement {}.", action.selector));
                }
                Some(_) => format!("custom action {:?} returned NO", action.name),
            }
        }
        "set_text" => {
            let element = element.as_ref().expect("set_text names an element");
            if !matches!(element.role, "text field" | "search field") {
                return Err(format!("{} isn't a text field.", element.describe()));
            }
            let text = request["text"].as_str().ok_or("text must be a string")?;
            // VoiceOver activates the field (a tap when the element doesn't
            // handle activation itself), then the keyboard replaces its text.
            let answers = app.send(vec![message(target, b"accessibilityActivate", None, Want::Word)], false)?;
            if !answers.first().is_some_and(Answer::is_yes) {
                let [x, y] = element.tap_point(screen).ok_or("the text field is off screen")?;
                app.tap(x, y)?;
            }
            thread::sleep(Duration::from_millis(400));
            let mut steps = crate::simulator_keyboard::parse_script("cmd+a;backspace")?;
            steps.extend(type_steps(text)?);
            for step in steps {
                for input in step {
                    app.commands
                        .send(SimulatorCommand::Keyboard(input))
                        .map_err(|_| "the app has stopped".to_owned())?;
                }
                thread::sleep(Duration::from_millis(20));
            }
            format!("focused the field and typed {} characters", text.chars().count())
        }
        other => {
            return Err(format!(
                "Unknown action {other:?}: use activate, increment, decrement, scroll, escape, custom, or set_text."
            ));
        }
    };
    let mut after = app.settle(&before, if action == "set_text" { 4.0 } else { 2.5 })?;
    if action == "set_text"
        && let (Some(element), Some(text)) = (&element, request["text"].as_str())
    {
        // The keys may still be arriving: wait until the field shows them.
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while after.by_object(element.object).is_some_and(|now| now.value != text)
            && std::time::Instant::now() < deadline
        {
            after = app.settle(&after, 1.0)?;
        }
    }
    state.follow_notifications(&after);
    let changes = before.changes(&after);
    let (posted, _) = crate::simulator_accessibility::posted_since(since);
    let announcements: Vec<serde_json::Value> = posted
        .iter()
        .filter(|item| matches!(item.kind.as_str(), "announcement" | "screen changed") && item.text.is_some())
        .map(|item| item.to_json(Some(&after)))
        .collect();
    let mut reply = serde_json::json!({
        "ok": true,
        "action": action,
        "result": done,
        "changes": changes,
        "announcements": announcements,
    });
    if let Some(element) = &element {
        reply["element"] = element.to_json(screen);
        if let Some(now) = after.by_object(element.object) {
            reply["element_after"] = now.to_json(after.screen);
        }
    }
    if scrolled > 0 {
        reply["scrolled"] = scrolled.into();
    }
    Ok(reply)
}

/// Moves the screen reader's focus to a named element or through the
/// elements in reading order, as VoiceOver's swipes do: the old element gets
/// `accessibilityElementDidLoseFocus` and the new one
/// `accessibilityElementDidBecomeFocused` (Flutter's engine scrolls a hidden
/// element into view then).
fn focus(app: &App, state: &mut ReaderState, request: &serde_json::Value) -> Result<serde_json::Value, String> {
    let query = Query::from_json(request);
    let tree = app.tree()?;
    state.follow_notifications(&tree);
    let order = tree.focusable();
    if order.is_empty() {
        return Err("The screen has no accessibility elements to focus.".into());
    }
    let current = state.focus.and_then(|object| order.iter().position(|element| element.object == object));
    let (before, next) = if names_element(&query) {
        let (tree, element, _) = app.locate(&query, false)?;
        (tree, element)
    } else {
        let movement = request["move"].as_str().unwrap_or("next");
        let index = match (movement, current) {
            ("first", _) | ("next", None) => 0,
            ("last", _) | ("previous", None) => order.len() - 1,
            ("next", Some(index)) if index + 1 < order.len() => index + 1,
            ("previous", Some(index)) if index > 0 => index - 1,
            ("next" | "previous", Some(_)) => {
                return Err(format!(
                    "The focus is already on the {} element, {}.",
                    if movement == "next" { "last" } else { "first" },
                    order[current.unwrap_or_default()].describe()
                ));
            }
            (other, _) => return Err(format!("move must be next, previous, first, or last, not {other:?}")),
        };
        let element = order[index].clone();
        (tree.clone(), element)
    };
    let mut messages = Vec::new();
    if let Some(old) = state.focus.filter(|&old| old != next.object && before.by_object(old).is_some()) {
        messages.push(message(old, b"accessibilityElementDidLoseFocus", None, Want::Word));
    }
    messages.push(message(next.object, b"accessibilityElementDidBecomeFocused", None, Want::Word));
    app.send(messages, false)?;
    state.focus = Some(next.object);
    let after = app.settle(&before, 1.5)?;
    let now = after.by_object(next.object).unwrap_or(&next);
    let mut reply = serde_json::json!({
        "ok": true,
        "element": now.to_json(after.screen),
        "spoken": spoken(now),
    });
    let order = after.focusable();
    if let Some(index) = order.iter().position(|element| element.object == next.object) {
        reply["position"] = serde_json::json!(format!("{} of {}", index + 1, order.len()));
    }
    Ok(reply)
}

/// Asks the app for its accessibility tree. Flutter builds its semantics
/// tree after the first frames, so an empty tree is asked for again for a
/// few seconds.
fn ui_tree(
    commands: &mpsc::Sender<SimulatorCommand>,
    device: DeviceProfile,
    frames: &FrameSource,
) -> Result<Tree, String> {
    let screen = frames()
        .map(|frame| DeviceOrientation::from_frame(&frame).logical_size(device))
        .unwrap_or_else(|| device.logical_size());
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (reply, answer) = mpsc::channel();
        commands
            .send(SimulatorCommand::AccessibilityTree(reply))
            .map_err(|_| "the app has stopped".to_owned())?;
        let (raw, truncated) = answer
            .recv_timeout(Duration::from_secs(60))
            .map_err(|_| "the app didn't answer for its accessibility tree; it may still be starting".to_owned())??;
        let tree = Tree::new(raw, screen, truncated);
        if !tree.roots.is_empty() || std::time::Instant::now() > deadline {
            return Ok(tree);
        }
        thread::sleep(Duration::from_millis(250));
    }
}

/// The key presses typing `text`, as a `YCODE_KEYS` `type:` step makes
/// them; semicolons, which end such steps, go in as text.
fn type_steps(text: &str) -> Result<Vec<Vec<KeyInput>>, String> {
    let mut steps = Vec::new();
    for (index, part) in text.split(';').enumerate() {
        if index > 0 {
            steps.push(vec![KeyInput::Text(";".into())]);
        }
        if !part.is_empty() {
            steps.extend(crate::simulator_keyboard::parse_script(&format!("type:{part}"))?);
        }
    }
    Ok(steps)
}

/// The frame as PNG, scaled to points unless `full`, with its sizes.
fn screenshot(frame: &RenderedFrame, device: DeviceProfile, full: bool) -> Result<serde_json::Value, String> {
    let [width, height] = DeviceOrientation::from_frame(frame).logical_size(device);
    let image = image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels.clone())
        .ok_or("the frame has the wrong size")?;
    let image = if full {
        image
    } else {
        image::imageops::resize(
            &image,
            width.round() as u32,
            height.round() as u32,
            image::imageops::FilterType::Triangle,
        )
    };
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(image.clone())
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    Ok(serde_json::json!({
        "ok": true,
        "width_points": width,
        "height_points": height,
        "width_pixels": image.width(),
        "height_pixels": image.height(),
        "png": base64::engine::general_purpose::STANDARD.encode(png),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_semicolons_as_text() {
        let steps = type_steps("a;b").unwrap();
        assert_eq!(steps.len(), 3);
        assert!(matches!(steps[1].as_slice(), [KeyInput::Text(text)] if text == ";"));
        assert_eq!(type_steps(";").unwrap().len(), 1);
    }

    #[test]
    fn serves_commands_over_a_socket() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (commands, received) = mpsc::channel();
        let device = DeviceProfile::from_option("iphone-se").unwrap();
        let [w, h] = device.logical_size();
        let scale = 2;
        let frame = RenderedFrame {
            width: w as u32 * scale,
            height: h as u32 * scale,
            pixels: vec![255; (w as usize * 2) * (h as usize * 2) * 4],
            frame_number: 1,
            draw_ops: 0,
            text_glyphs: 0,
        };
        thread::spawn(move || {
            let frames: FrameSource = Box::new(move || Some(frame.clone()));
            serve(&address, "secret", &commands, device, &frames).unwrap();
        });
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&line).unwrap()["hello"], "secret");
        let mut ask = |request: serde_json::Value| {
            writeln!(writer, "{request}").unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<serde_json::Value>(&line).unwrap()
        };
        let reply = ask(serde_json::json!({"cmd": "tap", "x": 10, "y": 20}));
        assert_eq!(reply["ok"], true);
        assert!(matches!(received.recv().unwrap(), SimulatorCommand::Touch(TouchEvent::Began { x, y }) if x == 10.0 && y == 20.0));
        assert!(matches!(received.recv().unwrap(), SimulatorCommand::Touch(TouchEvent::Ended { .. })));
        let shot = ask(serde_json::json!({"cmd": "screenshot"}));
        assert_eq!(shot["width_pixels"], w as u64);
        let png = base64::engine::general_purpose::STANDARD.decode(shot["png"].as_str().unwrap()).unwrap();
        assert_eq!(image::load_from_memory(&png).unwrap().height(), h as u32);
        assert_eq!(ask(serde_json::json!({"cmd": "fly"}))["ok"], false);
    }

    #[test]
    fn serves_the_accessibility_tree_and_taps_elements() {
        use crate::simulator_accessibility::RawNode;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (commands, received) = mpsc::channel();
        let device = DeviceProfile::from_option("iphone-se").unwrap();
        thread::spawn(move || {
            let frames: FrameSource = Box::new(|| None);
            serve(&address, "secret", &commands, device, &frames).unwrap();
        });
        // The app: answers tree requests and records touches.
        let (touches, touched) = mpsc::channel();
        thread::spawn(move || {
            for command in received {
                match command {
                    SimulatorCommand::AccessibilityTree(reply) => {
                        let button = RawNode {
                            is_element: true,
                            label: Some("Add one".into()),
                            traits: 1,
                            frame: [10.0, 20.0, 100.0, 40.0],
                            ..RawNode::default()
                        };
                        let root = RawNode { container: true, children: vec![RawNode::default(), button], ..RawNode::default() };
                        reply.send(Ok((vec![root], false))).unwrap();
                    }
                    SimulatorCommand::Touch(touch) => touches.send(touch).unwrap(),
                    // Nothing scrolls.
                    SimulatorCommand::AccessibilityMessages { messages, reply, .. } => {
                        reply.send(messages.iter().map(|_| crate::simulator_accessibility::Answer::Missing).collect()).unwrap();
                    }
                    _ => {}
                }
            }
        });
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut ask = |request: serde_json::Value| {
            writeln!(writer, "{request}").unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<serde_json::Value>(&line).unwrap()
        };
        let tree = ask(serde_json::json!({"cmd": "ui_tree", "text": true}));
        assert_eq!(tree["ok"], true);
        assert_eq!(tree["screen"]["width"], 375.0);
        assert_eq!(tree["elements"][0]["label"], "Add one");
        assert_eq!(tree["elements"][0]["center"], serde_json::json!({"x": 60.0, "y": 40.0}));
        assert!(tree["text"].as_str().unwrap().contains("e1 button \"Add one\" @ (60, 40)"));
        let tapped = ask(serde_json::json!({"cmd": "tap_element", "label": "ADD ONE"}));
        assert_eq!(tapped["ok"], true, "{tapped}");
        assert!(matches!(touched.recv().unwrap(), TouchEvent::Began { x, y } if x == 60.0 && y == 40.0));
        assert!(matches!(touched.recv().unwrap(), TouchEvent::Ended { .. }));
        let missing = ask(serde_json::json!({"cmd": "tap_element", "label": "Remove"}));
        assert_eq!(missing["ok"], false);
        assert!(missing["error"].as_str().unwrap().contains("No element matches"));
    }

    /// A fake app with a slider (object 7, inside container 100) that
    /// answers `accessibilityIncrement`, a list (object 9) that scrolls a
    /// row (object 11) into view, and a custom action.
    #[test]
    fn performs_actions_and_reports_changes() {
        use crate::simulator_accessibility::{CustomAction, RawNode};
        use std::sync::{Arc, Mutex};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (commands, received) = mpsc::channel();
        let device = DeviceProfile::from_option("iphone-se").unwrap();
        thread::spawn(move || {
            let frames: FrameSource = Box::new(|| None);
            serve(&address, "secret", &commands, device, &frames).unwrap();
        });
        let state = Arc::new(Mutex::new((50, 900.0, Vec::<String>::new())));
        let app_state = state.clone();
        thread::spawn(move || {
            for command in received {
                let mut state = app_state.lock().unwrap();
                match command {
                    SimulatorCommand::AccessibilityTree(reply) => {
                        let slider = RawNode {
                            object: 7,
                            is_element: true,
                            label: Some("Volume".into()),
                            value: Some(format!("{}%", state.0)),
                            traits: 1 << 12,
                            frame: [10.0, 20.0, 300.0, 40.0],
                            custom_actions: vec![CustomAction {
                                name: "Mute".into(),
                                object: 70,
                                target: 7,
                                selector: "mute:".into(),
                            }],
                            ..RawNode::default()
                        };
                        let list = RawNode { object: 9, frame: [0.0, 0.0, 375.0, 667.0], ..RawNode::default() };
                        let row = RawNode {
                            object: 11,
                            is_element: true,
                            label: Some("Row 9".into()),
                            traits: 1,
                            frame: [0.0, state.1, 375.0, 44.0],
                            ..RawNode::default()
                        };
                        let rows = RawNode { object: 101, container: true, children: vec![list, row], ..RawNode::default() };
                        let root = RawNode { object: 100, container: true, children: vec![slider, rows], ..RawNode::default() };
                        reply.send(Ok((vec![root], false))).unwrap();
                    }
                    SimulatorCommand::AccessibilityMessages { messages, reply, .. } => {
                        let mut answers = Vec::new();
                        for message in messages {
                            let selector = String::from_utf8_lossy(&message.selector).into_owned();
                            state.2.push(format!("{:x} {selector}", message.receiver));
                            answers.push(match (message.receiver, selector.as_str()) {
                                (7, "accessibilityIncrement") => {
                                    state.0 += 10;
                                    crate::simulator_accessibility::post(1008, Some("Louder".into()), 0);
                                    Answer::Word(0)
                                }
                                (7, "mute:") => {
                                    assert_eq!(message.argument, Some(70));
                                    state.0 = 0;
                                    Answer::Word(1)
                                }
                                // Down (4) scrolls the list a page.
                                (9, "accessibilityScroll:") if message.argument == Some(4) => {
                                    state.1 -= 500.0;
                                    Answer::Word(1)
                                }
                                _ => Answer::Missing,
                            });
                            if answers.last().is_some_and(Answer::is_yes) {
                                break;
                            }
                        }
                        reply.send(answers).unwrap();
                    }
                    _ => {}
                }
            }
        });
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut ask = |request: serde_json::Value| {
            writeln!(writer, "{request}").unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<serde_json::Value>(&line).unwrap()
        };
        let reply = ask(serde_json::json!({"cmd": "perform_action", "label": "volume", "action": "increment"}));
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["element_after"]["value"], "60%");
        assert_eq!(reply["changes"][0], "e1 adjustable \"Volume\": value \"50%\" -> \"60%\"");
        let announced = reply["announcements"].as_array().unwrap();
        assert!(announced.iter().any(|item| item["text"] == "Louder"), "{reply}");
        let reply = ask(serde_json::json!({"cmd": "perform_action", "label": "Volume", "action": "custom", "name": "mute"}));
        assert_eq!(reply["element_after"]["value"], "0%", "{reply}");
        // Row 9 is below the screen: the list scrolls (the row first, then
        // what contains it) until it is on screen.
        let reply = ask(serde_json::json!({"cmd": "tap_element", "label": "Row 9"}));
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["scrolled"], 1);
        assert_eq!(reply["y"], 422.0);
        let sent = state.lock().unwrap().2.clone();
        assert!(sent.ends_with(&["b accessibilityScroll:".into(), "9 accessibilityScroll:".into()]), "{sent:?}");
        // Nothing scrolls up, and nothing escapes.
        let reply = ask(serde_json::json!({"cmd": "scroll", "direction": "up"}));
        assert_eq!(reply["ok"], false);
        let reply = ask(serde_json::json!({"cmd": "perform_action", "action": "escape"}));
        assert!(reply["error"].as_str().unwrap().contains("escape"), "{reply}");
        // Focus moves in reading order.
        let first = ask(serde_json::json!({"cmd": "focus", "move": "first"}));
        assert_eq!(first["element"]["label"], "Volume", "{first}");
        assert_eq!(first["spoken"], "Volume, 0%, adjustable");
        let next = ask(serde_json::json!({"cmd": "focus"}));
        assert_eq!(next["element"]["label"], "Row 9");
        assert_eq!(next["position"], "2 of 2");
        let end = ask(serde_json::json!({"cmd": "focus", "move": "next"}));
        assert!(end["error"].as_str().unwrap().contains("last"), "{end}");
        let sent = state.lock().unwrap().2.clone();
        assert!(sent.ends_with(&["7 accessibilityElementDidLoseFocus".into(), "b accessibilityElementDidBecomeFocused".into()]), "{sent:?}");
        let tree = ask(serde_json::json!({"cmd": "ui_tree", "text": true}));
        assert!(tree["text"].as_str().unwrap().contains("Screen reader focus: e2 button \"Row 9\""), "{tree}");
    }
}
