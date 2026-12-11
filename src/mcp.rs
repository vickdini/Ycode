//! `ycode mcp`: a Model Context Protocol server (JSON-RPC over stdio) that
//! lets an AI agent run a Flutter app in Ycode and use it: take screenshots,
//! read the accessibility tree, tap (by point or by element label), swipe,
//! type, hot reload, and read the app's log.
//!
//! `run_app` starts `flutter run -d ycode` in the project, which builds the
//! app and opens it through Ycode's custom Flutter device. The simulator it
//! starts connects back to this server (simulator_control.rs) with a one-time
//! token, and takes the input and screenshot commands over that connection.
//! Hot reload and restart go to `flutter run` as the `r` and `R` keys, and its
//! output is the log.

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, ChildStdin, Command, ExitCode, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

pub const USAGE: &str = "ycode mcp  (a Model Context Protocol server on stdin and stdout)";
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_LOG_LINES: usize = 5000;

/// `ycode mcp`: serves requests until standard input closes.
pub fn run(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<ExitCode, String> {
    if args.next().is_some() {
        return Err(format!("Usage: {USAGE}"));
    }
    let mut server = Server::default();
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.handle(&line) {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{reply}");
            let _ = out.flush();
        }
    }
    server.stop();
    Ok(ExitCode::SUCCESS)
}

#[derive(Default)]
struct Server {
    session: Option<Session>,
}

