//! The photo picker and alerts the preview draws over the app's screen.
//!
//! When the app presents `PHPickerViewController` or `UIImagePickerController`
//! and `YCODE_PICK` doesn't answer it, the preview shows the simulated photo
//! library as a grid of thumbnails, as Photos' picker does: tap a photo to pick
//! it, or, when the app lets the user pick several, tap photos to select them
//! and then **Add**. **Cancel** cancels. An alert the app presents shows its
//! title, message, and buttons.

use crate::{
    simulator::SimulatorCommand,
    simulator_photos::{self, PhotoCommand, Sheet},
    simulator_services::ServiceCommand,
};
use eframe::egui::{self, Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind, Vec2};
use std::sync::mpsc;

const BLUE: Color32 = Color32::from_rgb(10, 132, 255);

/// Thumbnail textures and the selection for the shown sheet.
#[derive(Default)]
pub struct PhotoSheet {
    serial: u64,
    textures: Vec<egui::TextureHandle>,
    selection: Vec<usize>,
}

impl PhotoSheet {
    /// Draws the sheet the app waits on, if any, over `screen`, whose width is
    /// `logical_width` points. Returns whether a sheet covers the screen.
    pub fn paint(
        &mut self,
        ui: &mut egui::Ui,
        screen: Rect,
        logical_width: f64,
        commands: &mpsc::Sender<SimulatorCommand>,
    ) -> bool {
        let Some(sheet) = simulator_photos::sheet() else {
            self.serial = 0;
            self.textures.clear();
            self.selection.clear();
            return false;
        };
        let point = screen.width() / logical_width.max(1.0) as f32;
        let painter = ui.painter().with_clip_rect(screen);
        painter.rect_filled(screen, 0.0, Color32::from_black_alpha(110));
        // The sheet takes every click on the screen.
        ui.interact(screen, ui.id().with("photo-sheet-backdrop"), Sense::click());
        let send = |command: PhotoCommand| {
            let _ = commands.send(SimulatorCommand::Service(ServiceCommand::Photo(command)));
        };
        match sheet {
            Sheet::Picker { serial, limit, photos } => {
                if self.serial != serial {
                    self.serial = serial;
                    self.selection.clear();
                    self.textures = photos
                        .iter()
                        .enumerate()
                        .map(|(index, photo)| {
                            let image = egui::ColorImage::from_rgba_unmultiplied(photo.size, &photo.rgba);
                            ui.ctx().load_texture(
                                format!("photo-{serial}-{index}"),
                                image,
                                egui::TextureOptions::LINEAR,
                            )
                        })
                        .collect();
                }
                let panel = Rect::from_min_max(
                    egui::pos2(screen.left(), screen.top() + 48.0 * point),
                    screen.max,
                );
                painter.rect_filled(
                    panel,
                    CornerRadius {
                        nw: (12.0 * point) as u8,
                        ne: (12.0 * point) as u8,
                        sw: 0,
                        se: 0,
                    },
                    Color32::from_rgb(242, 242, 247),
                );
                let header = Rect::from_min_size(panel.min, Vec2::new(panel.width(), 52.0 * point));
                let font = FontId::proportional(17.0 * point);
                painter.text(
                    header.center(),
                    egui::Align2::CENTER_CENTER,
                    if photos.is_empty() { "No Photos" } else { "Photos" },
                    FontId::proportional(17.0 * point),
                    Color32::BLACK,
                );
                let cancel = Rect::from_min_size(header.min, Vec2::new(90.0 * point, header.height()));
                painter.text(
                    cancel.left_center() + Vec2::new(16.0 * point, 0.0),
                    egui::Align2::LEFT_CENTER,
                    "Cancel",
                    font.clone(),
                    BLUE,
                );
                if ui
                    .interact(cancel, ui.id().with("photo-cancel"), Sense::click())
                    .clicked()
                {
                    send(PhotoCommand::Pick(None));
                }
                if limit != 1 {
                    let add = Rect::from_min_size(
                        egui::pos2(header.right() - 110.0 * point, header.top()),
                        Vec2::new(110.0 * point, header.height()),
                    );
                    let enabled = !self.selection.is_empty();
                    painter.text(
                        add.right_center() - Vec2::new(16.0 * point, 0.0),
                        egui::Align2::RIGHT_CENTER,
                        if enabled {
                            format!("Add ({})", self.selection.len())
                        } else {
                            "Add".to_owned()
                        },
                        font,
                        if enabled { BLUE } else { Color32::GRAY },
                    );
                    if enabled
                        && ui
                            .interact(add, ui.id().with("photo-add"), Sense::click())
                            .clicked()
                    {
                        send(PhotoCommand::Pick(Some(self.selection.clone())));
                    }
                }
                // Four square cells a row, two points apart.
                let gap = 2.0 * point;
                let side = (panel.width() - 3.0 * gap) / 4.0;
                for (index, photo) in photos.iter().enumerate() {
                    let row = (index / 4) as f32;
                    let column = (index % 4) as f32;
                    let cell = Rect::from_min_size(
                        egui::pos2(
                            panel.left() + column * (side + gap),
                            header.bottom() + row * (side + gap),
                        ),
                        Vec2::splat(side),
                    );
                    if cell.top() > screen.bottom() {
                        break;
                    }
                    if let Some(texture) = self.textures.get(index) {
                        // Fill the square, cropping the longer side.
                        let [width, height] = photo.size.map(|side| side.max(1) as f32);
                        let uv = if width > height {
                            let inset = (1.0 - height / width) / 2.0;
                            Rect::from_min_max(egui::pos2(inset, 0.0), egui::pos2(1.0 - inset, 1.0))
                        } else {
                            let inset = (1.0 - width / height) / 2.0;
                            Rect::from_min_max(egui::pos2(0.0, inset), egui::pos2(1.0, 1.0 - inset))
                        };
                        painter.image(texture.id(), cell, uv, Color32::WHITE);
                    }
                    let response = ui
                        .interact(cell, ui.id().with(("photo-cell", index)), Sense::click())
                        .on_hover_text(format!("{} — {} × {}", photo.name, photo.width, photo.height));
                    if let Some(position) = self.selection.iter().position(|&picked| picked == index) {
                        painter.rect_stroke(cell, 0.0, Stroke::new(3.0 * point, BLUE), StrokeKind::Inside);
                        let badge = cell.right_bottom() - Vec2::splat(14.0 * point);
                        painter.circle(badge, 10.0 * point, BLUE, Stroke::new(1.5 * point, Color32::WHITE));
                        painter.text(
                            badge,
                            egui::Align2::CENTER_CENTER,
                            (position + 1).to_string(),
                            FontId::proportional(12.0 * point),
                            Color32::WHITE,
                        );
                    }
                    if response.clicked() {
                        if limit == 1 {
                            send(PhotoCommand::Pick(Some(vec![index])));
                        } else if let Some(position) = self.selection.iter().position(|&picked| picked == index) {
                            self.selection.remove(position);
                        } else if limit == 0 || self.selection.len() < limit {
                            self.selection.push(index);
                        }
                    }
                }
            }
            Sheet::Alert {
                title,
                message,
                actions,
                ..
            } => {
                let width = 270.0 * point;
                let line = 44.0 * point;
                let text_height = if message.is_empty() { 54.0 } else { 80.0 } * point;
                let buttons = actions.len().max(1);
                let stacked = buttons > 2;
                let height = text_height + if stacked { line * buttons as f32 } else { line };
                let alert = Rect::from_center_size(screen.center(), Vec2::new(width, height));
                painter.rect_filled(alert, 14.0 * point, Color32::from_rgb(242, 242, 247));
                painter.text(
                    egui::pos2(alert.center().x, alert.top() + 26.0 * point),
                    egui::Align2::CENTER_CENTER,
                    &title,
                    FontId::proportional(17.0 * point),
                    Color32::BLACK,
                );
                if !message.is_empty() {
                    painter.text(
                        egui::pos2(alert.center().x, alert.top() + 52.0 * point),
                        egui::Align2::CENTER_CENTER,
                        &message,
                        FontId::proportional(13.0 * point),
                        Color32::BLACK,
                    );
                }
                let divider = Stroke::new(1.0_f32, Color32::from_gray(200));
                for (index, action) in actions.iter().enumerate() {
                    let button = if stacked {
                        Rect::from_min_size(
                            egui::pos2(alert.left(), alert.top() + text_height + line * index as f32),
                            Vec2::new(width, line),
                        )
                    } else {
                        let each = width / buttons as f32;
                        Rect::from_min_size(
                            egui::pos2(alert.left() + each * index as f32, alert.top() + text_height),
                            Vec2::new(each, line),
                        )
                    };
                    painter.hline(button.x_range(), button.top(), divider);
                    if !stacked && index > 0 {
                        painter.vline(button.left(), button.y_range(), divider);
                    }
                    painter.text(
                        button.center(),
                        egui::Align2::CENTER_CENTER,
                        action,
                        FontId::proportional(17.0 * point),
                        BLUE,
                    );
                    if ui
                        .interact(button, ui.id().with(("alert-action", index)), Sense::click())
                        .clicked()
                    {
                        send(PhotoCommand::AlertAction(index));
                    }
                }
                if actions.is_empty() {
                    // An alert without actions can't be dismissed by the user.
                    painter.text(
                        egui::pos2(alert.center().x, alert.bottom() - line / 2.0),
                        egui::Align2::CENTER_CENTER,
                        "(no buttons)",
                        FontId::proportional(13.0 * point),
                        Color32::GRAY,
                    );
                }
            }
        }
        true
    }
}
