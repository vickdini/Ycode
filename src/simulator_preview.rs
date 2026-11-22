use crate::{simulator::run_preview_event, simulator_fixture::counter_fixture};
use eframe::egui::{self, Color32, RichText};
use std::process::ExitCode;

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
}