impl Server {
    /// The reply to one JSON-RPC message, or `None` for a notification.
    fn handle(&mut self, line: &str) -> Option<Value> {
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(error) => {
                return Some(json!({
                    "jsonrpc": "2.0", "id": null,
                    "error": { "code": -32700, "message": format!("Parse error: {error}") }
                }));
            }
        };
        let id = message.get("id").cloned()?;
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match message["method"].as_str().unwrap_or("") {
            "initialize" => Ok(initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => Ok(self.call(&params)),
            method => Err(json!({ "code": -32601, "message": format!("Method not found: {method}") })),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
        })
    }

    /// A tool call's result; failures are tool errors the agent can read.
    fn call(&mut self, params: &Value) -> Value {
        let name = params["name"].as_str().unwrap_or("");
        let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
        match self.tool(name, &arguments) {
            Ok(content) => json!({ "content": content, "isError": false }),
            Err(error) => json!({ "content": [text(&error)], "isError": true }),
        }
    }

    fn tool(&mut self, name: &str, arguments: &Value) -> Result<Vec<Value>, String> {
        if name == "run_app" {
            self.stop();
            let mut session = Session::start(arguments)?;
            return match session.wait_until_running(arguments["timeout_seconds"].as_u64().unwrap_or(900)) {
                Ok(summary) => {
                    self.session = Some(session);
                    Ok(vec![text(&summary)])
                }
                Err(error) => {
                    session.stop();
                    Err(error)
                }
            };
        }
        if name == "stop_app" {
            return match self.session.take() {
                Some(mut session) => {
                    session.stop();
                    Ok(vec![text("Stopped the app.")])
                }
                None => Ok(vec![text("No app is running.")]),
            };
        }
        let session = self
            .session
            .as_mut()
            .ok_or("No app is running. Start one with run_app.")?;
        let number = |key: &str| arguments[key].as_f64().ok_or_else(|| format!("{key} must be a number"));
        let string = |key: &str| {
            arguments[key]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{key} must be a string"))
        };
        let done = |what: &str| Ok(vec![text(what)]);
        match name {
            "screenshot" => {
                let full = arguments["full_resolution"].as_bool().unwrap_or(false);
                let reply = session.control(json!({ "cmd": "screenshot", "full": full }))?;
                Ok(vec![
                    json!({ "type": "image", "data": reply["png"], "mimeType": "image/png" }),
                    text(&format!(
                        "The screen is {} x {} points; tap and swipe take coordinates in these points (the image is {} x {} pixels).",
                        reply["width_points"], reply["height_points"], reply["width_pixels"], reply["height_pixels"]
                    )),
                ])
            }
            "tap" => {
                let (x, y) = (number("x")?, number("y")?);
                session.control(json!({ "cmd": "tap", "x": x, "y": y }))?;
                done(&format!("Tapped ({x}, {y})."))
            }
            "swipe" => {
                session.control(json!({
                    "cmd": "swipe",
                    "x1": number("from_x")?, "y1": number("from_y")?,
                    "x2": number("to_x")?, "y2": number("to_y")?,
                    "ms": arguments["duration_ms"].as_u64().unwrap_or(300),
                }))?;
                done("Swiped.")
            }
            "type_text" => {
                session.control(json!({ "cmd": "type", "text": string("text")? }))?;
                done("Typed the text.")
            }
            "press_keys" => {
                session.control(json!({ "cmd": "keys", "keys": string("keys")? }))?;
                done("Pressed the keys.")
            }
            "get_ui_tree" => {
                let reply = session.control(json!({ "cmd": "ui_tree", "text": true }))?;
                if arguments["format"].as_str() == Some("json") {
                    let mut tree = reply.clone();
                    if let Some(object) = tree.as_object_mut() {
                        object.remove("ok");
                        object.remove("text");
                    }
                    Ok(vec![text(&serde_json::to_string_pretty(&tree).unwrap_or_default())])
                } else {
                    Ok(vec![text(reply["text"].as_str().unwrap_or_default())])
                }
            }
            "tap_element" => {
                let query = crate::simulator_accessibility::Query::from_json(arguments);
                let mut request = query.to_json();
                request["cmd"] = json!("tap_element");
                if let Some(scroll) = arguments["scroll"].as_bool() {
                    request["scroll"] = json!(scroll);
                }
                let reply = session.control(request)?;
                let element = &reply["element"];
                let scrolled = match reply["scrolled"].as_u64() {
                    Some(pages) => format!(" (scrolled {pages} times to reach it)"),
                    None => String::new(),
                };
                done(&format!(
                    "Tapped {} {} {} at ({}, {}){scrolled}.",
                    element["id"].as_str().unwrap_or_default(),
                    element["role"].as_str().unwrap_or_default(),
                    serde_json::to_string(element["label"].as_str().unwrap_or_default()).unwrap_or_default(),
                    reply["x"],
                    reply["y"]
                ))
            }
            "perform_action" | "scroll" => {
                let mut request = crate::simulator_accessibility::Query::from_json(arguments).to_json();
                request["cmd"] = json!(name);
                for key in ["action", "direction", "name", "text"] {
                    if let Some(value) = arguments[key].as_str() {
                        request[key] = json!(value);
                    }
                }
                let reply = session.control(request)?;
                Ok(vec![text(&describe_action(&reply))])
            }
            "focus" => {
                let mut request = crate::simulator_accessibility::Query::from_json(arguments).to_json();
                request["cmd"] = json!("focus");
                if let Some(movement) = arguments["move"].as_str() {
                    request["move"] = json!(movement);
                }
                let reply = session.control(request)?;
                let element = &reply["element"];
                let mut line = format!(
                    "Focused {} {}: \"{}\"",
                    element["id"].as_str().unwrap_or_default(),
                    element["role"].as_str().unwrap_or_default(),
                    reply["spoken"].as_str().unwrap_or_default()
                );
                if let Some(position) = reply["position"].as_str() {
                    line.push_str(&format!(" ({position} in reading order)"));
                }
                match &element["center"] {
                    Value::Object(center) => line.push_str(&format!(" at ({}, {}).", center["x"], center["y"])),
                    _ => line.push_str(", off screen."),
                }
                done(&line)
            }
            "get_announcements" => {
                let reply = session.control(json!({
                    "cmd": "announcements",
                    "all": arguments["all"].as_bool().unwrap_or(false),
                    "new_only": arguments["new_only"].as_bool().unwrap_or(true),
                }))?;
                let items = reply["notifications"].as_array().cloned().unwrap_or_default();
                if items.is_empty() {
                    return done("Nothing announced.");
                }
                let lines: Vec<String> = items.iter().map(describe_notification).collect();
                done(&lines.join("\n"))
            }
            "set_keyboard" => {
                let mut request = json!({ "cmd": "keyboard" });
                if let Some(hardware) = arguments["hardware_keyboard"].as_bool() {
                    request["hardware"] = json!(hardware);
                }
                if !arguments["software_keyboard"].is_null() {
                    request["software"] = arguments["software_keyboard"].clone();
                }
                let reply = session.control(request)?;
                let mut line = format!(
                    "Hardware keyboard {}; on-screen keyboard {} for text fields, {}.",
                    if reply["hardware"].as_bool() == Some(true) { "connected" } else { "disconnected" },
                    if reply["software"].as_bool() == Some(true) { "shown" } else { "hidden" },
                    if reply["visible"].as_bool() == Some(true) { "showing now" } else { "not showing now" },
                );
                if let Some(keys) = reply["keys"].as_array() {
                    let names: Vec<String> = keys
                        .iter()
                        .map(|key| {
                            format!(
                                "{} ({}, {})",
                                key["name"].as_str().unwrap_or_default(),
                                key["center"][0],
                                key["center"][1]
                            )
                        })
                        .collect();
                    line.push_str(&format!(" Keys to tap: {}.", names.join(", ")));
                }
                done(&line)
            }
            "open_url" => {
                session.control(json!({ "cmd": "open_url", "url": string("url")? }))?;
                done("Opened the URL.")
            }
            "set_status_bar" => {
                let reply = session.control(json!({
                    "cmd": "status_bar",
                    "override": arguments["override"],
                    "clear": arguments["clear"],
                }))?;
                done(reply["text"].as_str().unwrap_or_default())
            }
            "press_home" => {
                session.control(json!({ "cmd": "home" }))?;
                done("Pressed Home. Use open_app to return to the app.")
            }
            "open_app" => {
                session.control(json!({ "cmd": "open_app" }))?;
                done("Opened the app from the home screen.")
            }
            "hot_reload" => session.flutter_key("r", "Reloaded", 180).map(|log| vec![text(&log)]),
            "hot_restart" => session.flutter_key("R", "Restarted application", 300).map(|log| vec![text(&log)]),
            "start_recording" => {
                let path = PathBuf::from(string("path")?);
                let path = if path.is_absolute() { path } else { session.project.join(path) };
                let with_frame = arguments["with_frame"].as_bool().unwrap_or(false);
                let reply = session.control(json!({
                    "cmd": "start_recording", "path": path.to_string_lossy(), "with_frame": with_frame,
                }))?;
                session.recording = true;
                done(&format!(
                    "Recording the screen to {}. Use the app, then call stop_recording.",
                    reply["path"].as_str().unwrap_or_default()
                ))
            }
            "stop_recording" => {
                session.recording = false;
                let reply = session.control(json!({ "cmd": "stop_recording" }))?;
                done(&format!(
                    "Saved {} ({} s, {} frames, {} x {} pixels).",
                    reply["path"].as_str().unwrap_or_default(),
                    reply["seconds"],
                    reply["frames"],
                    reply["width"],
                    reply["height"]
                ))
            }
            "get_logs" => {
                let lines = arguments["lines"].as_u64().unwrap_or(200) as usize;
                let new_only = arguments["new_only"].as_bool().unwrap_or(true);
                Ok(vec![text(&session.logs(lines, new_only))])
            }
            other => Err(format!("Unknown tool {other}.")),
        }
    }

    fn stop(&mut self) {
        if let Some(mut session) = self.session.take() {
            session.stop();
        }
    }
}

