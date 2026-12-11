use crate::{
    simulator::{
        DeviceOrientation, DeviceProfile, SimulatorCommand, TouchEvent, TouchPhase,
        run_app_with_channels, run_preview_event,
    },
    simulator_bezel::{self, FrameLayout, LayerStyle, WindowScale},
    simulator_canvas::RenderedFrame,
    simulator_device::IOS_VERSION,
    simulator_fixture::counter_fixture,
    simulator_keyboard, simulator_pasteboard,
    simulator_soft_keyboard::{self, KeyboardSetting},
    simulator_lifecycle::{LifecycleEvent, Screen},
    simulator_preview_home::{Show, Springboard},
    simulator_preview_keyboard::KeyboardBridge,
    simulator_preview_location::LocationControls,
    simulator_preview_photos::PhotoSheet,
    simulator_photos::{self, PhotoCommand},
    simulator_services::{self, ServiceCommand},
    simulator_settings::{Appearance, CONTENT_SIZES, GuestSettings},
    simulator_urls,
};
use eframe::egui::{self, Color32, Key, KeyboardShortcut, Modifiers, RichText, Sense, Vec2};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

pub fn launch() -> Result<ExitCode, String> {
    let preview = Preview::new()?;
    eframe::run_native(
        "Ycode Simulator",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([390.0, 700.0])
                .with_min_inner_size([310.0, 400.0]),
            ..Default::default()
        },
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(preview))
        }),
    )
    .map(|()| ExitCode::SUCCESS)
    .map_err(|error| format!("Could not open simulator window: {error}"))
}

pub fn launch_app(app_path: PathBuf) -> Result<ExitCode, String> {
    let title = app_path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| format!("Ycode Simulator — {name}"))
        .unwrap_or_else(|| "Ycode Simulator".to_owned());
    // Like Xcode's Simulator, the preview shares the pasteboard with the
    // host clipboard unless YCODE_PREVIEW_PASTEBOARD_SYNC is off.
    simulator_pasteboard::set_host_sync(simulator_bezel::env_switch("YCODE_PREVIEW_PASTEBOARD_SYNC"));
    // The on-screen keyboard shows for text fields unless a hardware
    // keyboard was connected in the I/O menu or YCODE_SOFTWARE_KEYBOARD=off.
    if !simulator_soft_keyboard::apply_env()? {
        simulator_soft_keyboard::apply(KeyboardSetting::HardwareConnected(hardware_keyboard_saved()));
    }
    let app = AppSimulatorWindow::spawn(app_path, DeviceProfile::from_env()?, GuestSettings::from_env()?);
    app.serve_control();
    crate::simulator_record::start_from_env(app.device_profile)?;
    let size = initial_window_size(app.device_profile, app.view);
    let result = eframe::run_native(
        &title,
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size(size)
                .with_min_inner_size(MIN_WINDOW)
                .with_active(true)
                .with_window_level(window_level(app.view.on_top)),
            ..Default::default()
        },
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            let _ = app.control_context.set(cc.egui_ctx.clone());
            Ok(Box::new(app))
        }),
    )
    .map(|()| ExitCode::SUCCESS)
    .map_err(|error| format!("Could not open simulator window: {error}"));
    crate::simulator_record::finish_and_report();
    result
}

struct AppSimulatorWindow {
    app_path: PathBuf,
    app_name: String,
    device_profile: DeviceProfile,
    commands: mpsc::Sender<SimulatorCommand>,
    frames: mpsc::Receiver<RenderedFrame>,
    done: mpsc::Receiver<Result<(), String>>,
    texture: Option<egui::TextureHandle>,
    latest_frame: Option<RenderedFrame>,
    last_logical_pos: Option<(f64, f64)>,
    error: Option<String>,
    screenshot_status: Option<Result<String, String>>,
    /// The last URL the app opened, shown in the toolbar.
    opened_url: Option<String>,
    /// A URL to open in the app, as if tapped in another app.
    url_input: String,
    cancelled: Arc<AtomicBool>,
    requested_orientation: Option<DeviceOrientation>,
    restart_profile: Option<DeviceProfile>,
    /// Draw the status bar and home indicator over the app's frame.
    show_system_ui: bool,
    /// The appearance and accessibility settings the app sees, kept across
    /// restarts.
    settings: GuestSettings,
    finished: bool,
    view: ViewOptions,
    /// The rasterized device layer and what it shows.
    chrome: Option<(ChromeKey, egui::TextureHandle)>,
    /// What the window was last sized for.
    fitted: Option<FitKey>,
    /// Window points per device point in the last frame.
    last_factor: f32,
    title_bar_height: f32,
    controls_width: f32,
    /// A short message shown at the bottom of the window.
    toast: Option<(Result<String, String>, std::time::Instant)>,
    /// An app to open in place of this one once the current app stops.
    next_app: Option<PathBuf>,
    /// Show the Open URL dialog.
    url_dialog: bool,
    /// The two fingers of a pinch in progress, in logical points.
    last_pair: Option<[(f64, f64); 2]>,
    /// The point the Option-key touch indicators mirror around, in logical
    /// points; `None` is the screen's center.
    pinch_center: Option<(f64, f64)>,
    /// While Shift and Option are held: the pointer's offset from
    /// `pinch_center`, so both indicators move together.
    pan_offset: Option<(f64, f64)>,
    /// Features → Location.
    location: LocationControls,
    /// The home screen, lock screen, and launch zoom.
    springboard: Springboard,
    /// When a restart that asked the app to terminate stops waiting for it.
    terminate_by: Option<std::time::Instant>,
    /// The keys and modifiers the app has seen from the window.
    keyboard: KeyboardBridge,
    /// The screen's widget, which holds the keyboard focus for the app.
    screen_id: Option<egui::Id>,
    /// The photo picker or alert the app waits on.
    photo_sheet: PhotoSheet,
    /// Screenshot requests from `ycode mcp` (simulator_control.rs), answered
    /// with the latest frame.
    control_requests: mpsc::Receiver<mpsc::Sender<Option<RenderedFrame>>>,
    control_sender: mpsc::Sender<mpsc::Sender<Option<RenderedFrame>>>,
    /// Wakes the window to answer a request while it is idle.
    control_context: Arc<std::sync::OnceLock<egui::Context>>,
}

