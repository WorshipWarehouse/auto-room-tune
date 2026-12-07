use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn target_editor_window(&mut self, ctx: &egui::Context) {
        if !self.target_editor_open || self.run_active() {
            return;
        }
        let mut open = true;
        egui::Window::new("Target curve")
            .open(&mut open)
            .default_width(820.0)
            .default_height(700.0)
            .min_width(620.0)
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(
                        "Drag points or edit the table. Targets are stored separately from \
                         microphone calibration.",
                    )
                    .size(10.5)
                    .color(MUTED),
                );
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.ui_target(ui);
                    });
            });
        if !open {
            self.target_editor_open = false;
        }
    }

    fn ui_target(&mut self, ui: &mut egui::Ui) {
        self.curve_draft
            .points
            .sort_by(|a, b| a.frequency_hz.total_cmp(&b.frequency_hz));
        // Drag editing is deliberately log-frequency: the x axis is the same
        // Hz scale used by the RTA and the GEQ plot.
        if plot::target_editor(
            ui,
            320.0,
            &mut self.curve_draft.points,
            &mut self.target_drag,
        ) {
            self.curve_error = None;
        }

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut self.curve_name).desired_width(220.0));
            if ui.add(accent_button("Save curve")).clicked() {
                self.save_curve_draft();
            }
            if ui.button("Duplicate").clicked() {
                self.curve_name = format!("{} copy", self.curve_draft.name);
                self.selected_curve_id = None;
                self.save_curve_draft();
            }
            if ui.button("Flat response").clicked() {
                self.curve_draft = TargetCurve::flat();
                self.curve_name = "Flat".into();
                self.selected_curve_id = None;
                self.curve_error = None;
            }
            if let Some(id) = self.selected_curve_id.clone() {
                if ui.add(egui::Button::new("Delete").fill(DANGER)).clicked() {
                    self.delete_saved_curve(&id);
                }
            }
        });
        if let Some(error) = &self.curve_error {
            ui.label(RichText::new(error).color(DANGER).size(11.0));
        }

        ui.add_space(8.0);
        card(ui, "Points", |ui| {
            let mut remove = None;
            egui::Grid::new("target_points")
                .num_columns(4)
                .striped(true)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Frequency (Hz)").size(10.0).color(MUTED));
                    ui.label(RichText::new("Gain (dB)").size(10.0).color(MUTED));
                    ui.label("");
                    ui.label("");
                    ui.end_row();
                    for (i, point) in self.curve_draft.points.iter_mut().enumerate() {
                        ui.add(
                            egui::DragValue::new(&mut point.frequency_hz)
                                .range(10.0..=30_000.0)
                                .speed(1.0),
                        );
                        ui.add(
                            egui::DragValue::new(&mut point.gain_db)
                                .range(-30.0..=30.0)
                                .speed(0.1)
                                .suffix(" dB"),
                        );
                        if ui.small_button("Delete").clicked() {
                            remove = Some(i);
                        }
                        ui.label(
                            RichText::new(plot::fmt_hz(point.frequency_hz))
                                .size(10.0)
                                .color(MUTED),
                        );
                        ui.end_row();
                    }
                });
            if let Some(index) = remove {
                if self.curve_draft.points.len() > 2 {
                    self.curve_draft.points.remove(index);
                } else {
                    self.curve_error = Some("A target needs at least two points.".into());
                }
            }
            if ui.button("Add point").clicked() {
                self.curve_draft.points.push(TargetPoint::new(1000.0, 0.0));
            }
        });

        ui.add_space(8.0);
        card(ui, "Import / export", |ui| {
            ui.horizontal(|ui| {
                if ui
                    .add(accent_button("Choose CSV…"))
                    .on_hover_text("Pick a target curve with the macOS file dialog")
                    .clicked()
                {
                    self.pick_curve_file();
                }
                ui.label(
                    RichText::new("or drag a .csv anywhere onto this window")
                        .size(10.5)
                        .color(MUTED),
                );
            });
            ui.horizontal(|ui| {
                ui.label("CSV path");
                ui.add(
                    egui::TextEdit::singleline(&mut self.import_path)
                        .desired_width(340.0)
                        .hint_text("frequency_hz,gain_db"),
                );
                if ui.button("Import").clicked() {
                    self.import_curve();
                }
            });
            ui.label(
                RichText::new(
                    "An imported curve is saved to the curve library and made the active target \
                     immediately. Export writes the current draft.",
                )
                .size(10.5)
                .color(MUTED),
            );
            ui.horizontal(|ui| {
                ui.label("CSV path");
                ui.add(
                    egui::TextEdit::singleline(&mut self.export_path)
                        .desired_width(340.0)
                        .hint_text("/Users/me/target.csv"),
                );
                if ui.button("Export current").clicked() {
                    self.export_curve();
                }
            });
            ui.label(
                RichText::new(
                    "CSV is the source format. Microphone calibration is a separate file with \
                     the opposite sign convention. Re-importing the same filename updates that \
                     saved curve.",
                )
                .size(11.0)
                .color(MUTED),
            );
        });

        ui.add_space(8.0);
        card(ui, "Saved curves", |ui| {
            if self.saved_curves.is_empty() {
                ui.label(RichText::new("No custom curves saved.").color(MUTED));
            }
            let mut choose = None;
            for saved in &self.saved_curves {
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            self.selected_curve_id.as_deref() == Some(&saved.id),
                            &saved.curve.name,
                        )
                        .clicked()
                    {
                        choose = Some(saved.id.clone());
                    }
                    ui.label(
                        RichText::new(format!(
                            "{} points · {}",
                            saved.curve.points.len(),
                            fmt_date(saved.modified_epoch_s)
                        ))
                        .size(10.0)
                        .color(MUTED),
                    );
                });
            }
            if let Some(id) = choose {
                self.select_saved_curve(&id);
            }
        });
    }
}