fn text(value: &str) -> Value {
    json!({ "type": "text", "text": value })
}

/// `#12 announcement: "Saved"` or `#13 screen changed (e4 header "Settings")`.
fn describe_notification(item: &Value) -> String {
    let mut line = format!("#{} {}", item["sequence"], item["kind"].as_str().unwrap_or_default());
    if let Some(text) = item["text"].as_str() {
        line.push_str(&format!(": {}", serde_json::to_string(text).unwrap_or_default()));
    }
    if let Some(element) = item["element"].as_str() {
        line.push_str(&format!(" ({element})"));
    }
    line
}

/// A perform_action or scroll reply as text: what was done, what changed,
/// and what the app announced.
fn describe_action(reply: &Value) -> String {
    let mut out = String::new();
    if let Some(element) = reply["element"].as_object() {
        out.push_str(&format!(
            "{} on {} {}",
            reply["action"].as_str().unwrap_or_default(),
            element.get("id").and_then(Value::as_str).unwrap_or_default(),
            element.get("role").and_then(Value::as_str).unwrap_or_default(),
        ));
        if let Some(label) = element.get("label").and_then(Value::as_str) {
            out.push_str(&format!(" {}", serde_json::to_string(label).unwrap_or_default()));
        }
        out.push_str(": ");
    }
    out.push_str(reply["result"].as_str().unwrap_or_default());
    out.push('.');
    if let Some(pages) = reply["scrolled"].as_u64() {
        out.push_str(&format!(" (Scrolled {pages} times to reach the element.)"));
    }
    let changes = reply["changes"].as_array().cloned().unwrap_or_default();
    if changes.is_empty() {
        out.push_str("\nNo change in the accessibility tree.");
    } else {
        out.push_str("\nChanges:");
        for change in changes {
            out.push_str(&format!("\n- {}", change.as_str().unwrap_or_default()));
        }
    }
    for item in reply["announcements"].as_array().into_iter().flatten() {
        out.push_str(&format!("\nAnnounced {}", describe_notification(item)));
    }
    out
}