impl AppSimulatorWindow {
    fn spawn(app_path: PathBuf, device_profile: DeviceProfile, settings: GuestSettings) -> Self {
        let app_name = app_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("App")
            .to_owned();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (frame_tx, frame_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let (control_sender, control_requests) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let worker_path = app_path.clone();
        let app_path_for_home = app_path.clone();
        let worker_settings = settings.clone();
        thread::spawn(move || {
            let result = run_app_with_channels(
                &worker_path,
                cmd_rx,
                frame_tx,
                &worker_cancelled,
                device_profile,
                worker_settings,
            );
            let _ = done_tx.send(result);
        });
        Self {
            app_path,
            app_name,
            device_profile,
            commands: cmd_tx,
            frames: frame_rx,
            done: done_rx,
            texture: None,
            latest_frame: None,
            last_logical_pos: None,
            error: None,
            screenshot_status: None,
            opened_url: None,
            url_input: String::new(),
            cancelled,
            requested_orientation: None,
            restart_profile: None,
            show_system_ui: simulator_bezel::env_switch("YCODE_PREVIEW_STATUS_BAR"),
            settings,
            finished: false,
            view: ViewOptions::from_env(),
            chrome: None,
            fitted: None,
            last_factor: 1.0,
            title_bar_height: TOP_BARS_HEIGHT,
            controls_width: CONTROLS_WIDTH,
            toast: None,
            next_app: None,
            url_dialog: false,
            last_pair: None,
            pinch_center: None,
            pan_offset: None,
            location: LocationControls::default(),
            springboard: Springboard::new(&app_path_for_home, device_profile),
            terminate_by: None,
            keyboard: KeyboardBridge::default(),
            screen_id: None,
            photo_sheet: PhotoSheet::default(),
            control_requests,
            control_sender,
            control_context: Arc::new(std::sync::OnceLock::new()),
        }
    }

    /// Lets `ycode mcp` drive the app when it started the window.
    fn serve_control(&self) {
        let requests = self.control_sender.clone();
        let context = Arc::clone(&self.control_context);
        crate::simulator_control::serve_from_env(
            self.commands.clone(),
            self.device_profile,
            Box::new(move || {
                let (reply, answer) = mpsc::channel();
                requests.send(reply).ok()?;
                if let Some(context) = context.get() {
                    context.request_repaint();
                }
                answer.recv_timeout(std::time::Duration::from_secs(10)).ok().flatten()
            }),
        );
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let mut latest = None;
        while let Ok(frame) = self.frames.try_recv() {
            latest = Some(frame);
        }
        while let Ok(reply) = self.control_requests.try_recv() {
            let _ = reply.send(latest.clone().or_else(|| self.latest_frame.clone()));
        }
        let new_frame = latest.is_some();
        if let Some(frame) = latest {
            if self.requested_orientation == Some(DeviceOrientation::from_frame(&frame)) {
                self.requested_orientation = None;
            }
            self.latest_frame = Some(frame);
            ctx.request_repaint();
        }
        // The app's frame, or the home screen, lock screen, or launch zoom
        // in its place.
        let shown = if self.latest_frame.is_some() {
            let orientation = self.orientation();
            self.springboard.display(
                self.latest_frame.as_ref(),
                orientation,
                new_frame,
                simulator_services::display().badge,
            )
        } else {
            Show::Keep
        };
        let upload = match &shown {
            Show::App => self.latest_frame.as_ref(),
            Show::Frame(frame) => Some(frame),
            Show::Keep => None,
        };
        if let Some(frame) = upload {
            crate::simulator_record::offer(frame);
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [frame.width as usize, frame.height as usize],
                &frame.pixels,
            );
            match &mut self.texture {
                Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                None => {
                    self.texture = Some(ctx.load_texture(
                        "ycode-ios-framebuffer",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
            ctx.request_repaint();
        }
        if self.springboard.animating() {
            ctx.request_repaint();
        }
        if self.restart_profile.is_some()
            && !self.finished
            && self.terminate_by.is_some_and(|deadline| std::time::Instant::now() >= deadline)
        {
            // The app didn't finish terminating in time.
            self.cancelled.store(true, Ordering::Relaxed);
        }
        if let Some(url) = simulator_urls::take_opened().pop() {
            self.show_toast(Ok(format!("Opened URL: {url}")));
            self.opened_url = Some(url);
            ctx.request_repaint();
        }
        if !self.finished {
            match self.done.try_recv() {
                Ok(result) => {
                    self.finished = true;
                    self.error = result.err();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.finished = true;
                    self.error = Some("Simulator worker exited unexpectedly.".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(profile) = self.restart_profile
            && self.finished
        {
            let show_system_ui = self.show_system_ui;
            let (view, fitted) = (self.view, self.fitted);
            let new_app = self.next_app.take();
            let path = new_app.clone().unwrap_or_else(|| self.app_path.clone());
            let context = Arc::clone(&self.control_context);
            *self = Self::spawn(path, profile, self.settings.clone());
            // The restarted app has new channels: reconnect to `ycode mcp`.
            self.control_context = context;
            self.serve_control();
            self.show_system_ui = show_system_ui;
            (self.view, self.fitted) = (view, fitted);
            if new_app.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.window_title()));
                self.show_toast(Ok(format!("Opened {}", self.app_name)));
            }
        }
    }

    fn window_title(&self) -> String {
        format!(
            "{} — iOS {IOS_VERSION} — {}",
            self.device_profile.device_name(),
            self.app_name
        )
    }

    /// Opens another app in the window, as File ▸ Open App… or dropping it
    /// on the window does. The current app stops first.
    fn open_app(&mut self, path: &Path) {
        match app_bundle(path) {
            Ok(bundle) => {
                self.next_app = Some(bundle);
                self.restart(self.device_profile);
            }
            Err(message) => self.show_toast(Err(message)),
        }
    }

    /// File ▸ Open App…: choose an app bundle.
    fn choose_app(&mut self) {
        let dialog = rfd::FileDialog::new().set_title("Open App");
        // macOS shows an app bundle as a file; Windows and Linux show a folder.
        let picked = if cfg!(target_os = "macos") {
            dialog.add_filter("iOS app", &["app"]).pick_file()
        } else {
            dialog.pick_folder()
        };
        if let Some(path) = picked {
            self.open_app(&path);
        }
    }

    /// Quits the app, letting it hear `applicationWillTerminate:` for up to
    /// a second, and starts it again (or the next app) on `device_profile`.
    fn restart(&mut self, device_profile: DeviceProfile) {
        self.restart_profile = Some(device_profile);
        if self.running()
            && self
                .commands
                .send(SimulatorCommand::Lifecycle(LifecycleEvent::Terminate))
                .is_ok()
        {
            self.terminate_by = Some(std::time::Instant::now() + Duration::from_secs(1));
        } else {
            self.cancelled.store(true, Ordering::Relaxed);
        }
    }

    /// The permission prompt the app is waiting on, the latest notification
    /// banner, and the app icon badge.
    fn service_controls(&mut self, ui: &mut egui::Ui) {
        if self.finished {
            return;
        }
        let display = simulator_services::display();
        if let Some(prompt) = &display.prompt {
            ui.group(|ui| {
                ui.label(RichText::new(&prompt.title).strong());
                if !prompt.message.is_empty() {
                    ui.small(&prompt.message);
                }
                ui.horizontal(|ui| {
                    for (label, allow) in [("Don't Allow", false), ("Allow", true)] {
                        if ui.button(label).clicked() {
                            let _ = self.commands.send(SimulatorCommand::Service(
                                ServiceCommand::AnswerPrompt(allow),
                            ));
                        }
                    }
                });
            });
        }
        if let Some(banner) = display.banners.last() {
            ui.horizontal(|ui| {
                let text = if banner.body.is_empty() {
                    banner.title.clone()
                } else {
                    format!("{}: {}", banner.title, banner.body)
                };
                ui.add(egui::Label::new(RichText::new(format!("Notification: {text}")).small()).truncate());
                if ui
                    .small_button("Open")
                    .on_hover_text("Tap the notification, as the user would.")
                    .clicked()
                {
                    let _ = self.commands.send(SimulatorCommand::Service(
                        ServiceCommand::TapNotification(banner.identifier.clone()),
                    ));
                }
            });
        }
        if display.badge != 0 {
            ui.small(format!("App icon badge: {}", display.badge));
        }
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }

    fn orientation(&self) -> DeviceOrientation {
        self.latest_frame
            .as_ref()
            .map(DeviceOrientation::from_frame)
            .unwrap_or_default()
    }

    fn rotate(&mut self) {
        if let Some((x, y)) = self.last_logical_pos.take() {
            let _ = self
                .commands
                .send(SimulatorCommand::Touch(TouchEvent::Cancelled { x, y }));
        }
        if let Some(points) = self.last_pair.take() {
            let _ = self.commands.send(SimulatorCommand::Touch(TouchEvent::Pair {
                phase: TouchPhase::Cancelled,
                points,
            }));
        }
        let requested = self.orientation().rotated();
        if self.commands.send(SimulatorCommand::Rotate(requested)).is_ok() {
            self.requested_orientation = Some(requested);
        }
    }

    /// Appearance, text size, and accessibility display options, applied to
    /// the running app like the Settings app on a device.
    fn settings_controls(&mut self, ui: &mut egui::Ui) {
        let mut next = self.settings.clone();
        ui.horizontal_wrapped(|ui| {
            let mut dark = next.appearance == Appearance::Dark;
            ui.checkbox(&mut dark, "Dark");
            next.appearance = if dark { Appearance::Dark } else { Appearance::Light };
            egui::ComboBox::from_id_salt("content-size")
                .selected_text(CONTENT_SIZES[next.content_size].1)
                .show_ui(ui, |ui| {
                    for (index, size) in CONTENT_SIZES.iter().enumerate() {
                        ui.selectable_value(&mut next.content_size, index, size.1);
                    }
                })
                .response
                .on_hover_text("Text size (Dynamic Type)");
            ui.checkbox(&mut next.bold_text, "Bold text");
            ui.checkbox(&mut next.increase_contrast, "Increase contrast");
            ui.checkbox(&mut next.reduce_motion, "Reduce motion");
        });
        self.apply_settings(next);
    }

    /// The simulated location (Features → Location), in its own module.
    fn location_controls(&mut self, ui: &mut egui::Ui) {
        self.location.show(ui, &self.commands, CONTROLS_WIDTH - 24.0);
    }

    /// File → Record Screen: asks where to save, then records what the
    /// screen shows until stopped (simulator_record.rs).
    fn toggle_recording(&mut self) {
        if crate::simulator_record::is_recording() {
            let message = crate::simulator_record::stop().map(|summary| summary.describe());
            self.show_toast(message);
            return;
        }
        let Some(frame) = self.springboard.current().or(self.latest_frame.as_ref()).cloned() else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("ycode-recording.mp4")
            .add_filter("MP4 video", &["mp4"])
            .add_filter("Animated GIF", &["gif"])
            .save_file()
        else {
            return;
        };
        let options = crate::simulator_record::RecordOptions::new(path, None);
        let message = crate::simulator_record::start(options, Some(&frame)).map(|path| {
            let stop = self.ctx_shortcut(MenuAction::Record);
            format!("Recording to {} ({stop} or ⏹ stops).", path.display())
        });
        self.show_toast(message);
    }

    fn ctx_shortcut(&self, action: MenuAction) -> String {
        self.control_context
            .get()
            .map(|ctx| ctx.format_shortcut(&action.shortcut()))
            .unwrap_or_default()
    }

    fn save_screenshot(&mut self) {
        let Some(frame) = self.springboard.current().or(self.latest_frame.as_ref()) else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("ycode-frame-{}.png", frame.frame_number))
            .add_filter("PNG image", &["png"])
            .save_file()
        else {
            return;
        };
        self.screenshot_status = Some(
            frame
                .save_png(&path)
                .map(|()| format!("Screenshot saved to {}", path.display())),
        );
    }
}

impl Drop for AppSimulatorWindow {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

fn screen_point_to_logical(
    rect: egui::Rect,
    pos: egui::Pos2,
    logical_size: [f64; 2],
) -> (f64, f64) {
    let [width, height] = logical_size;
    let w = f64::from(rect.width()).max(1.0);
    let h = f64::from(rect.height()).max(1.0);
    let x = ((f64::from(pos.x - rect.left()) / w) * width).clamp(0.0, width);
    let y = ((f64::from(pos.y - rect.top()) / h) * height).clamp(0.0, height);
    (x, y)
}

/// A command with the reference simulator's keyboard shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAction {
    SaveScreenshot,
    Record,
    Home,
    Lock,
    RotateLeft,
    RotateRight,
    Shake,
    ToggleSoftwareKeyboard,
    ConnectHardwareKeyboard,
}

impl MenuAction {
    /// Most specific first: `consume_shortcut` ignores extra Shift and Alt.
    const ALL: [Self; 9] = [
        Self::Home,
        Self::Shake,
        Self::ConnectHardwareKeyboard,
        Self::ToggleSoftwareKeyboard,
        Self::SaveScreenshot,
        Self::Record,
        Self::Lock,
        Self::RotateLeft,
        Self::RotateRight,
    ];

    /// The shortcut on this host: ⌘ is Ctrl on Windows and Linux.
    fn shortcut(self) -> KeyboardShortcut {
        self.shortcut_for(cfg!(target_os = "macos"))
    }

    /// Whether a text field in the app uses this shortcut: ⌘← and ⌘→ move
    /// to the start and end of the line, and Ctrl+Shift+Z is Redo where Ctrl
    /// is Command.
    fn edits_text(self, mac: bool) -> bool {
        match self {
            Self::RotateLeft | Self::RotateRight => true,
            Self::Shake => !mac,
            Self::SaveScreenshot
            | Self::Record
            | Self::Home
            | Self::Lock
            | Self::ToggleSoftwareKeyboard
            | Self::ConnectHardwareKeyboard => false,
        }
    }

    /// Apple's simulator: ⌘S, ⌘R, ⇧⌘H, ⌘L, ⌘←, ⌘→, and ⌃⌘Z. Without a separate
    /// Command key, shake is Ctrl+Shift+Z, because Ctrl+Alt is AltGr on many
    /// keyboard layouts.
    fn shortcut_for(self, mac: bool) -> KeyboardShortcut {
        let command = Modifiers::COMMAND;
        let (modifiers, key) = match self {
            Self::SaveScreenshot => (command, Key::S),
            Self::Record => (command, Key::R),
            Self::Home => (command | Modifiers::SHIFT, Key::H),
            Self::Lock => (command, Key::L),
            Self::RotateLeft => (command, Key::ArrowLeft),
            Self::RotateRight => (command, Key::ArrowRight),
            Self::Shake if mac => (Modifiers::MAC_CMD | Modifiers::CTRL, Key::Z),
            Self::Shake => (command | Modifiers::SHIFT, Key::Z),
            Self::ToggleSoftwareKeyboard => (command, Key::K),
            Self::ConnectHardwareKeyboard => (command | Modifiers::SHIFT, Key::K),
        };
        KeyboardShortcut::new(modifiers, key)
    }
}

/// The app bundle to open for a dropped or chosen path: an `.app` folder, or
/// a folder that holds exactly one.
fn app_bundle(path: &Path) -> Result<PathBuf, String> {
    let is_app = |path: &Path| {
        path.is_dir() && path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
    };
    if is_app(path) {
        return Ok(path.to_path_buf());
    }
    if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("zip")) {
        return Err(format!(
            "{} is a zip archive. Extract it, then open the .app folder inside.",
            path.display()
        ));
    }
    if path.is_dir() {
        let apps: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|error| format!("Could not read {}: {error}", path.display()))?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|child| is_app(child))
            .collect();
        if let [app] = apps.as_slice() {
            return Ok(app.clone());
        }
    }
    Err(format!("{} is not an iOS app bundle (.app folder).", path.display()))
}

/// The two fingers of an Option-key gesture: one under the pointer and one
/// mirrored around `center`, both kept on the screen, in logical points.
fn pinch_points(pointer: (f64, f64), center: (f64, f64), logical_size: [f64; 2]) -> [(f64, f64); 2] {
    let [width, height] = logical_size;
    let clamp = |(x, y): (f64, f64)| (x.clamp(0.0, width), y.clamp(0.0, height));
    [
        clamp(pointer),
        clamp((2.0 * center.0 - pointer.0, 2.0 * center.1 - pointer.1)),
    ]
}

/// How the window shows the device, kept across restarts.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ViewOptions {
    /// Draw the device around the screen, or only the screen.
    bezel: bool,
    scale: WindowScale,
    /// Show the side panel with the device and app controls.
    controls: bool,
    /// Keep the window above other windows (View → Stay on Top).
    on_top: bool,
}

