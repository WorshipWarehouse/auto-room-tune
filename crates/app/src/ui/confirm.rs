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
                             input. If the input is outside the healthy window, the app may adjust \
                             the WING reference-mic preamp in 3 dB verified steps; the previous gain \
                             is restored if the measurement fails or is stopped.",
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
                        RichText::new("Run the tonal tune automatically?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    checklist(ui, "WING connected", self.identity.is_some());
                    checklist(ui, "WING RTA streaming", self.rta_live());
                    checklist(ui, "Destination selected", self.destination.is_some());
                    checklist(ui, "31-band GEQ read", self.geq_current.is_some());
                    checklist(ui, "Goal valid", self.target.validate().is_ok());
                    ui.add_space(8.0);
                    if self.settings.stereo_pair {
                        ui.label(
                            RichText::new(
                                "Make sure only the selected speaker is audible — use solo or \
                                 mute the other speaker on the WING.",
                            )
                            .size(10.5)
                            .color(MUTED),
                        );
                    }
                    ui.label(
                        RichText::new(format!(
                            "The app will take over the WING input gain, oscillator level and RTA \
                             source, then run up to {} measure → correct → verify passes toward \
                             {}{}. Each GEQ write is snapshotted and verified. The oscillator is \
                             muted and the RTA settings are restored when it finishes.",
                            self.settings.auto_passes.clamp(1, 5),
                            self.goal_label(),
                            if self.settings.stereo_pair {
                                format!(
                                    " on the {} speaker",
                                    self.settings.pair_side.label().to_lowercase()
                                )
                            } else {
                                String::new()
                            }
                        ))
                        .size(11.5)
                        .color(WARN),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Stay with the console while the run is active; there is no \
                             console-side dead-man switch yet. macOS will notify you when the run \
                             finishes. Stop at any time from Start or Measure: the test noise stops \
                             immediately, and a GEQ write in progress is verified before the RTA and \
                             preamp are restored.",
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
                        RichText::new("Measure both sides at the center seat?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "The test noise will play while the app pans the oscillator-fed channel(s) \
                             {} hard left, then hard right. It averages the microphone level and \
                             frequency response on each side, then restores the original pans. Put the \
                             mic at the center listening seat and keep the room quiet.",
                            self.routed_channels
                                .iter()
                                .map(|c| format!("CH{c}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                        .size(11.5)
                        .color(WARN),
                    );
                    ui.label(
                        RichText::new(
                            "The WING RTA is temporarily pointed at the measurement input for the \
                             sweep; its previous configuration is restored with the pans.",
                        )
                        .size(10.5)
                        .color(MUTED),
                    );
                    ui.label(
                        RichText::new(
                            "If both sides are outside the healthy input window, the app may adjust \
                             the WING reference-mic preamp gain in verified steps (test noise is \
                             muted while each change is written). A \
                             confirmation reuses the baseline gain so the level comparison stays \
                             valid.",
                        )
                        .size(10.5)
                        .color(MUTED),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(if self.settings.stereo_pair {
                            "This compares relative level and 100 Hz–10 kHz response at one seat; it \
                             is not an SPL calibration. It assumes the oscillator-fed channels reach \
                             the left and right speakers separately. In the speaker-pair workflow it \
                             proposes one per-side GEQ trim, then reruns this sweep to confirm. A \
                             level trim cannot correct an EQ mismatch."
                        } else {
                            "This compares relative level and 100 Hz–10 kHz response at one seat; it \
                             is not an SPL calibration. It assumes the oscillator-fed channels reach \
                             the left and right speakers separately. A level trim cannot correct an EQ \
                             mismatch."
                        })
                        .size(11.0)
                        .color(MUTED),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(accent_button(if self.settings.stereo_pair {
                                "Measure both sides"
                            } else {
                                "Measure left/right match"
                            }))
                            .clicked()
                        {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::RetryConfirmation => {
                    ui.label(
                        RichText::new("Retry the confirmation sweep?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "The applied per-side trim has not changed. Keep the microphone at the \
                             center seat and rerun the same left/right sweep. The new result replaces \
                             the previous confirmation. The same test noise will play, and the WING \
                             RTA is temporarily repointed at the measurement input until the sweep \
                             finishes. The baseline preamp gain is restored first if it changed.",
                        )
                        .size(11.5)
                        .color(TEXT),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Run confirmation")).clicked() {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::PairTrim(plan) => {
                    ui.label(
                        RichText::new("Write a per-side GEQ trim?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    checklist(ui, "WING connected", self.identity.is_some());
                    checklist(
                        ui,
                        &format!("{} GEQ still selected", plan.side.label()),
                        self.speaker_profile(plan.side).fx_slot == Some(plan.slot),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "{} {} by {:.2} dB: FX{} on {} {} · GEQ trim {:+.2} → {:+.2} dB. \
                             Predicted level {:.1} dB; target {:.1} dB.",
                            plan.kind.verb_cap(),
                            plan.side.label().to_lowercase(),
                            plan.delta_db.abs(),
                            plan.slot,
                            plan.destination,
                            plan.point,
                            plan.current_trim_db,
                            plan.new_trim_db,
                            plan.predicted_level_db,
                            plan.target_level_db
                        ))
                        .size(11.5)
                        .color(TEXT),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "A full GEQ snapshot is saved before the write. Only the output trim \
                             changes; every band and the GEQ type are re-read and verified. The \
                             center match will still need a confirmation sweep.",
                        )
                        .size(11.0)
                        .color(WARN),
                    );
                    if plan.kind == TrimMatchKind::RaiseQuieter {
                        ui.label(
                            RichText::new(
                                "This alternative raises the quieter side. Check the system has \
                                 headroom before adding gain; lowering the louder side is safer.",
                            )
                            .size(10.5)
                            .color(WARN),
                        );
                    }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Write trim")).clicked() {
                            accept = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                Confirm::MainBalance(balance) => {
                    ui.label(
                        RichText::new("Adjust the main balance trim?")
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
                        RichText::new(if self.geq_slot == Some(crate::PIA_SLOT) {
                            "Write the PIA 560 correction?"
                        } else {
                            "Write the GEQ to the console?"
                        })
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
                            format!(
                                "A complete snapshot is saved before the first write. All {} bands \
                                 and trim are verified after writing; if verification fails, the \
                                 bands written by this operation are restored.",
                                if self
                                    .proposal
                                    .as_ref()
                                    .map(|p| p.proposed.kind == geq::GeqType::Pia560)
                                    .unwrap_or(false)
                                {
                                    10
                                } else {
                                    31
                                }
                            ),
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
                            "{note}\n{} via {destination} {point}\n{} · {} non-flat band(s) · trim \
                             {:+.2} dB",
                            if *slot == crate::PIA_SLOT {
                                "built-in PIA 560".to_string()
                            } else {
                                format!("FX{slot}")
                            },
                            state.kind.label(),
                            state.gains_db.iter().filter(|g| g.abs() > 0.125).count(),
                            state.trim_db
                        ))
                        .size(12.0)
                        .color(TEXT),
                    );
                    ui.label(
                        RichText::new(
                            "The restore re-reads the slot, writes the snapshot's bands and output \
                             trim, and verifies both.",
                        )
                        .size(10.5)
                        .color(MUTED),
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
                Confirm::RetryConfirmation => self.retry_match_confirmation(),
                Confirm::PairTrim(plan) => self.begin_pair_trim(plan),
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