fn initialize(params: &Value) -> Value {
    let requested = params["protocolVersion"].as_str().unwrap_or(PROTOCOL_VERSIONS[0]);
    let version = PROTOCOL_VERSIONS
        .iter()
        .find(|version| **version == requested)
        .unwrap_or(&PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "ycode", "version": env!("CARGO_PKG_VERSION") },
        "instructions": "Ycode runs Flutter apps in an iOS simulator on Windows, macOS, and Linux. Start the app with run_app (it builds the project, which can take minutes), look at it with screenshot, and use tap, swipe, type_text, and press_keys with coordinates in the screenshot's points. get_ui_tree lists the controls with their labels and tap points, and tap_element taps one by label (scrolling it into view). perform_action adjusts sliders, scrolls, dismisses, and runs custom actions as VoiceOver does; focus moves VoiceOver's focus; get_announcements shows what the app announced. After editing Dart code, call hot_reload (or hot_restart to reset state) and take another screenshot. get_logs shows print output, errors, and build messages. start_recording and stop_recording save a video of the screen.",
    })
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
    })
}

fn tools() -> Vec<Value> {
    let point = |what: &str| json!({ "type": "number", "description": what });
    vec![
        tool(
            "run_app",
            "Build and start a Flutter project in Ycode's iOS simulator with `flutter run -d ycode`, replacing any app this server started. Returns once the app shows its first frame. The window opens on the user's screen unless headless is true.",
            json!({
                "project": { "type": "string", "description": "Folder with pubspec.yaml; defaults to the current folder." },
                "device": { "type": "string", "description": "Device profile, such as iphone-16, iphone-se, or ipad-pro-13; defaults to the user's setting." },
                "headless": { "type": "boolean", "description": "Run without a window." },
                "flutter_args": { "type": "array", "items": { "type": "string" }, "description": "More arguments for flutter run, such as --dart-define=KEY=VALUE." },
                "timeout_seconds": { "type": "integer", "description": "How long to wait for the first frame (default 900)." }
            }),
            &[],
        ),
        tool(
            "screenshot",
            "The app's screen as a PNG, sized in points so its coordinates are the ones tap and swipe take.",
            json!({ "full_resolution": { "type": "boolean", "description": "Return the screen's full pixels instead." } }),
            &[],
        ),
        tool(
            "tap",
            "Tap the screen at a point (screenshot coordinates).",
            json!({ "x": point("Points from the left."), "y": point("Points from the top.") }),
            &["x", "y"],
        ),
        tool(
            "swipe",
            "Drag one finger from one point to another, to scroll or swipe.",
            json!({
                "from_x": point("Start, points from the left."), "from_y": point("Start, points from the top."),
                "to_x": point("End, points from the left."), "to_y": point("End, points from the top."),
                "duration_ms": { "type": "integer", "description": "How long the drag takes (default 300; shorter flings)." }
            }),
            &["from_x", "from_y", "to_x", "to_y"],
        ),
        tool(
            "type_text",
            "Type text into the focused text field, as a hardware keyboard would. Tap the field first.",
            json!({ "text": { "type": "string" } }),
            &["text"],
        ),
        tool(
            "press_keys",
            "Press keys: steps separated by semicolons, each a key with optional modifiers joined by +, such as enter, backspace, tab, escape, left, cmd+a, or shift+tab.",
            json!({ "keys": { "type": "string" } }),
            &["keys"],
        ),
        tool(
            "hot_reload",
            "Hot reload the app's edited Dart code, keeping its state. Returns flutter run's output for the reload.",
            json!({}),
            &[],
        ),
        tool(
            "hot_restart",
            "Hot restart the app: reload the code and reset its state.",
            json!({}),
            &[],
        ),
        tool(
            "get_logs",
            "flutter run's output: the app's print output, errors and exceptions, and build messages.",
            json!({
                "lines": { "type": "integer", "description": "At most this many of the latest lines (default 200)." },
                "new_only": { "type": "boolean", "description": "Only lines since the last get_logs call (default true)." }
            }),
            &[],
        ),
        tool(
            "set_keyboard",
            "I/O > Keyboard in the iOS Simulator: connect or disconnect the hardware keyboard, or show or hide the on-screen keyboard for text fields. With no arguments, reports the settings and, when the on-screen keyboard is showing, its keys and where to tap them.",
            json!({
                "hardware_keyboard": { "type": "boolean", "description": "Connect Hardware Keyboard: with one connected, text fields don't show the on-screen keyboard." },
                "software_keyboard": { "description": "true or false to show or hide the on-screen keyboard for text fields, or \"toggle\" (Toggle Software Keyboard)." }
            }),
            &[],
        ),
        tool(
            "open_url",
            "Open a URL in the app, as tapping a link in another app does (deep links).",
            json!({ "url": { "type": "string" } }),
            &["url"],
        ),
        tool(
            "set_status_bar",
            "Override what the status bar shows, as `xcrun simctl status_bar override` does, for clean screenshots: the time, network, and battery. With no arguments, reports the overrides in force.",
            json!({
                "override": {
                    "type": "object",
                    "description": "simctl's flags without dashes: time (\"9:41\" or an ISO date), dataNetwork (hide, wifi, 3g, 4g, lte, lte-a, lte+, 5g, 5g+, 5g-uwb, 5g-uc), wifiMode (searching, failed, active), wifiBars (0-3), cellularMode (notSupported, searching, failed, active), cellularBars (0-4), operatorName, batteryState (charging, charged, discharging), batteryLevel (0-100)."
                },
                "clear": { "type": "boolean", "description": "Remove the overrides first, as `simctl status_bar clear` does." }
            }),
            &[],
        ),
        tool(
            "start_recording",
            "Start recording the app's screen to a video file, as the iOS Simulator's recordVideo does: an H.264 .mp4 (or an animated .gif), in real time, until stop_recording.",
            json!({
                "path": { "type": "string", "description": "Where to save it: a .mp4 or .gif path, relative to the project folder or absolute." },
                "with_frame": { "type": "boolean", "description": "Draw the device around the screen." }
            }),
            &["path"],
        ),
        tool(
            "stop_recording",
            "Stop the recording and save the video. Returns its path, length in seconds, frame count, and size.",
            json!({}),
            &[],
        ),
        tool(
            "get_ui_tree",
            "The app's accessibility tree, as VoiceOver and UI tests see it: one line per element with an id, a role (button, text field, toggle, header, text, image, ...), its label, value or on/off state, the point to tap in screenshot coordinates, and its frame. Use it to find controls by name instead of guessing coordinates.",
            json!({ "format": { "type": "string", "enum": ["text", "json"], "description": "text (default) or json with every field." } }),
            &[],
        ),
        tool(
            "tap_element",
            "Tap an element from get_ui_tree at its centre: by label (exact, ignoring case, else part of the label), by id from the latest get_ui_tree, or by identifier. An element off screen, or not built yet in a long list, is scrolled into view first. Fails, listing the candidates, when none or several match.",
            element_schema(json!({
                "scroll": { "type": "boolean", "description": "Scroll the element into view first (default true)." }
            })),
            &[],
        ),
        tool(
            "perform_action",
            "Perform an accessibility action on an element, as VoiceOver does, and report what changed in the accessibility tree and what the app announced. activate: the element's default action (a tap where it has none of its own); increment / decrement: adjust a slider or stepper; scroll: scroll the element or what contains it (see direction); escape: dismiss (closes a dialog, menu, or route that supports it; no element needed); custom: one of the element's custom actions (listed as actions=[...] in get_ui_tree) by name; set_text: focus a text field and replace its text. The element is named as for tap_element and is scrolled into the tree first if needed.",
            element_schema(json!({
                "action": { "type": "string", "enum": ["activate", "increment", "decrement", "scroll", "escape", "custom", "set_text"] },
                "direction": { "type": "string", "enum": ["up", "down", "left", "right", "next", "previous"], "description": "For scroll: down shows what is further down (VoiceOver's three-finger swipe up); default down." },
                "name": { "type": "string", "description": "For custom: the custom action's name." },
                "text": { "type": "string", "description": "For set_text: the new text." }
            })),
            &["action"],
        ),
        tool(
            "scroll",
            "Scroll by a page, as VoiceOver's three-finger swipes do: the named element's scroll view, or the first scrollable content on the screen. Reports what moved, appeared, and disappeared. To reach an element, tap_element and perform_action scroll by themselves.",
            element_schema(json!({
                "direction": { "type": "string", "enum": ["up", "down", "left", "right", "next", "previous"], "description": "down shows what is further down; up goes back toward the top." }
            })),
            &["direction"],
        ),
        tool(
            "focus",
            "Move the screen reader (VoiceOver) focus: to a named element, or with move next / previous (VoiceOver's swipe right / left) through the elements in reading order, or first / last. Returns the focused element and what VoiceOver would speak. The app is told (accessibilityElementDidBecomeFocused), and Flutter scrolls a focused element into view.",
            element_schema(json!({
                "move": { "type": "string", "enum": ["next", "previous", "first", "last"], "description": "Where to move when no element is named (default next)." }
            })),
            &[],
        ),
        tool(
            "get_announcements",
            "What the app announced to VoiceOver (UIAccessibilityPostNotification): announcements such as Flutter's SemanticsService.announce and live regions, and screen changes, numbered in order.",
            json!({
                "new_only": { "type": "boolean", "description": "Only those since the last get_announcements call (default true)." },
                "all": { "type": "boolean", "description": "Also the layout-changed and page-scrolled notifications." }
            }),
            &[],
        ),
        tool("press_home", "Press the Home button: the app goes to the background.", json!({}), &[]),
        tool("open_app", "Return to the app from the home screen.", json!({}), &[]),
        tool("stop_app", "Stop the app and flutter run.", json!({}), &[]),
    ]
}