impl ViewOptions {
    fn from_env() -> Self {
        Self {
            bezel: simulator_bezel::env_switch("YCODE_PREVIEW_BEZEL"),
            scale: WindowScale::Fit,
            controls: false,
            on_top: stay_on_top(),
        }
    }
}

/// The file that remembers View → Stay on Top being turned off.
fn stay_on_top_file() -> Option<PathBuf> {
    crate::flutter_install::data_dir().map(|dir| dir.join("preview-stay-on-top"))
}

/// Stay on Top is on unless `YCODE_PREVIEW_ON_TOP=off`, or it was turned off
/// in the View menu and `YCODE_PREVIEW_ON_TOP` isn't set.
fn stay_on_top() -> bool {
    if std::env::var_os("YCODE_PREVIEW_ON_TOP").is_some() {
        return simulator_bezel::env_switch("YCODE_PREVIEW_ON_TOP");
    }
    stay_on_top_file()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .is_none_or(|text| text.trim() != "off")
}

fn save_stay_on_top(on: bool) {
    let Some(file) = stay_on_top_file() else { return };
    // Best effort: the choice still applies to this window.
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, if on { "on\n" } else { "off\n" });
}

fn hardware_keyboard_file() -> Option<PathBuf> {
    crate::flutter_install::data_dir().map(|dir| dir.join("preview-hardware-keyboard"))
}

/// Whether I/O ▸ Keyboard ▸ Connect Hardware Keyboard was left on. It is off
/// by default, so text fields get the on-screen keyboard.
fn hardware_keyboard_saved() -> bool {
    hardware_keyboard_file()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .is_some_and(|text| text.trim() == "on")
}

fn save_hardware_keyboard(connected: bool) {
    let Some(file) = hardware_keyboard_file() else { return };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, if connected { "on\n" } else { "off\n" });
}

fn window_level(on_top: bool) -> egui::WindowLevel {
    if on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal }
}

/// What the window was last sized for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FitKey {
    layout: FrameLayout,
    scale: WindowScale,
    controls: bool,
    pixels_per_point: f32,
    monitor: Option<Vec2>,
}

/// What the cached device layer texture shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ChromeKey {
    layout: FrameLayout,
    pixel_size: [u32; 2],
    style: LayerStyle,
}

/// The width of the controls side panel, in window points.
const CONTROLS_WIDTH: f32 = 250.0;
/// The central panel's margin around the device, in window points.
const DEVICE_MARGIN: f32 = 8.0;
/// The menu bar and title bar's height before the first frame measures it.
const TOP_BARS_HEIGHT: f32 = 58.0;
/// The Option-key touch indicators' radius, in device points.
const TOUCH_INDICATOR_RADIUS: f32 = 22.0;
/// The smallest window the title bar fits in.
const MIN_WINDOW: Vec2 = Vec2::new(300.0, 300.0);

/// The window size that shows `profile` in portrait before the monitor size
/// is known; the first frame refits it.
fn initial_window_size(profile: DeviceProfile, view: ViewOptions) -> Vec2 {
    let layout = FrameLayout::new(profile, DeviceOrientation::Portrait, view.bezel);
    let factor = simulator_bezel::fit_factor(layout.size, Vec2::new(1200.0, 820.0)).min(1.0);
    (layout.size * factor + Vec2::new(2.0 * DEVICE_MARGIN, 2.0 * DEVICE_MARGIN + TOP_BARS_HEIGHT)).max(MIN_WINDOW)
}

impl AppSimulatorWindow {
    fn rotation_ready(&self) -> bool {
        self.latest_frame.is_some()
            && !self.finished
            && self.restart_profile.is_none()
            && self.requested_orientation.is_none()
    }

    fn show_toast(&mut self, message: Result<String, String>) {
        self.toast = Some((message, std::time::Instant::now()));
    }

