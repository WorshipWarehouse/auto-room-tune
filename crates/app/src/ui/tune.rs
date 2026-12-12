use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn ui_tune(&mut self, ui: &mut egui::Ui) {
        page_header(
            ui,
            Some("Step 3 of 3"),
            "Fix the sound",
            "Here is exactly what the app wants to change. Nothing is written until you say \
             yes, and you can undo it afterwards.",
        );

        ui.add_space(12.0);

        let Some(measurement) = self.measurement.clone() else {
            highlight_card(ui, |ui| {
                ui.label(
                    RichText::new("NOTHING TO REVIEW YET")
                        .size(9.0)
                        .strong()
                        .color(WARN),
                );
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Nothing to fix yet")
                        .size(TYPE_TITLE)
                        .strong()
                        .color(TEXT),
                );
                ui.add_space(4.0);
                body_text(
                    ui,
                    "Tune the room first. The app needs one measurement before it can work out \
                     a correction, and this page then shows exactly what changed.",
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if self.can_auto_tune() {
                        if ui.add(accent_button("Start tuning")).clicked() {
                            self.confirm = Some(Confirm::AutoTune);
                        }
                    } else if ui.add(accent_button("Finish setup")).clicked() {
                        self.setup_step = self.next_setup_step();
                        self.tab = Tab::Setup;
                    }
                    if ui.add(secondary_button("Back to the start")).clicked() {
                        self.tab = Tab::Start;
                    }
                });
                if !self.wants_rta() {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(
                                "Automatic tune needs the WING network RTA. USB audio is only \
                                 for a manual measurement.",
                            )
                            .size(10.0)
                            .color(WARN),
                        );
                        if ui.add(secondary_button("Use wireless RTA")).clicked() {
                            self.use_wireless_rta();
                        }
                    });
                }
            });
            return;
        };

        if self.last_receipt.is_some() {
            highlight_card(ui, |ui| {
                ui.label(
                    RichText::new("● APPLIED & VERIFIED")
                        .size(9.0)
                        .strong()
                        .color(OK),
                );
                ui.add_space(2.0);
                ui.label(
                    RichText::new("The tonal correction is live")
                        .size(20.0)
                        .strong()
                        .color(TEXT),
                );
                ui.label(
                    RichText::new(
                        "Every band was read back from the WING after the write. Measure again \
                         from the same seat to confirm the result with fresh pink noise.",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(accent_button("Measure again")).clicked() {
                        self.tab = Tab::Measure;
                    }
                    if ui
                        .add_enabled(
                            self.can_auto_tune(),
                            secondary_button("Run automatic tune again"),
                        )
                        .clicked()
                    {
                        self.confirm = Some(Confirm::AutoTune);
                    }
                    if !self.can_auto_tune() {
                        ui.label(
                            RichText::new("Finish setup or reconnect the WING to run again.")
                                .size(9.5)
                                .color(MUTED),
                        );
                    }
                });
                if !self.wants_rta() {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(
                                "Automatic tune needs the WING network RTA; switch back in \
                                 Connect.",
                            )
                            .size(9.5)
                            .color(WARN),
                        );
                        if ui.add(secondary_button("Use wireless RTA")).clicked() {
                            self.use_wireless_rta();
                        }
                    });
                }
            });
            ui.add_space(10.0);
        }

        let goal = self.goal_label();
        let measured: Vec<(f64, f64)> = measurement
            .response
            .points
            .iter()
            .map(|p| (p.frequency_hz, p.gain_db))
            .collect();
        let target_points = sample_curve(&self.target, 260);
        let prediction: Vec<(f64, f64)> = self
            .proposal
            .as_ref()
            .map(|p| {
                p.prediction
                    .iter()
                    .map(|p| (p.frequency_hz, p.gain_db))
                    .collect()
            })
            .unwrap_or_default();
        // Solid = measured. Dashed = goal. Dotted = model prediction. The
        // line style carries the same meaning as the colour, so the three
        // curves stay distinguishable without relying on colour alone.
        let mut series = vec![
            plot::Series::line(&measured, MEASURED_COLOR, "measured"),
            plot::Series::dashed(&target_points, TARGET_COLOR, "goal"),
        ];
        if !prediction.is_empty() {
            series.push(plot::Series::dotted(
                &prediction,
                PREDICTED_COLOR,
                "predicted (model)",
            ));
        }
        plot::response_plot(
            ui,
            340.0,
            &series,
            0.0,
            0.0,
            &format!("Measured magnitude response vs {goal} (dB, normalised)"),
        );

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if self.measurement_usable {
                ui.label(RichText::new("Quality checks passed").color(OK).size(11.0));
            } else {
                ui.label(
                    RichText::new("Quality checks failed")
                        .color(DANGER)
                        .size(11.0),
                );
            }
            ui.separator();
            ui.label(
                RichText::new(format!(
                    "{:.1} s · {:.0} dBFS{} · stability {:.2} dB",
                    measurement.duration_s,
                    measurement.quality.level_dbfs,
                    weighted_level_suffix(&measurement.quality),
                    measurement.quality.stability_db
                ))
                .size(11.0)
                .color(MUTED),
            );
            if measurement.quality.position_count > 1 {
                ui.separator();
                ui.label(
                    RichText::new(format!(
                        "{} positions · RMS spatial spread {:.2} dB",
                        measurement.quality.position_count, measurement.quality.spatial_spread_db
                    ))
                    .size(11.0)
                    .color(ACCENT),
                );
            }
        });
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Goal: {goal}"))
                    .size(11.0)
                    .color(MUTED),
            );
            if ui
                .add_enabled(
                    !self.run_active(),
                    egui::Button::new("Edit target…").small(),
                )
                .clicked()
            {
                self.target_editor_open = true;
            }
        });

        let loopback_flagged = measurement
            .quality
            .issues
            .iter()
            .any(|issue| matches!(issue, QualityIssue::PossibleElectricalLoopback));
        if !measurement.quality.issues.is_empty() {
            ui.add_space(4.0);
            for issue in &measurement.quality.issues {
                ui.label(
                    RichText::new(format!("• {}", issue.message()))
                        .size(11.0)
                        .color(if issue.blocking() { DANGER } else { WARN }),
                );
            }
        }
        if loopback_flagged {
            ui.add_space(4.0);
            if ui
                .checkbox(
                    &mut self.allow_loopback,
                    "Accept the loopback warning for this measurement (intentional loopback only)",
                )
                .changed()
            {
                self.measurement_usable = measurement.usable(self.allow_loopback);
            }
            if self.allow_loopback {
                ui.label(
                    RichText::new(
                        "Loopback protection is overridden. This response cannot be treated as \
                         evidence of acoustic performance.",
                    )
                    .size(10.5)
                    .color(WARN),
                );
            }
        }

        ui.add_space(8.0);
        let proposal = self.proposal.clone();
        card(ui, "Correction", |ui| {
            if let Some(proposal) = &proposal {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} bands changed", proposal.bands_changed))
                            .size(13.0)
                            .strong()
                            .color(TEXT),
                    );
                    ui.label(
                        RichText::new(format!(
                            "RMS {:.2} → {:.2} dB ({:+.2})",
                            proposal.rms_error_before_db,
                            proposal.rms_error_after_db,
                            proposal.improvement_db()
                        ))
                        .size(11.0)
                        .color(if proposal.improvement_db() > 0.0 {
                            OK
                        } else {
                            WARN
                        }),
                    );
                });
                for warning in &proposal.warnings {
                    ui.label(RichText::new(format!("⚠ {warning}")).size(11.0).color(WARN));
                }
                ui.add_space(8.0);
                let current = self.geq_current.clone().unwrap_or_default();
                geq_strip(ui, &current, &proposal.proposed);
                ui.add_space(6.0);
                egui::CollapsingHeader::new(format!("Band changes ({})", proposal.bands_changed))
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::Grid::new("geq_changes")
                            .num_columns(4)
                            .striped(true)
                            .spacing([22.0, 4.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("Band").size(10.0).color(MUTED));
                                ui.label(RichText::new("Current").size(10.0).color(MUTED));
                                ui.label(RichText::new("Proposed").size(10.0).color(MUTED));
                                ui.label(RichText::new("Δ").size(10.0).color(MUTED));
                                ui.end_row();
                                for &i in current.kind.band_indices() {
                                    let delta = proposal.delta_db[i];
                                    if delta.abs() < 0.125 {
                                        continue;
                                    }
                                    ui.label(band_label(i));
                                    ui.label(format!("{:+.2}", current.gains_db[i]));
                                    ui.label(format!("{:+.2}", proposal.proposed.gains_db[i]));
                                    ui.label(
                                        RichText::new(format!("{delta:+.2}"))
                                            .color(if delta > 0.0 { WARN } else { TARGET_COLOR }),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ready = self.destination.is_some()
                        && self.geq_slot.is_some()
                        && proposal.bands_changed > 0
                        && !self.awaiting_apply
                        && !self.auto_active();
                    if action_button(ui, ready, "Save snapshot + apply").clicked() {
                        self.confirm = Some(Confirm::ApplyEq);
                    }
                    if let Some(receipt) = self.last_receipt.clone() {
                        if ui.button("Undo last write").clicked() {
                            self.confirm = Some(Confirm::Restore {
                                slot: receipt.slot,
                                state: receipt.before.clone(),
                                destination: receipt.destination,
                                point: receipt.point,
                                note: "Undo the last GEQ write".into(),
                            });
                        }
                    }
                    if ui.button("Measure again").clicked() {
                        self.tab = Tab::Measure;
                    }
                });
                ui.label(
                    RichText::new(
                        "A full snapshot is saved before writing and every band is verified after. \
                         Measure again and repeat until the room matches the goal.",
                    )
                    .size(10.0)
                    .color(MUTED),
                );
            } else {
                ui.horizontal(|ui| {
                    if action_button(
                        ui,
                        self.measurement_usable && !self.auto_active(),
                        "Generate correction",
                    )
                    .clicked()
                    {
                        self.generate_proposal();
                    }
                    ui.label(
                        RichText::new(format!(
                            "Builds all {} bands from this measurement toward {goal}.",
                            self.correction_band_count()
                        ))
                        .size(11.0)
                        .color(MUTED),
                    );
                });
                if !self.measurement_usable {
                    ui.label(
                        RichText::new(
                            "Correction generation is blocked until the quality issues are resolved.",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                }
            }
        });

        ui.add_space(8.0);
        egui::CollapsingHeader::new("Measurement details")
            .default_open(false)
            .show(ui, |ui| {
                quality_table(ui, &measurement.quality);
            });

        ui.add_space(6.0);
        egui::CollapsingHeader::new("Correction settings")
            .default_open(false)
            .show(ui, |ui| {
                let opt = &mut self.settings.optimization;
                egui::Grid::new("optimisation_grid")
                    .num_columns(4)
                    .spacing([18.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Max boost");
                        ui.add(
                            egui::DragValue::new(&mut opt.max_boost_db)
                                .range(0.0..=15.0)
                                .suffix(" dB"),
                        );
                        ui.label("Max cut");
                        ui.add(
                            egui::DragValue::new(&mut opt.max_cut_db)
                                .range(-15.0..=0.0)
                                .suffix(" dB"),
                        );
                        ui.end_row();
                        ui.label("Change / pass");
                        ui.add(
                            egui::DragValue::new(&mut opt.max_change_per_pass_db)
                                .range(0.25..=15.0)
                                .suffix(" dB"),
                        );
                        ui.label("Adjacent limit");
                        ui.add(
                            egui::DragValue::new(&mut opt.max_adjacent_delta_db)
                                .range(0.5..=12.0)
                                .suffix(" dB"),
                        );
                        ui.end_row();
                        ui.label("Smoothing");
                        ui.add(
                            egui::DragValue::new(&mut opt.smoothing_octaves)
                                .range(0.02..=1.0)
                                .speed(0.01)
                                .suffix(" oct"),
                        );
                        ui.label("Null threshold");
                        ui.add(
                            egui::DragValue::new(&mut opt.null_threshold_db)
                                .range(6.0..=30.0)
                                .suffix(" dB"),
                        );
                        ui.end_row();
                        ui.label("Range low");
                        ui.add(
                            egui::DragValue::new(&mut opt.freq_min)
                                .range(20.0..=200.0)
                                .suffix(" Hz"),
                        );
                        ui.label("Range high");
                        ui.add(
                            egui::DragValue::new(&mut opt.freq_max)
                                .range(5_000.0..=20_000.0)
                                .suffix(" Hz"),
                        );
                        ui.end_row();
                    });
                ui.label(
                    RichText::new(
                        "Defaults: the console's whole band range — +15 dB boost, −15 dB cut, \
                         15 dB per pass — with 1/6-octave smoothing. The PIA 560 clamps to its \
                         own ±12 dB. Deep nulls are detected and never boosted.",
                    )
                    .size(10.0)
                    .color(MUTED),
                );
                if let Some(proposal) = &proposal {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "Max boost used {:+.2} dB · max cut used {:+.2} dB · blocked null \
                             bands: {}",
                            proposal.max_boost_used_db,
                            proposal.max_cut_used_db,
                            if proposal.blocked_bands.is_empty() {
                                "none".into()
                            } else {
                                proposal
                                    .blocked_bands
                                    .iter()
                                    .map(|&i| band_label(i))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            }
                        ))
                        .size(11.0)
                        .color(TEXT),
                    );
                    ui.label(
                        RichText::new(if proposal.needs_second_pass {
                            "A second pass can continue correcting bands that reached the per-pass \
                             limit."
                        } else {
                            "No band hit the per-pass movement limit."
                        })
                        .size(11.0)
                        .color(MUTED),
                    );
                }
            });
    }
}