/// The properties that name an element (as tap_element takes them), plus
/// `extra`.
fn element_schema(extra: Value) -> Value {
    let mut properties = json!({
        "label": { "type": "string", "description": "The element's accessibility label, such as the button's text." },
        "id": { "type": "string", "description": "An id such as e4 from the latest get_ui_tree (ids change when the screen does)." },
        "identifier": { "type": "string", "description": "The accessibility identifier (Flutter's Semantics identifier)." },
        "role": { "type": "string", "description": "Only elements with this role, such as button or text field." },
        "index": { "type": "integer", "description": "Which of several matches, from 0." }
    });
    if let (Some(properties), Value::Object(extra)) = (properties.as_object_mut(), extra) {
        properties.extend(extra);
    }
    properties
}

/// The simulator's control connection, once it has connected.
type ControlLink = Arc<Mutex<Option<(BufReader<TcpStream>, TcpStream)>>>;

/// flutter run's output lines, numbered from the start.
#[derive(Default)]
struct Log {
    lines: VecDeque<String>,
    /// The number of the first line in `lines`.
    first: usize,
}

impl Log {
    fn push(&mut self, line: String) {
        self.lines.push_back(line);
        if self.lines.len() > MAX_LOG_LINES {
            self.lines.pop_front();
            self.first += 1;
        }
    }

