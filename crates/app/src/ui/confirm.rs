use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

/// Operator-facing counts read "1 band" / "4 bands"; never "band(s)".
fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

impl AutoEqApp {
    pub(crate) fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm.clone() else {
            return;
        };
        let mut accept = false;
        let mut cancel = false;
        // A neutral header: this frame carries every confirmation, not just
        // the ones that start a measurement.
        egui::Window::new("Confirm")
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .collapsible(false)
            .resizable(false)
            .default_width(480.0)
            .show(ctx, |ui| match &confirm {
                Confirm::StartMeasurement => {
                    ui.label(
                        RichText::new("Play a test tone and measure?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    checklist(ui, "Console connected", self.identity.is_some());
                    checklist(ui, "Mic is listening", self.input_ready());
                    checklist(ui, "Speaker chosen", self.destination.is_some());
                    checklist(ui, "Speaker EQ read", self.geq_current.is_some());
                    checklist(ui, "Target looks good", self.target.validate().is_ok());
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "The app mutes every other console channel and output, captures a \
                             two-second signal-off floor, then plays the tone for the selected \
                             averaging time. Your mic and this speaker stay live; Stop restores \
                             every mute.",
                        )
                        .size(TYPE_BODY)
                        .color(WARN),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "The mic must be on a WING input. If its level is outside the \
                             healthy window, the app may adjust the reference-mic preamp and \
                             then put it back.",
                        )
                        .size(TYPE_SMALL)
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
                    ui.set_max_width(460.0);
                    ui.label(RichText::new("Tune the room now?").strong().size(17.0));
                    ui.add_space(2.0);
                    hint(ui, "A few minutes. You can stop at any time.");
                    ui.add_space(10.0);
                    checklist(ui, "Console connected", self.identity.is_some());
                    checklist(ui, "Mic is listening", self.rta_live());
                    checklist(ui, "Speaker chosen", self.destination.is_some());
                    checklist(ui, "Speaker EQ read", self.geq_current.is_some());
                    checklist(ui, "Target looks good", self.target.validate().is_ok());
                    ui.add_space(10.0);
                    body_text(
                        ui,
                        &format!(
                            "The speakers play a test tone up to {} times while the app \
                             works out the correction. Your current EQ is backed up first, and \
                             only the speaker you picked is changed.",
                            self.settings.auto_passes.clamp(1, 5)
                        ),
                    );
                    if self.settings.stereo_pair {
                        ui.add_space(6.0);
                        hint(
                            ui,
                            &format!(
                                "This run tunes the {} speaker only.",
                                self.settings.pair_side.label().to_lowercase()
                            ),
                        );
                    }
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "Leave the console alone while it runs. Stop silences the tone \
                             and puts the settings back.",
                        )
                        .size(TYPE_BODY)
                        .color(WARN),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Tune now")).clicked() {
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
                            "The test noise pans the oscillator-fed channel(s) {} hard left, then \
                             hard right, and averages the level and response on each side. Put the \
                             mic at the center seat and keep the room quiet.",
                            self.routed_channels
                                .iter()
                                .map(|c| format!("CH{c}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                        .size(TYPE_BODY)
                        .color(WARN),
                    );
                    ui.add_space(6.0);
                    body_text(
                        ui,
                        "The app points the WING RTA at the measurement input and adjusts the \
                         reference-mic preamp if the level is outside the healthy window; both are \
                         restored afterwards.",
                    );
                    ui.add_space(6.0);
                    hint(
                        ui,
                        "This compares relative level and 100 Hz–10 kHz response at one seat, not \
                         SPL. It assumes each oscillator-fed channel reaches its own speaker, and a \
                         level trim cannot fix an EQ mismatch.",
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
                    body_text(
                        ui,
                        "The applied per-side trim has not changed. Keep the microphone at the \
                         center seat and rerun the same left/right sweep.",
                    );
                    ui.add_space(6.0);
                    hint(
                        ui,
                        "The new result replaces the previous confirmation. The same test noise \
                         plays again, and the WING RTA stays pointed at the measurement input until \
                         the sweep finishes. The baseline preamp gain is restored first if it \
                         changed.",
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
                        RichText::new("Write a per-side level trim?")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(6.0);
                    checklist(ui, "Console connected", self.identity.is_some());
                    checklist(
                        ui,
                        &format!("{} EQ still selected", plan.side.label()),
                        self.speaker_profile(plan.side).fx_slot == Some(plan.slot),
                    );
                    ui.add_space(6.0);
                    // A built-in PIA 560 has no FX slot and no insert; naming
                    // either would describe a signal path that does not exist.
                    let target = crate::eq_target_label(plan.slot);
                    let at = if plan.slot == crate::PIA_SLOT {
                        plan.destination.to_string()
                    } else {
                        format!("{} {}", plan.destination, plan.point)
                    };
                    ui.label(
                        RichText::new(format!(
                            "{} {} by {:.2} dB: {target} on {at} · EQ trim {:+.2} → {:+.2} dB. \
                             Predicted level {:.1} dB; target {:.1} dB.",
                            plan.kind.verb_cap(),
                            plan.side.label().to_lowercase(),
                            plan.delta_db.abs(),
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
                    let current = self
                        .balance_result
                        .as_ref()
                        .map(|result| result.main_balance_db)
                        .filter(|value| value.is_finite());
                    if let Some(current) = current {
                        ui.label(
                            RichText::new(format!(
                                "Where it stands now: Main 1 balance {current:+.1} dB. The new \
                                 value is {balance:+.1} dB."
                            ))
                            .size(11.5)
                            .color(TEXT),
                        );
                        ui.add_space(4.0);
                    }
                    ui.label(
                        RichText::new(format!(
                            "Main 1 balance will be set to {balance:+.1} dB. The app reads the new \
                             value back, but it cannot save an undo for this control. Note the \
                             current value above before you continue. Negative balance is assumed \
                             to attenuate the right side; verify the direction on the console \
                             before relying on it."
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
                    let pia = self.geq_slot == Some(crate::PIA_SLOT);
                    ui.label(
                        RichText::new(if pia {
                            "Write the PIA 560 correction?"
                        } else {
                            "Write the GEQ to the console?"
                        })
                        .strong()
                        .size(15.0),
                    );
                    ui.add_space(6.0);
                    if let Some(p) = p {
                        // The built-in EQ has no insert, so naming an insert
                        // point there would describe a signal path that does
                        // not exist.
                        let through = match (self.destination, pia) {
                            (Some(dest), true) => format!("{dest}'s built-in PIA 560 EQ"),
                            (Some(dest), false) => format!("{dest} {}", self.insert_point),
                            (None, _) => "the selected EQ".into(),
                        };
                        ui.label(
                            RichText::new(format!(
                                "{} band{} will change through {through}.",
                                p.bands_changed,
                                plural(p.bands_changed),
                            ))
                            .size(12.0)
                            .color(TEXT),
                        );
                        for warning in &p.warnings {
                            ui.label(RichText::new(format!("⚠ {warning}")).size(11.0).color(WARN));
                        }
                        // When a warning already names the limit, repeating the
                        // largest cut or boost underneath it just reads twice.
                        if !p.warnings.iter().any(|w| w.contains("limit was reached")) {
                            ui.label(
                                RichText::new(format!(
                                    "Maximum boost {:+.2} dB, maximum cut {:+.2} dB.",
                                    p.max_boost_used_db, p.max_cut_used_db
                                ))
                                .size(11.0)
                                .color(MUTED),
                            );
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
                    ui.label(
                        RichText::new(if *slot == crate::PIA_SLOT {
                            "Restore the PIA 560 EQ?"
                        } else {
                            "Restore this GEQ?"
                        })
                        .strong()
                        .size(15.0),
                    );
                    ui.add_space(6.0);
                    // The snapshot's note identifies what is being restored, so
                    // it sits above the console detail and at secondary weight.
                    ui.label(RichText::new(note).size(TYPE_SMALL).color(MUTED));
                    ui.add_space(6.0);
                    let non_flat = state
                        .gains_db
                        .iter()
                        .filter(|g| g.abs() > 0.125)
                        .count();
                    let via = if *slot == crate::PIA_SLOT {
                        format!("{destination} built-in EQ")
                    } else {
                        format!("{destination} {point}")
                    };
                    ui.label(
                        RichText::new(format!(
                            "{} via {via}\n{} · {non_flat} non-flat band{} · trim {:+.2} dB",
                            crate::eq_target_label(*slot),
                            state.kind.label(),
                            plural(non_flat),
                            state.trim_db
                        ))
                        .size(12.0)
                        .color(TEXT),
                    );
                    ui.add_space(6.0);
                    hint(
                        ui,
                        "The restore re-reads the EQ, writes the snapshot's bands and output \
                         trim, and verifies both.",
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
                        if ui.add(danger_button("Delete")).clicked() {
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
