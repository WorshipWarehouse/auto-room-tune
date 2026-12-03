use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn ui_results(&mut self, ui: &mut egui::Ui) {
        page_title(
            ui,
            "Results",
            "Measurements, verified GEQ snapshots and AutoEQ history, stored locally.",
        );

        if let Some(receipt) = &self.last_receipt {
            card(ui, "Last verified write", |ui| {
                ui.label(
                    RichText::new(format!(
                        "FX{} via {} {} · {} band(s) changed · restored snapshot available",
                        receipt.slot,
                        receipt.destination,
                        receipt.point,
                        receipt.bands_written.len()
                    ))
                    .size(11.0)
                    .color(TEXT),
                );
                ui.horizontal(|ui| {
                    if ui.button("Undo last write").clicked() {
                        self.confirm = Some(Confirm::Restore {
                            slot: receipt.slot,
                            state: receipt.before.clone(),
                            destination: receipt.destination,
                            point: receipt.point,
                            note: "Undo the last GEQ write".into(),
                        });
                    }
                });
            });
            ui.add_space(8.0);
        }

        card(ui, "Measurements", |ui| {
            if self.measurements.is_empty() {
                ui.label(RichText::new("No saved measurements.").color(MUTED));
            }
            for record in self.measurements.clone() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {:.1} s · {}",
                            fmt_date(record.created_epoch_s),
                            record.label,
                            record.measurement.duration_s,
                            if record.measurement.usable(false) {
                                "usable"
                            } else {
                                "rejected"
                            }
                        ))
                        .size(11.0)
                        .color(TEXT),
                    );
                    if ui.small_button("Review").clicked() {
                        // Loopback acceptance is per-measurement, not sticky
                        // across history entries.
                        self.allow_loopback = false;
                        self.measurement_usable = record.measurement.usable(false);
                        self.measurement = Some(record.measurement.clone());
                        self.measurement_geq = record.geq.clone();
                        self.measurement_binding = MeasurementBinding::from_saved(
                            record.slot,
                            record.destination,
                            record.point,
                        );
                        self.measurement_id = Some(record.id.clone());
                        self.proposal = None;
                        if let Some(target) = record.target {
                            self.target = target;
                        }
                        self.tab = Tab::AutoEq;
                    }
                });
            }
        });

        ui.add_space(8.0);
        card(ui, "GEQ snapshots", |ui| {
            if self.snapshots.is_empty() {
                ui.label(RichText::new("No snapshots yet.").color(MUTED));
            }
            for snapshot in self.snapshots.clone() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} · FX{} · {} · {}",
                            fmt_date(snapshot.created_epoch_s),
                            snapshot.slot,
                            snapshot.state.kind.label(),
                            snapshot.note
                        ))
                        .size(11.0)
                        .color(TEXT),
                    );
                    if ui.small_button("Restore").clicked() {
                        if let Some(dest) = snapshot.destination.or(self.destination) {
                            self.confirm = Some(Confirm::Restore {
                                slot: snapshot.slot,
                                state: snapshot.state.clone(),
                                destination: dest,
                                point: snapshot.point.unwrap_or(self.insert_point),
                                note: format!("Restore snapshot {}", snapshot.id),
                            });
                        } else {
                            self.error("Select the destination for this snapshot first.");
                        }
                    }
                    if ui.small_button("Delete").clicked() {
                        self.confirm = Some(Confirm::DeleteSnapshot(snapshot.id.clone()));
                    }
                });
            }
        });

        ui.add_space(8.0);
        card(ui, "AutoEQ history", |ui| {
            if self.results.is_empty() {
                ui.label(RichText::new("No corrections generated yet.").color(MUTED));
            }
            for record in self.results.clone() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · FX{} · RMS {:.2} → {:.2} dB · {}",
                            fmt_date(record.created_epoch_s),
                            record.target_name,
                            record.slot,
                            record.rms_before_db,
                            record.rms_after_db,
                            if record.applied {
                                "applied"
                            } else {
                                "proposal"
                            }
                        ))
                        .size(11.0)
                        .color(if record.applied { OK } else { MUTED }),
                    );
                });
            }
        });
    }
}