    fn end(&self) -> usize {
        self.first + self.lines.len()
    }

    /// The lines numbered `from` on, at most `limit` of the latest.
    fn since(&self, from: usize, limit: usize) -> Vec<String> {
        let start = from.max(self.first).max(self.end().saturating_sub(limit));
        self.lines.iter().skip(start - self.first).cloned().collect()
    }
}

/// One `flutter run -d ycode` and the simulator's control connection.
struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    log: Arc<Mutex<Log>>,
    control: ControlLink,
    /// The first log line `get_logs` hasn't returned.
    read_up_to: usize,
    /// The project folder, which relative recording paths start from.
    project: PathBuf,
    /// A recording is running, to save before the app stops.
    recording: bool,
}

impl Session {
    fn start(arguments: &Value) -> Result<Self, String> {
        let project = arguments["project"]
            .as_str()
            .map_or_else(|| std::env::current_dir().unwrap_or_default(), PathBuf::from);
        let project = crate::flutter_run::canonical(&project)
            .map_err(|error| format!("Could not open {}: {error}", project.display()))?;
        if !project.join("pubspec.yaml").is_file() {
            return Err(format!("No pubspec.yaml in {}.", project.display()));
        }
        let sdk = crate::flutter_run::FlutterSdk::find()?;
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|error| format!("Could not listen for the simulator: {error}"))?;
        let address = listener.local_addr().map_err(|error| error.to_string())?.to_string();
        let token = token();
        let control = Arc::new(Mutex::new(None));
        accept_control(listener, token.clone(), Arc::clone(&control));