    /// Sends a lifecycle event to the app and switches what the screen
    /// shows: Home goes to the home screen or wakes a locked device, and Lock
    /// locks or unlocks it.
    fn lifecycle_event(&mut self, event: LifecycleEvent) {
        if !self.running() {
            return;
        }
        let event = match (event, self.springboard.screen()) {
            (LifecycleEvent::Lock, Screen::Locked { .. }) => LifecycleEvent::Unlock,
            (event, _) => event,
        };
        if let Some(message) = self.springboard.event(event) {
            let _ = self.commands.send(SimulatorCommand::Lifecycle(event));
            self.show_toast(Ok(message.to_owned()));
        }
    }

    fn press_home(&mut self) {
        if self.springboard.screen() == Screen::Home {
            self.show_toast(Ok("Home: the home screen is already showing.".to_owned()));
        }
        self.lifecycle_event(LifecycleEvent::Home);
    }

    fn press_lock(&mut self) {
        self.lifecycle_event(LifecycleEvent::Lock);
    }

    /// Runs a menu command or keyboard shortcut.
    fn perform(&mut self, action: MenuAction) {
        let portrait = self.orientation() == DeviceOrientation::Portrait;
        match action {
            MenuAction::SaveScreenshot => {
                self.save_screenshot();
                if let Some(status) = self.screenshot_status.clone() {
                    self.show_toast(status);
                }
            }
            MenuAction::Record => self.toggle_recording(),
            MenuAction::Home => self.press_home(),
            MenuAction::Lock => self.press_lock(),
            // One landscape direction: rotating left from portrait turns the
            // device's top to the left, and rotating right turns it back.
            MenuAction::RotateLeft | MenuAction::RotateRight if !self.rotation_ready() => {}
            MenuAction::RotateLeft if portrait => self.rotate(),
            MenuAction::RotateRight if !portrait => self.rotate(),
            MenuAction::RotateLeft | MenuAction::RotateRight => self.show_toast(Ok(
                "Ycode has one landscape direction: rotate left from portrait and right to return.".to_owned(),
            )),
            MenuAction::Shake => {
                if self.running() && self.commands.send(SimulatorCommand::Shake).is_ok() {
                    self.show_toast(Ok("Shake".to_owned()));
                }
            }
            MenuAction::ToggleSoftwareKeyboard => {
                self.keyboard_setting(KeyboardSetting::ToggleSoftware);
            }
            MenuAction::ConnectHardwareKeyboard => {
                let connected = !simulator_soft_keyboard::hardware_connected();
                save_hardware_keyboard(connected);
                self.keyboard_setting(KeyboardSetting::HardwareConnected(connected));
                self.show_toast(Ok(if connected {
                    "Hardware keyboard connected: text fields don't show the on-screen keyboard (⌘K shows it).".to_owned()
                } else {
                    "Hardware keyboard disconnected: text fields show the on-screen keyboard.".to_owned()
                }));
            }
        }
    }

    /// Applies an I/O ▸ Keyboard choice and wakes the app to show or hide
    /// the on-screen keyboard.
    fn keyboard_setting(&mut self, setting: KeyboardSetting) {
        simulator_soft_keyboard::apply(setting);
        let _ = self.commands.send(SimulatorCommand::SoftwareKeyboard(setting));
    }

    fn running(&self) -> bool {
        self.latest_frame.is_some() && !self.finished && self.restart_profile.is_none()
    }

    /// A menu item that runs `action` and shows its shortcut.
    fn action_item(&mut self, ui: &mut egui::Ui, label: &str, action: MenuAction, enabled: bool) {
        let shortcut = ui.ctx().format_shortcut(&action.shortcut());
        if ui
            .add_enabled(enabled, egui::Button::new(label).shortcut_text(shortcut))
            .clicked()
        {
            self.perform(action);
        }
    }

