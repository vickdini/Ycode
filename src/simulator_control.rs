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
//! - `{"cmd": "tap_element", "label" | "id" | "identifier": …, "role", "index"}`:
//!   reads the tree and taps the centre of the one element that matches.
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
    simulator_accessibility::{Query, Tree},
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
    for line in BufReader::new(stream).lines() {
        let line = line?;
        let reply = match serde_json::from_str::<serde_json::Value>(&line) {
            Ok(request) => run(&request, commands, device, frames).unwrap_or_else(|error| {
                serde_json::json!({ "ok": false, "error": error })
            }),
            Err(error) => serde_json::json!({ "ok": false, "error": error.to_string() }),
        };
        writeln!(writer, "{reply}")?;
    }
    Ok(())
}

fn number(request: &serde_json::Value, key: &str) -> Result<f64, String> {
    request[key].as_f64().ok_or_else(|| format!("{key} must be a number"))
}

fn run(
    request: &serde_json::Value,
    commands: &mpsc::Sender<SimulatorCommand>,
    device: DeviceProfile,
    frames: &FrameSource,
) -> Result<serde_json::Value, String> {
    let send = |command| commands.send(command).map_err(|_| "the app has stopped".to_owned());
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
            let mut reply = tree.to_json();
            reply["ok"] = serde_json::json!(true);
            if request["text"].as_bool().unwrap_or(false) {
                reply["text"] = serde_json::json!(tree.to_text());
            }
            Ok(reply)
        }
        "tap_element" => {
            let tree = ui_tree(commands, device, frames)?;
            let element = tree.find(&Query::from_json(request))?;
            let [x, y] = element.tap_point(tree.screen).ok_or_else(|| {
                format!("{} {} is off screen; scroll it into view first.", element.id, element.role)
            })?;
            send(SimulatorCommand::Touch(TouchEvent::Began { x, y }))?;
            send(SimulatorCommand::Touch(TouchEvent::Ended { x, y }))?;
            Ok(serde_json::json!({ "ok": true, "x": x, "y": y, "element": element.to_json(tree.screen) }))
        }
        "open_url" => {
            let url = request["url"].as_str().ok_or("url must be a string")?;
            send(SimulatorCommand::OpenUrl(url.to_owned()))?;
            Ok(serde_json::json!({ "ok": true }))
        }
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
}
