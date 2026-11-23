use crate::{
    simulator::{
        DeviceOrientation, DeviceProfile, SimulatorCommand, TextInputEvent, TouchEvent, run_app_with_channels,
        run_preview_event,
    },
    simulator_canvas::RenderedFrame,
    simulator_fixture::counter_fixture,
    simulator_urls,
};
use eframe::egui::{self, Color32, RichText, Sense, Vec2};
use std::{
    path::PathBuf,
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
    let app = AppSimulatorWindow::spawn(app_path, DeviceProfile::from_env()?);
    eframe::run_native(
        &title,
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([430.0, 910.0])
                .with_min_inner_size([320.0, 560.0]),
            ..Default::default()
        },
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(app))
        }),
    )
    .map(|()| ExitCode::SUCCESS)
    .map_err(|error| format!("Could not open simulator window: {error}"))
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
    cancelled: Arc<AtomicBool>,
    requested_orientation: Option<DeviceOrientation>,
    restart_profile: Option<DeviceProfile>,
    finished: bool,
}

impl AppSimulatorWindow {
    fn spawn(app_path: PathBuf, device_profile: DeviceProfile) -> Self {
        let app_name = app_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("App")
            .to_owned();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (frame_tx, frame_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let worker_path = app_path.clone();
        thread::spawn(move || {
            let result = run_app_with_channels(
                &worker_path,
                cmd_rx,
                frame_tx,
                &worker_cancelled,
                device_profile,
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
            cancelled,
            requested_orientation: None,
            restart_profile: None,
            finished: false,
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let mut latest = None;
        while let Ok(frame) = self.frames.try_recv() {
            latest = Some(frame);
        }
        if let Some(frame) = latest {
            if self.requested_orientation == Some(DeviceOrientation::from_frame(&frame)) {
                self.requested_orientation = None;
            }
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
            self.latest_frame = Some(frame);
            ctx.request_repaint();
        }
        if let Some(url) = simulator_urls::take_opened().pop() {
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
            *self = Self::spawn(self.app_path.clone(), profile);
        }
    }

    fn restart(&mut self, device_profile: DeviceProfile) {
        self.restart_profile = Some(device_profile);
        self.cancelled.store(true, Ordering::Relaxed);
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
        let requested = self.orientation().rotated();
        if self.commands.send(SimulatorCommand::Rotate(requested)).is_ok() {
            self.requested_orientation = Some(requested);
        }
    }

    fn save_screenshot(&mut self) {
        let Some(frame) = &self.latest_frame else {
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

impl eframe::App for AppSimulatorWindow {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        if !self.finished {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        let screenshot_shortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::S);
        let mut save = ctx.input_mut(|input| input.consume_shortcut(&screenshot_shortcut));
        egui::TopBottomPanel::top("simulator-toolbar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                save |= ui
                    .add_enabled(
                        self.latest_frame.is_some(),
                        egui::Button::new("Save screenshot…"),
                    )
                    .on_hover_text(ctx.format_shortcut(&screenshot_shortcut))
                    .clicked();
                if ui
                    .add_enabled(
                        self.restart_profile.is_none(),
                        egui::Button::new("Restart app"),
                    )
                    .clicked()
                {
                    self.restart(self.device_profile);
                    ctx.request_repaint();
                }
                if self.restart_profile.is_some() {
                    ui.spinner();
                    ui.small("Restarting…");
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
                    ui.spinner();
                    ui.label(
                        RichText::new("Booting iOS runtime…")
                            .small()
                            .color(Color32::from_rgb(155, 175, 190)),
                    );
                }
                ui.add(egui::Label::new(RichText::new(&self.app_name).strong()).truncate());
            });
            ui.add_enabled_ui(self.restart_profile.is_none(), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Device");
                    let mut selected = self.device_profile;
                    egui::ComboBox::from_id_salt("device-profile")
                        .selected_text(selected.label())
                        .show_ui(ui, |ui| {
                            for profile in DeviceProfile::ALL {
                                ui.selectable_value(&mut selected, profile, profile.label());
                            }
                        });
                    if selected != self.device_profile {
                        self.restart(selected);
                        ctx.request_repaint();
                    }
                });
            });
            ui.horizontal(|ui| {
                let label = match self.orientation() {
                    DeviceOrientation::Portrait => "Rotate to landscape",
                    DeviceOrientation::Landscape => "Rotate to portrait",
                };
                if ui
                    .add_enabled(
                        self.latest_frame.is_some()
                            && !self.finished
                            && self.restart_profile.is_none()
                            && self.requested_orientation.is_none(),
                        egui::Button::new(label),
                    )
                    .clicked()
                {
                    self.rotate();
                }
                if self.requested_orientation.is_some() {
                    ui.spinner();
                    ui.small("Rotating…");
                }
            });
            if let Some(url) = &self.opened_url {
                ui.add(egui::Label::new(RichText::new(format!("Opened URL: {url}")).small()).truncate())
                    .on_hover_text("Ycode has no browser, so the app stays in front.");
            }
            if let Some(status) = &self.screenshot_status {
                match status {
                    Ok(message) => ui.small(message),
                    Err(message) => ui.colored_label(Color32::LIGHT_RED, message),
                };
            }
        });
        if save {
            self.save_screenshot();
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(error) = &self.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(Color32::LIGHT_RED));
            }
            ui.add_space(6.0);
            let logical_size = self.orientation().logical_size(self.device_profile);
            let [width, height] = logical_size;
            let aspect = (width / height) as f32;
            let avail = ui.available_size();
            let frame_pad = 24.0_f32;
            let max_w = (avail.x - frame_pad).max(120.0);
            let max_h = (avail.y - frame_pad).max(200.0);
            let (screen_w, screen_h) = if max_w / max_h > aspect {
                (max_h * aspect, max_h)
            } else {
                (max_w, max_w / aspect)
            };
            ui.vertical_centered(|ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgb(18, 22, 28))
                    .stroke(egui::Stroke::new(2.0_f32, Color32::from_rgb(67, 82, 98)))
                    .corner_radius(28)
                    .inner_margin(10)
                    .show(ui, |ui| {
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::new(screen_w, screen_h), Sense::click_and_drag());
                        if let Some(texture) = &self.texture {
                            ui.painter().image(
                                texture.id(),
                                rect,
                                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else {
                            ui.painter().rect_filled(rect, 18.0, Color32::from_rgb(24, 30, 38));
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

                        if !self.finished
                            && self.restart_profile.is_none()
                            && self.requested_orientation.is_none()
                        {
                            let pos = response
                                .interact_pointer_pos()
                                .map(|pos| screen_point_to_logical(rect, pos, logical_size));
                            let (focused, primary_down) = ctx.input(|input| {
                                (input.focused, input.pointer.primary_down())
                            });
                            let held =
                                focused && primary_down && response.is_pointer_button_down_on();
                            if held {
                                if let Some((x, y)) = pos {
                                    let event = match self.last_logical_pos.replace((x, y)) {
                                        None => Some(TouchEvent::Began { x, y }),
                                        Some(last) if last != (x, y) => {
                                            Some(TouchEvent::Moved { x, y })
                                        }
                                        _ => None,
                                    };
                                    if let Some(event) = event {
                                        let _ = self.commands.send(SimulatorCommand::Touch(event));
                                    }
                                }
                            } else if let Some(last) = self.last_logical_pos.take() {
                                let (x, y) = pos.unwrap_or(last);
                                let event = if focused {
                                    TouchEvent::Ended { x, y }
                                } else {
                                    TouchEvent::Cancelled { x, y }
                                };
                                let _ = self.commands.send(SimulatorCommand::Touch(event));
                            } else if focused
                                && response.clicked_by(egui::PointerButton::Primary)
                                && let Some((x, y)) = pos
                            {
                                // A press and release can arrive in one egui frame.
                                let _ = self
                                    .commands
                                    .send(SimulatorCommand::Touch(TouchEvent::Began { x, y }));
                                let _ = self
                                    .commands
                                    .send(SimulatorCommand::Touch(TouchEvent::Ended { x, y }));
                            }
                            let text_events: Vec<TextInputEvent> = ctx.input(|input| {
                                if !input.focused {
                                    return Vec::new();
                                }
                                input
                                    .events
                                    .iter()
                                    .filter_map(|event| match event {
                                        egui::Event::Text(text) if !text.is_empty() => {
                                            Some(TextInputEvent::Insert(text.clone()))
                                        }
                                        egui::Event::Key {
                                            key: egui::Key::Backspace,
                                            pressed: true,
                                            ..
                                        } => Some(TextInputEvent::DeleteBackward),
                                        egui::Event::Key {
                                            key: egui::Key::Enter,
                                            pressed: true,
                                            ..
                                        } => Some(TextInputEvent::Insert("\n".to_owned())),
                                        _ => None,
                                    })
                                    .collect()
                            });
                            for event in text_events {
                                let _ = self.commands.send(SimulatorCommand::Text(event));
                            }
                        }
                    });
            });
        });
    }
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