    /// The File, Edit, Device, Features, and View menus, modeled on Apple's
    /// simulator.
    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| self.file_menu(ui));
            ui.menu_button("Edit", |ui| {
                let mut sync = simulator_pasteboard::host_sync();
                if ui
                    .checkbox(&mut sync, "Automatically Sync Pasteboard")
                    .on_hover_text("Share the app's pasteboard with this computer's clipboard.")
                    .changed()
                {
                    simulator_pasteboard::set_host_sync(sync);
                }
            });
            ui.menu_button("Device", |ui| self.device_menu(ui));
            ui.menu_button("I/O", |ui| {
                ui.menu_button("Keyboard", |ui| {
                    self.action_item(ui, "Toggle Software Keyboard", MenuAction::ToggleSoftwareKeyboard, true);
                    let shortcut = ui.ctx().format_shortcut(&MenuAction::ConnectHardwareKeyboard.shortcut());
                    let connected = simulator_soft_keyboard::hardware_connected();
                    let label = if connected { "✔ Connect Hardware Keyboard" } else { "Connect Hardware Keyboard" };
                    if ui.add(egui::Button::new(label).shortcut_text(shortcut)).clicked() {
                        self.perform(MenuAction::ConnectHardwareKeyboard);
                    }
                });
            });
            ui.menu_button("Features", |ui| self.features_menu(ui));
            ui.menu_button("View", |ui| {
                self.view_items(ui);
                ui.separator();
                ui.checkbox(&mut self.view.controls, "Show Controls");
                if ui
                    .checkbox(&mut self.view.on_top, "Stay on Top")
                    .on_hover_text("Keep the simulator above other windows.")
                    .changed()
                {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::WindowLevel(window_level(self.view.on_top)));
                    save_stay_on_top(self.view.on_top);
                }
            });
        });
    }

    fn file_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("Open App…").clicked() {
            self.choose_app();
        }
        ui.separator();
        self.action_item(ui, "Save Screenshot…", MenuAction::SaveScreenshot, self.latest_frame.is_some());
        let record_label = if crate::simulator_record::is_recording() { "Stop Recording" } else { "Record Screen…" };
        self.action_item(ui, record_label, MenuAction::Record, self.latest_frame.is_some());
        if ui
            .add_enabled(self.restart_profile.is_none(), egui::Button::new("Restart App"))
            .clicked()
        {
            self.restart(self.device_profile);
        }
        ui.separator();
        if ui.button("Close").clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn device_menu(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(self.restart_profile.is_none(), |ui| {
            ui.menu_button(self.device_profile.device_name(), |ui| {
                let mut selected = self.device_profile;
                for profile in DeviceProfile::ALL {
                    ui.radio_value(&mut selected, profile, profile.label());
                }
                if selected != self.device_profile {
                    self.restart(selected);
                }
            });
        });
        ui.separator();
        let ready = self.rotation_ready();
        let portrait = self.orientation() == DeviceOrientation::Portrait;
        self.action_item(ui, "Rotate Left", MenuAction::RotateLeft, ready && portrait);
        self.action_item(ui, "Rotate Right", MenuAction::RotateRight, ready && !portrait);
        self.action_item(ui, "Shake", MenuAction::Shake, self.running());
        ui.separator();
        self.action_item(ui, "Home", MenuAction::Home, true);
        self.action_item(ui, "Lock", MenuAction::Lock, true);
        ui.separator();
        if ui
            .add_enabled(self.restart_profile.is_none(), egui::Button::new("Restart"))
            .on_hover_text("Restart the app on this device.")
            .clicked()
        {
            self.restart(self.device_profile);
        }
    }

    fn features_menu(&mut self, ui: &mut egui::Ui) {
        let mut next = self.settings.clone();
        ui.menu_button("Appearance", |ui| {
            ui.radio_value(&mut next.appearance, Appearance::Light, "Light");
            ui.radio_value(&mut next.appearance, Appearance::Dark, "Dark");
        });
        ui.menu_button("Text Size", |ui| {
            for (index, size) in CONTENT_SIZES.iter().enumerate() {
                ui.radio_value(&mut next.content_size, index, size.1);
            }
        });
        ui.checkbox(&mut next.bold_text, "Bold Text");
        ui.checkbox(&mut next.increase_contrast, "Increase Contrast");
        ui.checkbox(&mut next.reduce_motion, "Reduce Motion");
        self.apply_settings(next);
        ui.separator();
        if ui
            .add_enabled(self.running(), egui::Button::new("Open URL…"))
            .clicked()
        {
            self.url_dialog = true;
        }
        ui.separator();
        let display = simulator_services::display();
        let prompt = display.prompt.as_ref().filter(|_| !self.finished);
        ui.add_enabled_ui(prompt.is_some(), |ui| {
            ui.menu_button("Permission Prompt", |ui| {
                if let Some(prompt) = prompt {
                    ui.label(RichText::new(&prompt.title).strong());
                }
                for (label, allow) in [("Allow", true), ("Don't Allow", false)] {
                    if ui.button(label).clicked() {
                        let _ = self
                            .commands
                            .send(SimulatorCommand::Service(ServiceCommand::AnswerPrompt(allow)));
                    }
                }
            });
        });
        let banner = display.banners.last().filter(|_| !self.finished);
        if ui
            .add_enabled(banner.is_some(), egui::Button::new("Open Latest Notification"))
            .on_hover_text("Tap the notification banner, as the user would.")
            .clicked()
            && let Some(banner) = banner
        {
            let _ = self.commands.send(SimulatorCommand::Service(ServiceCommand::TapNotification(
                banner.identifier.clone(),
            )));
        }
        ui.separator();
        ui.menu_button("Location", |ui| self.location_menu(ui));
    }

    /// Features ▸ Location: the simulated device's location, with the same
    /// choices as the controls panel.
    fn location_menu(&mut self, ui: &mut egui::Ui) {
        self.location.show(ui, &self.commands, 220.0);
    }

    /// Sends changed settings to the running app.
    fn apply_settings(&mut self, next: GuestSettings) {
        if next != self.settings {
            self.settings = next.clone();
            let _ = self.commands.send(SimulatorCommand::Settings(next));
        }
    }

    /// Features ▸ Open URL…: a link to open in the app.
    fn url_dialog(&mut self, ctx: &egui::Context) {
        if !self.url_dialog {
            return;
        }
        let modal = egui::Modal::new(egui::Id::new("open-url-dialog")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.label(RichText::new("Open URL").strong());
            ui.small("Open a link from outside the app: one of its URL schemes or a universal link.");
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.url_input)
                    .hint_text("myapp://path or https://…")
                    .desired_width(f32::INFINITY),
            );
            let submitted = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            if !field.has_focus() && !submitted {
                field.request_focus();
            }
            let mut close = false;
            ui.horizontal(|ui| {
                let url = self.url_input.trim().to_owned();
                let ready = !url.is_empty() && self.running();
                if (ui.add_enabled(ready, egui::Button::new("Open")).clicked() || (submitted && ready))
                    && self.commands.send(SimulatorCommand::OpenUrl(url)).is_ok()
                {
                    self.url_input.clear();
                    close = true;
                }
                close |= ui.button("Cancel").clicked();
            });
            close
        });
        if modal.inner || modal.should_close() {
            self.url_dialog = false;
        }
    }

    /// The title bar: the device and iOS version, and the screenshot, Home,
    /// rotation, view, and controls buttons.
    fn title_bar(&mut self, ui: &mut egui::Ui) {
        let hint = |ui: &egui::Ui, label: &str, action: MenuAction| {
            format!("{label} ({})", ui.ctx().format_shortcut(&action.shortcut()))
        };
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .selectable_label(self.view.controls, RichText::new("☰").size(16.0))
                .on_hover_text("Device, app, and settings controls")
                .clicked()
            {
                self.view.controls = !self.view.controls;
            }
            ui.menu_button(RichText::new("🔍").size(15.0), |ui| self.view_items(ui))
                .response
                .on_hover_text("View: bezel, status bar, and scale");
            let ready = self.rotation_ready();
            let portrait = self.orientation() == DeviceOrientation::Portrait;
            if ui
                .add_enabled(ready && !portrait, egui::Button::new(RichText::new("↻").size(16.0)))
                .on_hover_text(hint(ui, "Rotate right", MenuAction::RotateRight))
                .on_disabled_hover_text("Rotate right (from landscape; one landscape direction is available)")
                .clicked()
            {
                self.perform(MenuAction::RotateRight);
            }
            if ui
                .add_enabled(ready && portrait, egui::Button::new(RichText::new("↺").size(16.0)))
                .on_hover_text(hint(ui, "Rotate left", MenuAction::RotateLeft))
                .on_disabled_hover_text("Rotate left (from portrait; one landscape direction is available)")
                .clicked()
            {
                self.perform(MenuAction::RotateLeft);
            }
            if ui
                .button(RichText::new("🏠").size(15.0))
                .on_hover_text(hint(ui, "Home", MenuAction::Home))
                .clicked()
            {
                self.perform(MenuAction::Home);
            }
            let recording = crate::simulator_record::is_recording();
            let record_icon = RichText::new(if recording { "⏹" } else { "⏺" }).size(15.0);
            if ui
                .add_enabled(
                    self.latest_frame.is_some(),
                    egui::Button::new(if recording { record_icon.color(egui::Color32::from_rgb(235, 64, 52)) } else { record_icon }),
                )
                .on_hover_text(hint(ui, if recording { "Stop recording" } else { "Record the screen to a video" }, MenuAction::Record))
                .clicked()
            {
                self.perform(MenuAction::Record);
            }
            if recording {
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            }
            if ui
                .add_enabled(
                    self.latest_frame.is_some(),
                    egui::Button::new(RichText::new("📷").size(15.0)),
                )
                .on_hover_text(hint(ui, "Save screenshot of the app", MenuAction::SaveScreenshot))
                .clicked()
            {
                self.perform(MenuAction::SaveScreenshot);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if self.restart_profile.is_some()
                    || self.requested_orientation.is_some()
                    || (self.latest_frame.is_none() && !self.finished)
                {
                    ui.spinner();
                }
            });
        });
    }

    /// Bezel, status bar, and window scale choices, in the View menu and the
    /// title bar's 🔍 menu.
    fn view_items(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.view.bezel, "Show device bezel");
        ui.checkbox(&mut self.show_system_ui, "Show status bar")
            .on_hover_text("Draw the status bar and home indicator over the app. Screenshots show only the app.");
        ui.separator();
        ui.radio_value(&mut self.view.scale, WindowScale::PhysicalSize, "Physical size")
            .on_hover_text("About the device's real size. Set YCODE_HOST_DPI to your display's points per inch to calibrate it.");
        ui.radio_value(&mut self.view.scale, WindowScale::PointAccurate, "Point accurate")
            .on_hover_text("One device point per window point");
        ui.radio_value(&mut self.view.scale, WindowScale::PixelAccurate, "Pixel accurate")
            .on_hover_text("One device pixel per display pixel");
        ui.radio_value(&mut self.view.scale, WindowScale::Fit, "Fit to window");
        ui.separator();
        if ui.button("Zoom in").clicked() {
            self.view.scale = WindowScale::Zoom((self.last_factor * 1.25).min(4.0));
        }
        if ui.button("Zoom out").clicked() {
            self.view.scale = WindowScale::Zoom((self.last_factor / 1.25).max(0.1));
        }
    }

    /// The device and app controls in the side panel.
    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.add(egui::Label::new(RichText::new(&self.app_name).strong()).truncate());
        if self.restart_profile.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.small("Restarting…");
            });
        } else if let Some(frame) = &self.latest_frame {
            ui.label(
                RichText::new(format!("Frame {}", frame.frame_number))
                    .small()
                    .color(Color32::from_rgb(155, 175, 190)),
            )
            .on_hover_text(format!(
                "{} draw ops, {} glyphs",
                frame.draw_ops, frame.text_glyphs
            ));
        } else if !self.finished {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new("Booting iOS runtime…")
                        .small()
                        .color(Color32::from_rgb(155, 175, 190)),
                );
            });
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    self.latest_frame.is_some(),
                    egui::Button::new("Save screenshot…"),
                )
                .on_hover_text(ui.ctx().format_shortcut(&MenuAction::SaveScreenshot.shortcut()))
                .clicked()
            {
                self.perform(MenuAction::SaveScreenshot);
            }
            if ui
                .add_enabled(
                    self.restart_profile.is_none(),
                    egui::Button::new("Restart app"),
                )
                .clicked()
            {
                self.restart(self.device_profile);
                ui.ctx().request_repaint();
            }
        });
        ui.separator();
        ui.add_enabled_ui(self.restart_profile.is_none(), |ui| {
            ui.label("Device");
            let mut selected = self.device_profile;
            egui::ComboBox::from_id_salt("device-profile")
                .selected_text(selected.label())
                .width(CONTROLS_WIDTH - 24.0)
                .show_ui(ui, |ui| {
                    for profile in DeviceProfile::ALL {
                        ui.selectable_value(&mut selected, profile, profile.label());
                    }
                });
            if selected != self.device_profile {
                self.restart(selected);
                ui.ctx().request_repaint();
            }
        });
        ui.separator();
        ui.label("Open URL");
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.url_input)
                    .hint_text("myapp://path or https://…")
                    .desired_width(CONTROLS_WIDTH - 90.0),
            );
            let submitted =
                field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let url = self.url_input.trim().to_owned();
            let ready = !url.is_empty() && self.latest_frame.is_some() && !self.finished;
            if (ui
                .add_enabled(ready, egui::Button::new("Open URL"))
                .on_hover_text(
                    "Open a link from outside the app: one of its URL schemes or a universal link.",
                )
                .clicked()
                || (submitted && ready))
                && self.commands.send(SimulatorCommand::OpenUrl(url)).is_ok()
            {
                self.url_input.clear();
            }
        });
        if let Some(url) = &self.opened_url {
            ui.add(egui::Label::new(RichText::new(format!("Opened URL: {url}")).small()).truncate())
                .on_hover_text("Ycode has no browser, so the app stays in front.");
        }
        ui.separator();
        ui.label("Settings");
        self.settings_controls(ui);
        ui.separator();
        self.location_controls(ui);
        self.service_controls(ui);
        if let Some(status) = &self.screenshot_status {
            ui.separator();
            match status {
                Ok(message) => ui.small(message),
                Err(message) => ui.colored_label(Color32::LIGHT_RED, message),
            };
        }
    }

    /// Resizes the window to fit the device when the device, orientation,
    /// bezel, scale, or controls panel changes.
    fn fit_window(&mut self, ctx: &egui::Context, layout: &FrameLayout, fixed: Option<f32>) {
        let (monitor, pixels_per_point) = ctx.input(|input| (input.viewport().monitor_size, input.pixels_per_point));
        let key = FitKey {
            layout: *layout,
            scale: self.view.scale,
            controls: self.view.controls,
            pixels_per_point,
            monitor,
        };
        if self.fitted == Some(key) {
            return;
        }
        let previous = self.fitted.map(|key| key.layout.profile);
        self.fitted = Some(key);
        let monitor = monitor.unwrap_or(Vec2::new(1280.0, 800.0));
        let side = if self.view.controls { self.controls_width } else { 0.0 };
        let chrome = Vec2::new(side + 2.0 * DEVICE_MARGIN, self.title_bar_height + 2.0 * DEVICE_MARGIN);
        let room = Vec2::new(monitor.x * 0.92, monitor.y * 0.86) - chrome;
        let factor = fixed.unwrap_or_else(|| simulator_bezel::fit_factor(layout.size, room).min(1.0));
        let size = (layout.size * factor + chrome).max(MIN_WINDOW).min(monitor * 0.95);
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        if previous != Some(layout.profile) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.window_title()));
        }
    }

    /// The device in the central panel, at the window scale.
    fn device_area(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(Color32::LIGHT_RED));
        }
        let layout = FrameLayout::new(self.device_profile, self.orientation(), self.view.bezel);
        let pixels_per_point = ctx.pixels_per_point();
        let fixed = self
            .view
            .scale
            .factor(self.device_profile, pixels_per_point, simulator_bezel::host_dpi());
        self.fit_window(&ctx, &layout, fixed);
        let available = ui.available_size();
        let factor = fixed.unwrap_or_else(|| simulator_bezel::fit_factor(layout.size, available));
        self.last_factor = factor;
        let size = layout.size * factor;
        if size.x <= available.x + 0.5 && size.y <= available.y + 0.5 {
            let (area, _) = ui.allocate_exact_size(available, Sense::hover());
            let canvas = egui::Rect::from_center_size(area.center(), size);
            // Align the device layer with physical pixels so it stays sharp.
            let min = (canvas.min.to_vec2() * pixels_per_point).round() / pixels_per_point;
            self.draw_device(ui, &layout, egui::Rect::from_min_size(min.to_pos2(), size));
        } else {
            egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                let (canvas, _) = ui.allocate_exact_size(size, Sense::hover());
                self.draw_device(ui, &layout, canvas);
            });
        }
    }

    /// The device layer for `layout` at `canvas` size, rasterized again only
    /// when it changes.
    fn chrome_texture(&mut self, ui: &egui::Ui, layout: &FrameLayout, canvas: egui::Rect) -> Option<egui::TextureId> {
        let px_per_pt = canvas.width() / layout.size.x * ui.ctx().pixels_per_point();
        let look = crate::simulator_bezel::status_bar_look(layout.profile);
        let light_content = self.springboard.light_status_bar();
        let style = LayerStyle {
            system_ui: self.show_system_ui && self.texture.is_some() && self.springboard.system_ui(),
            background: ui.visuals().panel_fill.to_array(),
            light_content,
            // The window doesn't read the frame's pixels: content under a
            // light status bar is usually dark.
            indicator_on_dark: light_content || look.light_content,
            status_bar_key: look.key(),
        };
        let key = ChromeKey {
            layout: *layout,
            pixel_size: [
                (layout.size.x * px_per_pt).round() as u32,
                (layout.size.y * px_per_pt).round() as u32,
            ],
            style,
        };
        if self.chrome.as_ref().map(|(cached, _)| *cached) != Some(key) {
            let pixmap = simulator_bezel::render_layer(layout, px_per_pt, &style)?;
            let image = egui::ColorImage::from_rgba_premultiplied(
                [pixmap.width() as usize, pixmap.height() as usize],
                pixmap.data(),
            );
            match &mut self.chrome {
                Some((cached, texture)) => {
                    texture.set(image, egui::TextureOptions::LINEAR);
                    *cached = key;
                }
                None => {
                    let texture = ui.ctx().load_texture("ycode-device-frame", image, egui::TextureOptions::LINEAR);
                    self.chrome = Some((key, texture));
                }
            }
        }
        self.chrome.as_ref().map(|(_, texture)| texture.id())
    }

    /// Draws over the app's screen, above the app and the device layer: the
    /// place for modal prompts and notification banners. `screen` is the
    /// app's screen in window points; one logical point is
    /// `screen.width() / logical width` window points. Returns whether it
    /// takes the pointer, so touches don't reach the app.
    fn paint_over_screen(&mut self, ui: &mut egui::Ui, screen: egui::Rect) -> bool {
        if self.springboard.shows_app() {
            if self.finished {
                return false;
            }
            let logical_width = self.orientation().logical_size(self.device_profile)[0];
            return self.photo_sheet.paint(ui, screen, logical_width, &self.commands);
        }
        // The home screen and lock screen take the pointer: a click on the
        // app's icon opens it.
        let response = ui.interact(screen, ui.id().with("ios-home-screen"), Sense::click());
        let orientation = self.orientation();
        if response.clicked_by(egui::PointerButton::Primary)
            && let Some(pos) = response.interact_pointer_pos()
        {
            let point = screen_point_to_logical(screen, pos, orientation.logical_size(self.device_profile));
            if let Some(event) = self.springboard.tap(point, orientation) {
                self.lifecycle_event(event);
            }
        }
        true
    }

    /// Two translucent circles where the fingers of an Option-key gesture
    /// touch, darker while they are down.
    fn paint_touch_indicators(
        &self,
        ui: &egui::Ui,
        screen: egui::Rect,
        logical_size: [f64; 2],
        points: [(f64, f64); 2],
        down: bool,
    ) {
        let scale = screen.width() / logical_size[0] as f32;
        let radius = (TOUCH_INDICATOR_RADIUS * scale).max(6.0);
        let fill = Color32::from_white_alpha(if down { 150 } else { 90 });
        let stroke = egui::Stroke::new(1.5_f32, Color32::from_black_alpha(110));
        let painter = ui.painter().with_clip_rect(screen);
        for (x, y) in points {
            let center = screen.min + Vec2::new(x as f32 * scale, y as f32 * scale);
            painter.circle(center, radius, fill, stroke);
        }
    }

    /// The app's frame, the device around it, and touch and text input.
    fn draw_device(&mut self, ui: &mut egui::Ui, layout: &FrameLayout, canvas: egui::Rect) {
        let ctx = ui.ctx().clone();
        let rect = layout.screen_in(canvas);
        let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        if let Some(texture) = &self.texture {
            ui.painter().image(texture.id(), rect, full, Color32::WHITE);
        } else {
            ui.painter().rect_filled(rect, 0.0, Color32::from_rgb(24, 30, 38));
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                if self.finished {
                    "Simulator stopped"
                } else {
                    "Starting Flutter engine…"
                },
                egui::FontId::proportional(16.0),
                Color32::from_rgb(180, 195, 210),
            );
        }
        if let Some(chrome) = self.chrome_texture(ui, layout, canvas) {
            ui.painter().image(chrome, canvas, full, Color32::WHITE);
        }
        let covered = self.paint_over_screen(ui, rect);
        // Only the screen takes touches; the bezel ignores them.
        let response = ui.interact(rect, ui.id().with("ios-screen"), Sense::click_and_drag());
        let logical_size = layout.orientation.logical_size(layout.profile);
        if !covered
            && !self.finished
            && self.restart_profile.is_none()
            && self.requested_orientation.is_none()
        {
            let pos = response
                .interact_pointer_pos()
                .map(|pos| screen_point_to_logical(rect, pos, logical_size));
            let (focused, primary_down, alt, shift) = ctx.input(|input| {
                (
                    input.focused,
                    input.pointer.primary_down(),
                    input.modifiers.alt,
                    input.modifiers.shift,
                )
            });
            let held =
                focused && primary_down && response.is_pointer_button_down_on();
            // Option (Alt) shows two touch indicators mirrored around a
            // center, and Shift with it moves both together, as in Apple's
            // simulator.
            let pointer = pos.or_else(|| {
                response
                    .hover_pos()
                    .map(|pos| screen_point_to_logical(rect, pos, logical_size))
            });
            let [width, height] = logical_size;
            let mut center = self.pinch_center.unwrap_or((width / 2.0, height / 2.0));
            if alt && let Some((x, y)) = pointer {
                if shift {
                    let (dx, dy) = *self.pan_offset.get_or_insert((x - center.0, y - center.1));
                    center = ((x - dx).clamp(0.0, width), (y - dy).clamp(0.0, height));
                    self.pinch_center = Some(center);
                } else {
                    self.pan_offset = None;
                }
            } else if !alt && self.last_pair.is_none() {
                (self.pinch_center, self.pan_offset) = (None, None);
            }
            let pair = pointer.map(|pointer| pinch_points(pointer, center, logical_size));
            let pinching = self.last_pair.is_some() || (alt && self.last_logical_pos.is_none());
            if pinching && let Some(points) = pair {
                self.paint_touch_indicators(ui, rect, logical_size, points, held);
            }
            let send = |event| {
                let _ = self.commands.send(SimulatorCommand::Touch(event));
            };
            if held && pinching {
                if let Some(points) = pair {
                    let phase = match self.last_pair.replace(points) {
                        None => Some(TouchPhase::Began),
                        Some(last) if last != points => Some(TouchPhase::Moved),
                        _ => None,
                    };
                    if let Some(phase) = phase {
                        send(TouchEvent::Pair { phase, points });
                    }
                }
            } else if held {
                if let Some((x, y)) = pos {
                    let event = match self.last_logical_pos.replace((x, y)) {
                        None => Some(TouchEvent::Began { x, y }),
                        Some(last) if last != (x, y) => {
                            Some(TouchEvent::Moved { x, y })
                        }
                        _ => None,
                    };
                    if let Some(event) = event {
                        send(event);
                    }
                }
            } else if let Some(last) = self.last_pair.take() {
                let points = pair.unwrap_or(last);
                let phase = if focused { TouchPhase::Ended } else { TouchPhase::Cancelled };
                send(TouchEvent::Pair { phase, points });
            } else if let Some(last) = self.last_logical_pos.take() {
                let (x, y) = pos.unwrap_or(last);
                let event = if focused {
                    TouchEvent::Ended { x, y }
                } else {
                    TouchEvent::Cancelled { x, y }
                };
                send(event);
            } else if focused
                && response.clicked_by(egui::PointerButton::Primary)
                && let Some((x, y)) = pos
            {
                // A press and release can arrive in one egui frame.
                if alt && let Some(points) = pair {
                    send(TouchEvent::Pair { phase: TouchPhase::Began, points });
                    send(TouchEvent::Pair { phase: TouchPhase::Ended, points });
                } else {
                    send(TouchEvent::Began { x, y });
                    send(TouchEvent::Ended { x, y });
                }
            }
            // The screen holds the keyboard focus unless a field in the
            // window, such as Open URL, has it. Tab, the arrows, and Escape
            // go to the app instead of moving egui's focus.
            let focused_widget = ctx.memory(|memory| memory.focused());
            if focused_widget.is_none() || response.clicked() || response.drag_started() {
                response.request_focus();
            }
            ctx.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
            let screen_keys = focused_widget.is_none_or(|id| id == response.id);
            self.screen_id = Some(response.id);
            // Read the input first: `ctx.input` holds the context lock, and
            // calling other context methods inside it deadlocks.
            let (events, modifiers, window_focused) =
                ctx.input(|input| (input.events.clone(), input.modifiers, input.focused));
            let inputs = if window_focused && screen_keys {
                self.keyboard.translate(&events, modifiers, cfg!(target_os = "macos"))
            } else {
                self.keyboard.release_all()
            };
            for input in inputs {
                let _ = self.commands.send(SimulatorCommand::Keyboard(input));
            }
            // Input methods compose text for the app's focused text field.
            if window_focused && screen_keys && simulator_keyboard::text_input_focused() {
                let cursor = egui::Rect::from_center_size(rect.center(), Vec2::new(1.0, 20.0));
                ctx.output_mut(|output| {
                    output.ime = Some(egui::output::IMEOutput { rect, cursor_rect: cursor });
                });
            }
        }
    }

    /// A short message at the bottom of the window for a few seconds.
    fn paint_toast(&mut self, ctx: &egui::Context) {
        let Some((message, shown)) = &self.toast else {
            return;
        };
        let remaining = Duration::from_secs(4).saturating_sub(shown.elapsed());
        if remaining.is_zero() {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(remaining);
        let (text, color) = match message {
            Ok(text) => (text.as_str(), Color32::from_rgb(225, 232, 240)),
            Err(text) => (text.as_str(), Color32::LIGHT_RED),
        };
        egui::Area::new(egui::Id::new("simulator-toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, -14.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(320.0);
                    ui.label(RichText::new(text).small().color(color));
                });
            });
    }
}

