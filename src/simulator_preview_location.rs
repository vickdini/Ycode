//! The preview's Location control, like the reference simulator's Features →
//! Location menu: None, Apple, the built-in routes, a custom coordinate, and a
//! GPX file. The choice applies to the running app at once and to later
//! launches from the preview.

use crate::{
    simulator::SimulatorCommand,
    simulator_location::{self, PRESETS, Scenario},
    simulator_services::ServiceCommand,
};
use eframe::egui::{self, Color32, RichText};
use std::sync::mpsc;

/// The Location control's text fields and last error.
#[derive(Default)]
pub struct LocationControls {
    latitude: String,
    longitude: String,
    error: Option<String>,
    /// The launch scenario's label from `YCODE_LOCATION`, read once.
    launch_label: Option<String>,
}

impl LocationControls {
    /// Shows the control; a choice goes to the app through `commands`.
    pub fn show(&mut self, ui: &mut egui::Ui, commands: &mpsc::Sender<SimulatorCommand>, width: f32) {
        let launch_label = self.launch_label.get_or_insert_with(|| {
            std::env::var("YCODE_LOCATION")
                .ok()
                .and_then(|spec| Scenario::parse(&spec).ok())
                .unwrap_or_default()
                .label()
        });
        let current = simulator_location::preview_scenario()
            .map(|scenario| scenario.label())
            .unwrap_or_else(|| launch_label.clone());
        let mut chosen = None;
        ui.label("Location");
        egui::ComboBox::from_id_salt("simulated-location")
            .selected_text(&current)
            .width(width)
            .show_ui(ui, |ui| {
                if ui.selectable_label(current == "None", "None").clicked() {
                    chosen = Some(Scenario::None);
                }
                for (name, label) in PRESETS {
                    if ui.selectable_label(false, *label).clicked() {
                        chosen = Scenario::parse(name).ok();
                    }
                }
            })
            .response
            .on_hover_text("Features → Location: where the simulated device is.");
        ui.horizontal(|ui| {
            let field_width = (width - 70.0) / 2.0;
            ui.add(coordinate_field(&mut self.latitude, "Latitude", field_width));
            ui.add(coordinate_field(&mut self.longitude, "Longitude", field_width));
            let ready = !self.latitude.trim().is_empty() && !self.longitude.trim().is_empty();
            if ui
                .add_enabled(ready, egui::Button::new("Set"))
                .on_hover_text("Custom Location…")
                .clicked()
            {
                let spec = format!("{},{}", self.latitude.trim(), self.longitude.trim());
                match Scenario::parse(&spec) {
                    Ok(scenario) => chosen = Some(scenario),
                    Err(error) => self.error = Some(error),
                }
            }
        });
        if ui
            .button("Load GPX…")
            .on_hover_text("Play a GPX file's waypoints, track, or route at its recorded times.")
            .clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("GPS Exchange Format", &["gpx"])
                .pick_file()
        {
            match Scenario::parse(&path.to_string_lossy()) {
                Ok(scenario) => chosen = Some(scenario),
                Err(error) => self.error = Some(error),
            }
        }
        if let Some(scenario) = chosen {
            self.error = None;
            simulator_location::set_preview_scenario(scenario.clone());
            let _ = commands.send(SimulatorCommand::Service(ServiceCommand::SetLocation(
                scenario,
            )));
        }
        if let Some(error) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, RichText::new(error).small());
        }
    }
}

fn coordinate_field<'a>(text: &'a mut String, hint: &str, width: f32) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text)
        .hint_text(hint)
        .desired_width(width)
}