        let mut command = Command::new(&sdk.executable);
        command
            .args(["run", "-d", "ycode"])
            .args(
                arguments["flutter_args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
            .current_dir(&project)
            .env("YCODE_CONTROL", &address)
            .env("YCODE_CONTROL_TOKEN", &token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(device) = arguments["device"].as_str() {
            command.env("YCODE_DEVICE_PROFILE", device);
        }
        if arguments["headless"].as_bool().unwrap_or(false) {
            command.env("YCODE_HEADLESS", "1");
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("Could not start {}: {error}", sdk.executable.display()))?;
        let log = Arc::new(Mutex::new(Log::default()));
        for output in [
            child.stdout.take().map(|out| Box::new(out) as Box<dyn std::io::Read + Send>),
            child.stderr.take().map(|err| Box::new(err) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let log = Arc::clone(&log);
            thread::spawn(move || {
                for line in BufReader::new(output).lines() {
                    let Ok(line) = line else { break };
                    log.lock().unwrap().push(line);
                }
            });
        }
        Ok(Self {
            stdin: child.stdin.take(),
            child,
            log,
            control,
            read_up_to: 0,
            project,
            recording: false,
        })
    }

    /// Waits until the app has drawn a frame, flutter run has stopped, or
    /// `timeout` seconds have passed.
    fn wait_until_running(&mut self, timeout: u64) -> Result<String, String> {
        let started = Instant::now();
        let deadline = started + Duration::from_secs(timeout);
        loop {
            if self.control.lock().unwrap().is_some()
                && self.control_once(json!({ "cmd": "screenshot" })).is_ok()
            {
                return Ok(format!(
                    "The app is running ({} s). Recent output:\n{}",
                    started.elapsed().as_secs(),
                    self.tail(15)
                ));
            }
            if let Ok(Some(_)) = self.child.try_wait() {
                let mut message = format!("flutter run stopped before the app started. Output:\n{}", self.tail(40));
                if message.contains("No supported devices") || message.contains("matching 'ycode'") {
                    message.push_str("\nRun `ycode flutter setup-device` to add Ycode to Flutter's devices.");
                }
                return Err(message);
            }
            if Instant::now() > deadline {
                return Err(format!(
                    "The app didn't show a frame within {timeout} s. Output:\n{}",
                    self.tail(40)
                ));
            }
            thread::sleep(Duration::from_millis(500));
        }
    }

    fn tail(&self, count: usize) -> String {
        let log = self.log.lock().unwrap();
        log.since(0, count).join("\n")
    }

    fn control_once(&self, request: Value) -> Result<Value, String> {
        let mut guard = self.control.lock().unwrap();
        let (reader, writer) = guard.as_mut().ok_or("The simulator hasn't connected yet.")?;
        writeln!(writer, "{request}").map_err(|error| format!("The simulator connection failed: {error}"))?;
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|error| format!("The simulator didn't answer: {error}"))?;
        if line.is_empty() {
            *guard = None;
            return Err("The simulator closed the connection.".into());
        }
        let reply: Value = serde_json::from_str(&line).map_err(|error| error.to_string())?;
        if reply["ok"].as_bool() == Some(true) {
            Ok(reply)
        } else {
            Err(reply["error"].as_str().unwrap_or("The simulator refused the command.").to_owned())
        }
    }

    fn control(&mut self, request: Value) -> Result<Value, String> {
        if let Ok(Some(status)) = self.child.try_wait() {
            return Err(format!("flutter run has stopped ({status}). Start the app again with run_app."));
        }
        self.control_once(request)
    }

    /// Sends a key to flutter run and returns its output until a line with
    /// `done`, an error, or `timeout` seconds.
    fn flutter_key(&mut self, key: &str, done: &str, timeout: u64) -> Result<String, String> {
        let from = self.log.lock().unwrap().end();
        let stdin = self.stdin.as_mut().ok_or("flutter run's input is closed.")?;
        stdin
            .write_all(key.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|error| format!("Could not reach flutter run: {error}"))?;
        let deadline = Instant::now() + Duration::from_secs(timeout);
        loop {
            let lines = self.log.lock().unwrap().since(from, MAX_LOG_LINES);
            let finished = lines.iter().any(|line| {
                line.contains(done)
                    || line.contains("rejected")
                    || line.contains("Error:")
                    || line.contains("failed")
            });
            if finished {
                return Ok(lines.join("\n"));
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                return Err(format!("flutter run stopped ({status}):\n{}", lines.join("\n")));
            }
            if Instant::now() > deadline {
                return Err(format!("No answer from flutter run within {timeout} s:\n{}", lines.join("\n")));
            }
            thread::sleep(Duration::from_millis(200));
        }
    }

    fn logs(&mut self, limit: usize, new_only: bool) -> String {
        let log = self.log.lock().unwrap();
        let from = if new_only { self.read_up_to } else { 0 };
        let lines = log.since(from, limit);
        self.read_up_to = log.end();
        if lines.is_empty() {
            "(no new output)".into()
        } else {
            lines.join("\n")
        }
    }

    /// Quits flutter run with `q`, then ends its process tree.
    fn stop(&mut self) {
        if std::mem::take(&mut self.recording) {
            let _ = self.control(json!({ "cmd": "stop_recording" }));
        }
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"q");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(200));
        }
        kill_tree(&mut self.child);
    }
}