impl eframe::App for AppSimulatorWindow {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        if !self.finished {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        // Ask before `ctx.input_mut`: it holds the context lock that
        // `memory` needs, and calling it inside deadlocks.
        let focused_widget = ctx.memory(|memory| memory.focused());
        let text_field_focused = focused_widget.is_some() && focused_widget != self.screen_id;
        // While a text field in the app has focus, shortcuts that edit text
        // there go to the app.
        let app_text_focused = !text_field_focused && simulator_keyboard::text_input_focused();
        let mac = cfg!(target_os = "macos");
        let (actions, dropped, hovering) = ctx.input_mut(|input| {
            let actions: Vec<MenuAction> = if text_field_focused {
                Vec::new()
            } else {
                MenuAction::ALL
                    .into_iter()
                    .filter(|action| !(app_text_focused && action.edits_text(mac)))
                    .filter(|action| input.consume_shortcut(&action.shortcut()))
                    .collect()
            };
            let dropped: Vec<PathBuf> = input.raw.dropped_files.iter().filter_map(|file| file.path.clone()).collect();
            (actions, dropped, !input.raw.hovered_files.is_empty())
        });
        for action in actions {
            self.perform(action);
        }
        // Images join the photo library, as in the reference simulator; an
        // app opens.
        let (images, others): (Vec<PathBuf>, Vec<PathBuf>) =
            dropped.into_iter().partition(|path| path.is_file() && simulator_photos::is_image_path(path));
        if !images.is_empty() {
            if self.running() {
                for path in &images {
                    let _ = self
                        .commands
                        .send(SimulatorCommand::Service(ServiceCommand::Photo(PhotoCommand::Add(path.clone()))));
                }
                let names: Vec<String> = images
                    .iter()
                    .filter_map(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()))
                    .collect();
                self.show_toast(Ok(format!("Added {} to Photos", names.join(", "))));
            } else {
                self.show_toast(Err("Start an app to add photos to its library.".into()));
            }
        }
        if let Some(path) = others.first() {
            self.open_app(path);
        }
        let menu_bar = egui::TopBottomPanel::top("simulator-menu-bar").show(ctx, |ui| self.menu_bar(ui));
        let title_bar = egui::TopBottomPanel::top("simulator-title-bar")
            .exact_height(34.0)
            .show(ctx, |ui| self.title_bar(ui));
        self.title_bar_height = menu_bar.response.rect.height() + title_bar.response.rect.height();
        if self.view.controls {
            let panel = egui::SidePanel::right("simulator-controls")
                .resizable(false)
                .exact_width(CONTROLS_WIDTH)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.controls(ui));
                });
            self.controls_width = panel.response.rect.width();
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(DEVICE_MARGIN))
            .show(ctx, |ui| self.device_area(ui));
        self.url_dialog(ctx);
        if hovering {
            paint_drop_target(ctx);
        }
        self.paint_toast(ctx);
    }
}

