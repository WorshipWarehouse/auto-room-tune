use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn ui_history(&mut self, ui: &mut egui::Ui) {
        page_header(
            ui,
            Some("Saved on this Mac"),
            "History",
            "Every tune keeps its measurement, the correction and a backup of the EQ from \
             before. That is what makes an undo possible.",
        );

        if self.last_receipt.is_none()
            && self.measurements.is_empty()
            && self.snapshots.is_empty()
            && self.results.is_empty()
        {
            highlight_card(ui, |ui| {
                ui.label(
                    RichText::new("NO SESSIONS YET")
                        .size(9.0)
                        .strong()
                        .color(MUTED),
                );
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Your tuning history starts with the first room")
                        .size(20.0)
                        .strong()
                        .color(TEXT),
                );
                ui.label(
                    RichText::new(
                        "Each automatic tune saves its measurement, the correction it applied, \
                         and a snapshot of the GEQ from before the write. That is what makes a \
                         later undo or a comparison possible.",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
                ui.add_space(10.0);
                if ui.add(accent_button("Start tuning")).clicked() {
                    self.tab = Tab::Start;
                }
            });
            return;
        }

        if let Some(receipt) = self.last_receipt.clone() {
            highlight_card(ui, |ui| {
                ui.label(RichText::new("LAST WRITE").size(9.5).strong().color(OK));
                ui.label(
                    RichText::new(format!(
                        "{} via {} {} · {} band(s) changed · undo available",
                        if receipt.slot == crate::PIA_SLOT {
                            "PIA 560".to_string()
                        } else {
                            format!("FX{}", receipt.slot)
                        },
                        receipt.destination,
                        receipt.point,
                        receipt.bands_written.len()
                    ))
                    .size(11.0)
                    .color(TEXT),
                );
                ui.add_space(4.0);
                if ui.small_button("Undo last write").clicked() {
                    self.confirm = Some(Confirm::Restore {
                        slot: receipt.slot,
                        state: receipt.before.clone(),
                        destination: receipt.destination,
                        point: receipt.point,
                        note: "Undo the last GEQ write".into(),
                    });
                }
            });
            ui.add_space(8.0);
        }

        card(ui, "Measurements", |ui| {
            if self.measurements.is_empty() {
                ui.label(
                    RichText::new("No saved measurements yet. A tonal tune will appear here.")
                        .size(11.0)
                        .color(MUTED),
                );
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
                        self.tab = Tab::Tune;
                    }
                });
            }
        });

        ui.add_space(8.0);
        card(ui, "GEQ snapshots", |ui| {
            if self.snapshots.is_empty() {
                ui.label(
                    RichText::new(
                        "No snapshots yet. One is saved automatically before every write.",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
            }
            for snapshot in self.snapshots.clone() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {} · {}",
                            fmt_date(snapshot.created_epoch_s),
                            if snapshot.slot == crate::PIA_SLOT {
                                "PIA 560".to_string()
                            } else {
                                format!("FX{}", snapshot.slot)
                            },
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
        card(ui, "Corrections", |ui| {
            if self.results.is_empty() {
                ui.label(
                    RichText::new(
                        "No corrections yet. The automatic tune will list each pass here.",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
            }
            for record in self.results.clone() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {} · RMS {:.2} → {:.2} dB · {}",
                            fmt_date(record.created_epoch_s),
                            friendly_curve_name(&record.target_name),
                            if record.slot == crate::PIA_SLOT {
                                "PIA 560".to_string()
                            } else {
                                format!("FX{}", record.slot)
                            },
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