/// Ends a process and its children: flutter.bat starts the Dart tool, which
/// starts Ycode.
fn kill_tree(child: &mut Child) {
    if cfg!(windows) {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Accepts the simulator's connections, keeping the latest that knows the
/// token: a restarted app connects again.
fn accept_control(
    listener: TcpListener,
    token: String,
    control: ControlLink,
) {
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
            let Ok(writer) = stream.try_clone() else { continue };
            let mut reader = BufReader::new(stream);
            let mut hello = String::new();
            if reader.read_line(&mut hello).is_err() {
                continue;
            }
            let ok = serde_json::from_str::<Value>(&hello).is_ok_and(|hello| hello["hello"] == token.as_str());
            if ok {
                *control.lock().unwrap() = Some((reader, writer));
            }
        }
    });
}

/// 128 random bits as hex, so other local programs can't drive the app.
fn token() -> String {
    use rand::RngCore;
    let mut bytes = [0_u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(server: &mut Server, request: Value) -> Value {
        server.handle(&request.to_string()).unwrap()
    }

    #[test]
    fn answers_the_protocol_handshake_and_lists_tools() {
        let mut server = Server::default();
        let reply = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
        );
        assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(reply["result"]["serverInfo"]["name"], "ycode");
        assert!(server.handle(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
        let tools = ask(&mut server, json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        for name in [
            "run_app", "screenshot", "tap", "swipe", "type_text", "hot_reload", "get_logs", "stop_app",
            "start_recording", "stop_recording", "get_ui_tree", "tap_element", "perform_action", "scroll",
            "focus", "get_announcements", "set_status_bar",
        ] {
            assert!(names.contains(&name), "{name}");
        }
        let unknown = ask(&mut server, json!({"jsonrpc": "2.0", "id": 3, "method": "resources/list"}));
        assert_eq!(unknown["error"]["code"], -32601);
        assert_eq!(ask(&mut server, json!({"jsonrpc": "2.0", "id": "x", "method": "ping"}))["result"], json!({}));
    }

    #[test]
    fn tools_need_a_running_app() {
        let mut server = Server::default();
        let reply = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "tap", "arguments": {"x": 1, "y": 2}}}),
        );
        assert_eq!(reply["result"]["isError"], true);
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("run_app"));
        let stop = ask(
            &mut server,
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "stop_app"}}),
        );
        assert_eq!(stop["result"]["isError"], false);
    }

    #[test]
    fn describes_actions() {
        let reply = json!({
            "action": "increment",
            "result": "sent accessibilityIncrement",
            "element": { "id": "e10", "role": "adjustable" },
            "changes": ["e10 adjustable: value \"50%\" -> \"60%\""],
            "announcements": [{ "sequence": 3, "kind": "announcement", "text": "Louder" }],
            "scrolled": 2,
        });
        assert_eq!(
            describe_action(&reply),
            "increment on e10 adjustable: sent accessibilityIncrement. (Scrolled 2 times to reach the element.)\nChanges:\n- e10 adjustable: value \"50%\" -> \"60%\"\nAnnounced #3 announcement: \"Louder\""
        );
        let none = json!({ "action": "scroll", "result": "scrolled down", "changes": [], "announcements": [] });
        assert_eq!(describe_action(&none), "scrolled down.\nNo change in the accessibility tree.");
    }

    #[test]
    fn log_keeps_the_latest_lines() {
        let mut log = Log::default();
        for index in 0..MAX_LOG_LINES + 10 {
            log.push(index.to_string());
        }
        assert_eq!(log.first, 10);
        assert_eq!(log.since(0, 2), ["5008", "5009"]);
        assert_eq!(log.since(log.end() - 1, 100), ["5009"]);
        assert!(log.since(log.end(), 100).is_empty());
    }
}