/// Shows that dropping a file on the window opens it.
fn paint_drop_target(ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop-target")));
    painter.rect_filled(screen, 0.0, Color32::from_black_alpha(150));
    painter.rect_stroke(
        screen.shrink(6.0),
        8.0,
        egui::Stroke::new(2.0_f32, Color32::from_rgb(120, 170, 230)),
        egui::StrokeKind::Inside,
    );
    painter.text(
        screen.center(),
        egui::Align2::CENTER_CENTER,
        "Drop an app to open it, or images to add them to Photos",
        egui::FontId::proportional(18.0),
        Color32::WHITE,
    );
}

struct Preview {
    guest: Vec<u8>,
    count: u64,
    error: Option<String>,
}

impl Preview {
    fn new() -> Result<Self, String> {
        let guest = counter_fixture();
        let count = run_preview_event(&guest, 0, false)?;
        Ok(Self {
            guest,
            count,
            error: None,
        })
    }

    fn screen(&mut self, ui: &mut egui::Ui) -> egui::Response {
        ui.vertical_centered(|ui| {
            ui.add_space(40.0);
            ui.heading("Counter");
            ui.add_space(10.0);
            ui.label(RichText::new(self.count.to_string()).size(64.0).strong());
            ui.add_space(12.0);
            let button = ui.add_sized(
                [160.0, 46.0],
                egui::Button::new(
                    RichText::new("Add one")
                        .size(18.0)
                        .color(Color32::from_rgb(17, 33, 31)),
                )
                .fill(Color32::from_rgb(124, 226, 193)),
            );
            if button.clicked() {
                match run_preview_event(&self.guest, self.count, true) {
                    Ok(count) => self.count = count,
                    Err(error) => self.error = Some(error),
                }
            }
            if let Some(error) = &self.error {
                ui.label(RichText::new(error).color(Color32::LIGHT_RED));
            }
            button
        })
        .inner
    }
}

