use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm.clone() else {
            return;
        };
        let mut accept = false;
        let mut cancel = false;
        egui::Window::new("Confirm console action")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .default_width(480.0)
            .show(ctx, |ui| match &confirm {
                Confirm::StartMeasurement => {
                    ui.label(
                        RichText::new("Generate test noise and measure?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    checklist(ui, "WING connected", self.identity.is_some());
                    checklist(ui, "WING USB input running", self.audio_status.running);
                    checklist(ui, "Destination selected", self.destination.is_some());
                    checklist(ui, "31-band GEQ read", self.geq_current.is_some());
                    checklist(ui, "Goal valid", self.target.validate().is_ok());
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "The WING oscillator will be unmuted and the PA will produce noise for \
                             the selected averaging time. The button below is the confirmation. \
                             Stop Measurement mutes the oscillator immediately.",
                        )
                        .size(11.0)
                        .color(WARN),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "The app verifies that the destination insert points at the selected \
                             GEQ and that the oscillator feeds a console channel. The measurement \
                             mic must be connected to a WING input and carried by the WING USB \
                             input.",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Start noise + measure")).clicked() {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::AutoTune => {
                    ui.label(
                        RichText::new("Run the room tune automatically?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    checklist(ui, "WING connected", self.identity.is_some());
                    checklist(ui, "WING RTA streaming", self.rta_frame.is_some());
                    checklist(ui, "Destination selected", self.destination.is_some());
                    checklist(ui, "31-band GEQ read", self.geq_current.is_some());
                    checklist(ui, "Goal valid", self.target.validate().is_ok());
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "The app will take over the WING input gain, oscillator level and RTA \
                             source, then run up to {} measure → correct → verify passes toward \
                             {}. Each GEQ write is snapshotted and verified. The oscillator is \
                             muted and the RTA settings are restored when it finishes.",
                            self.settings.auto_passes.clamp(1, 5),
                            self.goal_label()
                        ))
                        .size(11.5)
                        .color(WARN),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "You can leave the room. When the run is complete, macOS will show a \
                             notification. Stop the run at any time from Start or Measure; the \
                             test noise stops immediately.",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Start automatic tune")).clicked() {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::Balance => {
                    ui.label(
                        RichText::new("Check left/right speaker balance?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "The test noise will play while the app pans the oscillator-fed channel(s) \
                             {} hard left, then hard right. It averages the microphone level on each \
                             side and restores the original pans. Keep the room quiet and the mic in \
                             one fixed position.",
                            self.routed_channels
                                .iter()
                                .map(|c| format!("CH{c}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                        .size(11.5)
                        .color(WARN),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "This is a measurement of relative level at the microphone, not an SPL \
                             calibration. It assumes the oscillator-fed channels reach the left and \
                             right speakers separately.",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Start balance check")).clicked() {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::MainBalance(balance) => {
                    ui.label(
                        RichText::new("Adjust the WING main balance?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "Main 1 balance will be set to {balance:+.1} dB. This is a console \
                             write. Negative balance is assumed to attenuate the right side; verify \
                             the direction on the console before relying on it."
                        ))
                        .size(11.5)
                        .color(WARN),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Set main balance")).clicked() {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::StartOscillator => {
                    ui.label(RichText::new("Start test noise?").strong().size(15.0));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "OSC {} will be set to {} at {:.0} dB and unmuted. This is audible.",
                            self.settings.oscillator_index,
                            self.settings.oscillator_mode,
                            self.settings.oscillator_level_db
                        ))
                        .size(12.0)
                        .color(TEXT),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Unmute oscillator")).clicked() {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::ApplyEq => {
                    let p = self.proposal.as_ref();
                    ui.label(
                        RichText::new("Write the GEQ to the console?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    if let Some(p) = p {
                        ui.label(
                            RichText::new(format!(
                                "{} band(s) will change through {} {}. Maximum boost {:+.2} dB, \
                                 maximum cut {:+.2} dB.",
                                p.bands_changed,
                                self.destination
                                    .map(|d| d.to_string())
                                    .unwrap_or_else(|| "destination".into()),
                                self.insert_point,
                                p.max_boost_used_db,
                                p.max_cut_used_db
                            ))
                            .size(12.0)
                            .color(TEXT),
                        );
                        for warning in &p.warnings {
                            ui.label(RichText::new(format!("⚠ {warning}")).size(11.0).color(WARN));
                        }
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "A complete snapshot is saved before the first write. All 31 bands \
                             and trim are verified after writing; if verification fails, the \
                             bands written by this operation are restored.",
                        )
                        .size(11.0)
                        .color(MUTED),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let enabled = self.proposal.is_some() && !self.awaiting_apply;
                        if ui
                            .add_enabled(enabled, accent_button("Apply and verify"))
                            .clicked()
                        {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::Restore {
                    slot,
                    state,
                    destination,
                    point,
                    note,
                } => {
                    ui.label(RichText::new("Restore this GEQ?").strong().size(15.0));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "{note}\nFX{slot} via {destination} {point}\n{} · {} non-flat band(s)",
                            state.kind.label(),
                            state.gains_db.iter().filter(|g| g.abs() > 0.125).count()
                        ))
                        .size(12.0)
                        .color(TEXT),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Restore and verify")).clicked() {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::DeleteSnapshot(id) => {
                    ui.label(RichText::new("Delete this snapshot?").strong().size(15.0));
                    ui.label(
                        RichText::new(format!("{id}\nThis removes the local snapshot file."))
                            .size(12.0)
                            .color(TEXT),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new("Delete").fill(DANGER)).clicked() {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
            });

        if cancel {
            self.confirm = None;
        } else if accept {
            self.confirm = None;
            match confirm {
                Confirm::StartMeasurement => self.begin_measurement(),
                Confirm::AutoTune => self.begin_auto_tune(),
                Confirm::Balance => self.begin_balance_check(),
                Confirm::MainBalance(balance) => {
                    self.ensure_writes();
                    self.wing.send(WingCommand::SetMainBalance(balance));
                    self.ok(format!(
                        "Setting the WING main balance to {balance:+.1} dB…"
                    ));
                }
                Confirm::StartOscillator => self.begin_test_oscillator(),
                Confirm::ApplyEq => self.begin_apply(),
                Confirm::Restore {
                    slot,
                    state,
                    destination,
                    point,
                    ..
                } => self.begin_restore(slot, state, destination, point),
                Confirm::DeleteSnapshot(id) => {
                    if let Some(storage) = &self.storage {
                        match storage.delete_snapshot(&id) {
                            Ok(()) => {
                                self.reload_library();
                                self.ok("Snapshot deleted.");
                            }
                            Err(e) => self.error(format!("Could not delete the snapshot: {e}")),
                        }
                    }
                }
            }
        }
    }
}