impl eframe::App for Preview {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.label("ARM64 guest demo");
            ui.add_space(8.0);
            egui::Frame::new()
                .fill(Color32::from_rgb(24, 35, 44))
                .stroke(egui::Stroke::new(2.0_f32, Color32::from_rgb(67, 82, 98)))
                .corner_radius(28)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    self.screen(ui);
                });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput, Rect, pos2, vec2};

    #[test]
    fn click_updates_counter_through_the_arm64_guest() {
        let mut preview = Preview::new().unwrap();
        let ctx = egui::Context::default();
        let mut button = Rect::NOTHING;
        let input = |events| RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(390.0, 700.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input(vec![]), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| button = preview.screen(ui).rect);
        });
        assert_eq!(preview.count, 0);

        let pos = button.center();
        for expected in 1..=2 {
            for pressed in [true, false] {
                let _ = ctx.run(
                    input(vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ]),
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            preview.screen(ui);
                        });
                    },
                );
            }
            assert_eq!(preview.count, expected);
            assert!(preview.error.is_none());
        }
    }

    #[test]
    fn lays_out_the_system_overlay_from_the_profile() {
        use crate::simulator_bezel::SystemOverlay;
        use DeviceOrientation::{Landscape, Portrait};
        let phone = SystemOverlay::layout(DeviceProfile::StandardPhone, Portrait);
        assert_eq!(
            phone.status_bar,
            Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(390.0, 47.0)))
        );
        assert_eq!(phone.island, None);
        let indicator = phone.home_indicator.unwrap();
        assert_eq!((indicator.center().x, indicator.width()), (195.0, 140.0));
        // The home indicator stays inside the bottom safe-area inset.
        assert!(indicator.min.y >= 844.0 - 34.0 && indicator.max.y <= 844.0);
        let landscape = SystemOverlay::layout(DeviceProfile::StandardPhone, Landscape);
        assert_eq!(landscape.status_bar, None);
        assert!(landscape.home_indicator.unwrap().min.y >= 390.0 - 21.0);
        let se = SystemOverlay::layout(DeviceProfile::IphoneSe, Portrait);
        assert_eq!(se.status_bar.unwrap().height(), 20.0);
        assert_eq!(se.home_indicator, None);
        assert_eq!(
            SystemOverlay::layout(DeviceProfile::IphoneSe, Landscape),
            SystemOverlay {
                status_bar: None,
                island: None,
                home_indicator: None
            }
        );
        let island = SystemOverlay::layout(DeviceProfile::Iphone16Pro, Portrait)
            .island
            .unwrap();
        assert!(island.max.y < 62.0 && (island.center().x - 201.0).abs() < 0.001);
        let island = SystemOverlay::layout(DeviceProfile::Iphone16Pro, Landscape)
            .island
            .unwrap();
        assert!(island.max.x < 62.0);
        assert_eq!(
            SystemOverlay::layout(DeviceProfile::IpadPro11M4, Landscape)
                .home_indicator
                .unwrap()
                .width(),
            315.0
        );
    }

    #[test]
    fn menu_shortcuts_follow_the_reference_simulator() {
        let shortcut = |modifiers, key| egui::KeyboardShortcut::new(modifiers, key);
        let command = Modifiers::COMMAND;
        for mac in [true, false] {
            assert_eq!(MenuAction::SaveScreenshot.shortcut_for(mac), shortcut(command, egui::Key::S));
            assert_eq!(MenuAction::Home.shortcut_for(mac), shortcut(command | Modifiers::SHIFT, egui::Key::H));
            assert_eq!(MenuAction::Lock.shortcut_for(mac), shortcut(command, egui::Key::L));
            assert_eq!(MenuAction::RotateLeft.shortcut_for(mac), shortcut(command, egui::Key::ArrowLeft));
            assert_eq!(MenuAction::RotateRight.shortcut_for(mac), shortcut(command, egui::Key::ArrowRight));
        }
        assert_eq!(
            MenuAction::Shake.shortcut_for(true),
            shortcut(Modifiers::MAC_CMD | Modifiers::CTRL, egui::Key::Z)
        );
        assert_eq!(MenuAction::Shake.shortcut_for(false), shortcut(command | Modifiers::SHIFT, egui::Key::Z));
        for mac in [true, false] {
            assert_eq!(MenuAction::ToggleSoftwareKeyboard.shortcut_for(mac), shortcut(command, egui::Key::K));
            assert_eq!(
                MenuAction::ConnectHardwareKeyboard.shortcut_for(mac),
                shortcut(command | Modifiers::SHIFT, egui::Key::K)
            );
        }
        // Every shortcut is distinct, and a pressed shortcut triggers only its
        // own command even though matching ignores extra Shift.
        for mac in [true, false] {
            let pressed = |action: MenuAction| {
                let shortcut = action.shortcut_for(mac);
                let mut modifiers = shortcut.modifiers;
                if mac {
                    modifiers.mac_cmd |= modifiers.command;
                } else {
                    modifiers.ctrl |= modifiers.command;
                }
                (modifiers, shortcut.logical_key)
            };
            for action in MenuAction::ALL {
                let (modifiers, key) = pressed(action);
                let first = MenuAction::ALL
                    .into_iter()
                    .find(|other| {
                        let pattern = other.shortcut_for(mac);
                        pattern.logical_key == key && modifiers.matches_logically(pattern.modifiers)
                    });
                assert_eq!(first, Some(action), "mac={mac}");
            }
        }
    }

    #[test]
    fn mirrors_pinch_indicators_around_the_center() {
        let size = [390.0, 844.0];
        let center = (195.0, 422.0);
        assert_eq!(pinch_points((215.0, 442.0), center, size), [(215.0, 442.0), (175.0, 402.0)]);
        // The pointer at the center puts both fingers together.
        assert_eq!(pinch_points(center, center, size), [center, center]);
        // A moved center (Shift-Option) keeps the fingers around it.
        assert_eq!(pinch_points((100.0, 100.0), (80.0, 120.0), size), [(100.0, 100.0), (60.0, 140.0)]);
        // The mirrored finger stays on the screen.
        assert_eq!(pinch_points((10.0, 20.0), (300.0, 800.0), size), [(10.0, 20.0), (390.0, 844.0)]);
    }

    #[test]
    fn opens_app_bundles_and_folders_that_hold_one() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Runner.app");
        std::fs::create_dir(&app).unwrap();
        assert_eq!(app_bundle(&app).unwrap(), app);
        assert_eq!(app_bundle(dir.path()).unwrap(), app);
        std::fs::create_dir(dir.path().join("Other.app")).unwrap();
        assert!(app_bundle(dir.path()).is_err());
        let zip = dir.path().join("flutter-counter.zip");
        std::fs::write(&zip, b"PK").unwrap();
        assert!(app_bundle(&zip).unwrap_err().contains("Extract it"));
        assert!(app_bundle(&dir.path().join("missing.app")).is_err());
    }

    #[test]
    fn maps_screen_rect_coordinates_to_ios_logical_points() {
        let rect = Rect::from_min_size(pos2(20.0, 40.0), vec2(195.0, 422.0));
        let profile = DeviceProfile::StandardPhone.logical_size();
        assert_eq!(
            screen_point_to_logical(rect, pos2(20.0, 40.0), profile),
            (0.0, 0.0)
        );
        assert_eq!(
            screen_point_to_logical(rect, pos2(117.5, 251.0), profile),
            (195.0, 422.0)
        );
        assert_eq!(
            screen_point_to_logical(rect, pos2(215.0, 462.0), profile),
            (390.0, 844.0)
        );
        // Out-of-bounds positions clamp cleanly to logical bounds.
        assert_eq!(
            screen_point_to_logical(rect, pos2(-50.0, 999.0), profile),
            (0.0, 844.0)
        );
        let se_rect = Rect::from_min_size(pos2(20.0, 40.0), vec2(187.5, 333.5));
        assert_eq!(
            screen_point_to_logical(
                se_rect,
                pos2(113.75, 206.75),
                DeviceProfile::IphoneSe.logical_size(),
            ),
            (187.5, 333.5)
        );
        assert_eq!(
            screen_point_to_logical(
                se_rect,
                pos2(220.0, 400.0),
                DeviceProfile::IphoneSe.logical_size(),
            ),
            (375.0, 667.0)
        );
        let landscape_rect = Rect::from_min_size(pos2(20.0, 40.0), vec2(422.0, 195.0));
        let landscape = DeviceOrientation::Landscape.logical_size(DeviceProfile::StandardPhone);
        let (x, y) = screen_point_to_logical(landscape_rect, pos2(412.0, 71.0), landscape);
        assert!((x - 784.0).abs() < 0.001);
        assert!((y - 62.0).abs() < 0.001);
    }
}
