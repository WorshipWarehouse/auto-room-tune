use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;
use std::time::Duration;
use storage::MeasurementSource;

impl AutoEqApp {
    pub(crate) fn ui_measure(&mut self, ui: &mut egui::Ui) {
        page_header(
            ui,
            "Step 2 · listen to the room",
            "Measure & tune",
            if self.wants_rta() {
                "The WING plays pink noise and streams its RTA to this Mac over the network. No USB cable. Stay with the console while a write is in progress; there is no console-side dead-man switch yet."
            } else {
                "The WING plays pink noise while its USB microphone input captures the room."
            },
        );

        if let Some(tab) = workflow_rail(
            ui,
            Some(Tab::Measure),
            self.identity.is_some(),
            self.measurement_usable,
            self.last_receipt.is_some(),
        ) {
            self.tab = tab;
        }
        ui.add_space(12.0);
        self.auto_tune_card(ui);

        ui.add_space(12.0);

        card(ui, "Manual measurement · advanced", |ui| {
            ui.label(
                RichText::new(
                    "The automatic tune above already measures and repeats. Use this single \
                     measurement only when you want to verify the result yourself.",
                )
                .size(10.0)
                .color(MUTED),
            );
            ui.add_space(4.0);
            if self.measure_state.active() {
                let status = self.measure_state_text();
                let progress = match &self.measure_state {
                    MeasureState::Capturing { session, .. } => Some(session.progress()),
                    _ => None,
                };
                match progress {
                    Some(p) if p.required_s > 0.0 => {
                        let fraction = (p.elapsed_s / p.required_s).clamp(0.0, 1.0) as f32;
                        ui.add(
                            egui::ProgressBar::new(fraction)
                                .text(format!("{:.1} / {:.1} s", p.elapsed_s, p.required_s)),
                        );
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(16.0));
                            ui.label(RichText::new(status).size(12.0).color(TEXT));
                        });
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(egui::Button::new("Stop measurement").fill(DANGER))
                        .clicked()
                    {
                        self.stop_measurement();
                    }
                    ui.label(
                        RichText::new("Stopping also mutes the test signal.")
                            .size(10.5)
                            .color(MUTED),
                    );
                });
            } else {
                let ready = self.manual_measure_ready();
                let label = if self.measurement.is_some() {
                    "Measure again"
                } else {
                    "Start measurement"
                };
                ui.horizontal(|ui| {
                    if action_button(ui, ready, label).clicked() {
                        self.confirm = Some(Confirm::StartMeasurement);
                    }
                    if let Some(measurement) = &self.measurement {
                        let (text, color) = if self.measurement_usable {
                            (
                                format!("Last: {:.1} s · quality passed", measurement.duration_s),
                                OK,
                            )
                        } else {
                            ("Last: failed quality checks".into(), DANGER)
                        };
                        ui.label(RichText::new(text).size(11.0).color(color));
                    }
                });
                if ready {
                    ui.label(
                        RichText::new(format!(
                            "Runs for about {:.0} s. The oscillator is muted automatically when \
                             the measurement finishes.",
                            self.settings.averaging_seconds
                        ))
                        .size(10.5)
                        .color(MUTED),
                    );
                } else {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        checklist(ui, "Console", self.identity.is_some());
                        checklist(
                            ui,
                            if self.wants_rta() {
                                "WING RTA"
                            } else {
                                "WING USB"
                            },
                            self.input_ready(),
                        );
                        checklist(
                            ui,
                            "Destination",
                            self.destination.is_some() && self.geq_slot.is_some(),
                        );
                        checklist(ui, "GEQ read", self.geq_current.is_some());
                    });
                    if ui.small_button("Finish setup").clicked() {
                        self.tab = Tab::Setup;
                    }
                }
            }
        });

        ui.add_space(8.0);
        card(ui, "Center match", |ui| {
            ui.label(
                RichText::new(if self.settings.stereo_pair {
                    "Put the mic at the center listening seat. Measure the left, then the right. The \
                     app compares level and frequency response, proposes one per-side GEQ trim, then \
                     reruns the same sweep to confirm both sides match."
                } else {
                    "Keep the mic where it is. The app sends the test noise left, then right, compares \
                     level and response, and can suggest a Main 1 balance trim."
                })
                .size(10.5)
                .color(MUTED),
            );
            ui.label(
                RichText::new(if self.settings.stereo_pair {
                    "Workflow: measure both → apply one trim → confirm both. Lowering the louder side \
                     is recommended because it adds no headroom; raising the quieter side is offered \
                     as the alternative. Pans are restored after every sweep."
                } else {
                    "This is a relative check at one seat, not an SPL calibration. For a stereo pair, \
                     turn on the speaker-pair workflow in Setup."
                })
                .size(10.0)
                .color(if self.settings.stereo_pair { ACCENT } else { MUTED }),
            );
            if self.center_match.pending_trim.is_some() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label(
                        RichText::new("Writing and verifying the GEQ trim…")
                            .size(11.0)
                            .color(WARN),
                    );
                });
            }
            if self.balance_running {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label(
                        RichText::new(if self.center_match.awaiting_confirmation {
                            "Confirming both sides… the test noise is steered automatically."
                        } else {
                            "Measuring left, then right… the test noise is steered automatically."
                        })
                        .size(11.0)
                        .color(WARN),
                    );
                });
            }

            let stereo = self.settings.stereo_pair;
            let baseline = self.center_match.baseline.clone();
            let confirmation = self.center_match.confirmation.clone();
            let applied = self.center_match.applied.clone();
            let awaiting = self.center_match.awaiting_confirmation;
            let pending_trim = self.center_match.pending_trim.is_some();
            let latest = self.balance_result.clone();
            let mut bindings = None;
            let mut binding_error = None;
            if stereo {
                match self.pair_bindings() {
                    Ok((left, right)) => bindings = Some((left, right)),
                    Err(e) => binding_error = Some(e),
                }
            }
            let routing_changed = latest
                .as_ref()
                .map(|result| {
                    result.channels != self.routed_channels
                        || result.rta_channel != Some(self.rta_channel_applied)
                })
                .unwrap_or(false);
            let bindings_changed = latest
                .as_ref()
                .map(|result| match bindings {
                    Some((left, right)) => {
                        result.left_binding != Some(left) || result.right_binding != Some(right)
                    }
                    None => false,
                })
                .unwrap_or(false);
            let check = if pending_trim {
                None
            } else {
                baseline
                    .as_ref()
                    .zip(confirmation.as_ref())
                    .and_then(|(before, after)| match_check(before, after, applied.as_ref()))
            };
            let comparison_invalid = !pending_trim && confirmation.is_some() && check.is_none();
            let plans = if stereo
                && !awaiting
                && !pending_trim
                && !self.balance_running
                && !routing_changed
                && !bindings_changed
                && !comparison_invalid
            {
                latest
                    .as_ref()
                    .zip(bindings)
                    .map(|(result, (left, right))| pair_trim_plans(result, left, right))
                    .unwrap_or((None, None))
            } else {
                (None, None)
            };

            if let Some(result) = latest.clone() {
                let difference = result.difference_db();
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    stat(ui, "Left", format!("{:.1} dB", result.left_db));
                    stat(ui, "Right", format!("{:.1} dB", result.right_db));
                    stat(ui, "Difference", format!("{difference:+.1} dB",));
                    if let Some(gain) = result.input_gain_db {
                        stat(ui, "Mic gain", format!("{gain:+.1} dB"));
                    }
                });
                if !result.channels.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "Measured through oscillator-fed channel(s) {}{}; pans restored.",
                            result
                                .channels
                                .iter()
                                .map(|c| format!("CH{c}"))
                                .collect::<Vec<_>>()
                                .join(", "),
                            result
                                .rta_channel
                                .map(|channel| format!(" · RTA CH{channel}"))
                                .unwrap_or_default()
                        ))
                        .size(10.0)
                        .color(MUTED),
                    );
                }

                if confirmation.is_some() && check.is_none() {
                    ui.label(
                        RichText::new(
                            "This confirmation cannot be compared: the response data, measurement \
                             channels or Main 1 balance changed between sweeps. Measure again.",
                        )
                        .size(10.0)
                        .color(WARN),
                    );
                }
                if awaiting && check.is_none() {
                    ui.label(
                        RichText::new(
                            "The confirmation could not prove that both sides ran through the \
                             same effects with the applied trim still in place. Retry the \
                             confirmation; the pre-trim baseline and trim were kept.",
                        )
                        .size(10.0)
                        .color(WARN),
                    );
                }
                if let Some(check) = check {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(if check.passed {
                            "MATCH CONFIRMED"
                        } else {
                            "CONFIRMATION REVIEW"
                        })
                        .size(10.0)
                        .strong()
                        .color(if check.passed { OK } else { WARN }),
                    );
                    ui.horizontal_wrapped(|ui| {
                        stat(
                            ui,
                            "Before",
                            format!("{:+.1} dB", check.baseline_difference_db),
                        );
                        stat(ui, "After", format!("{:+.1} dB", check.after_difference_db));
                        stat(
                            ui,
                            "Response avg",
                            format!("{:.1} dB", check.after_response.average_abs_db),
                        );
                    });
                    ui.label(
                        RichText::new(if check.passed {
                            "Level and frequency response both match at the center seat.".into()
                        } else if !check.level_pass && !check.response_pass {
                            format!(
                                "Level is still {:.1} dB apart and the response still differs by \
                                 {:.1} dB on average. Another trim can close the level gap; the \
                                 response needs GEQ correction.",
                                check.after_difference_db.abs(),
                                check.after_response.average_abs_db
                            )
                        } else if !check.level_pass {
                            format!(
                                "Response matches within tolerance, but level is still {:.1} dB \
                                 apart. Apply one more trim and confirm again.",
                                check.after_difference_db.abs()
                            )
                        } else {
                            format!(
                                "Level matches within {:.1} dB, but the responses still differ by \
                                 {:.1} dB on average (worst {:.1} dB at {}). Re-tune the side GEQs; \
                                 a level trim cannot fix response shape.",
                                check.after_difference_db.abs(),
                                check.after_response.average_abs_db,
                                check.after_response.worst_abs_db,
                                crate::plot::fmt_hz(check.after_response.worst_frequency_hz)
                            )
                        })
                        .size(11.0)
                        .color(if check.passed { OK } else { WARN }),
                    );
                    if !check.response_pass {
                        ui.label(
                            RichText::new(format!(
                                "Response target: average mismatch ≤ {RESPONSE_AVG_TOLERANCE_DB:.1} \
                                 dB and worst mismatch ≤ {RESPONSE_WORST_TOLERANCE_DB:.1} dB from \
                                 100 Hz to 10 kHz."
                            ))
                            .size(9.5)
                            .color(MUTED),
                        );
                    }
                }

                if awaiting
                    && applied.is_some()
                    && ui.add(secondary_button("Retry confirmation")).clicked()
                {
                    self.confirm = Some(Confirm::RetryConfirmation);
                }

                if awaiting {
                    if let Some(plan) = &applied {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format!(
                                "Trim applied: {} {} by {:.2} dB → FX{} trim {:+.2} dB. \
                                 Confirmation sweep required.",
                                plan.kind.verb(),
                                plan.side.label().to_lowercase(),
                                plan.delta_db.abs(),
                                plan.slot,
                                plan.new_trim_db
                            ))
                            .size(11.0)
                            .color(ACCENT),
                        );
                    }
                } else {
                    let response = result.response_match();
                    let response_ok = response
                        .map(|matched| {
                            matched.average_abs_db <= RESPONSE_AVG_TOLERANCE_DB
                                && matched.worst_abs_db <= RESPONSE_WORST_TOLERANCE_DB
                        })
                        .unwrap_or(false);
                    match response {
                        Some(matched) => {
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                stat(
                                    ui,
                                    "Response avg",
                                    format!("{:.1} dB", matched.average_abs_db),
                                );
                                stat(ui, "Worst", format!("{:.1} dB", matched.worst_abs_db));
                                stat(ui, "At", crate::plot::fmt_hz(matched.worst_frequency_hz));
                            });
                            ui.label(
                                RichText::new(format!(
                                    "Left and right response differ by {:.1} dB on average from \
                                     100 Hz to 10 kHz; largest mismatch {:.1} dB at {}.",
                                    matched.average_abs_db,
                                    matched.worst_abs_db,
                                    crate::plot::fmt_hz(matched.worst_frequency_hz)
                                ))
                                .size(10.5)
                                .color(if response_ok {
                                    OK
                                } else {
                                    WARN
                                }),
                            );
                        }
                        None => {
                            ui.label(
                                RichText::new(
                                    "Spectrum data is incomplete; response cannot be compared.",
                                )
                                .size(10.0)
                                .color(WARN),
                            );
                        }
                    }

                    if stereo {
                        if let (Some(left_geq), Some(right_geq)) =
                            (&result.left_geq, &result.right_geq)
                        {
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                stat(ui, "Left trim", format!("{:+.2} dB", left_geq.trim_db));
                                stat(ui, "Right trim", format!("{:+.2} dB", right_geq.trim_db));
                            });
                        }
                        if let Some(error) = &binding_error {
                            ui.label(
                                RichText::new(format!("Both side GEQs are not ready: {error}"))
                                    .size(10.0)
                                    .color(WARN),
                            );
                        }
                        let mut plan_list: Vec<PairTrimPlan> =
                            [plans.0, plans.1].into_iter().flatten().collect();
                        plan_list.sort_by_key(|plan| !plan.recommended);
                        if plan_list.is_empty() {
                            if comparison_invalid {
                                // The message above already explains that this
                                // confirmation cannot be compared; do not offer
                                // a trim from an incomparable sweep.
                            } else if routing_changed {
                                ui.label(
                                    RichText::new(
                                        "The oscillator routing or RTA input changed after this \
                                         measurement. Measure both sides again before trimming.",
                                    )
                                    .size(10.5)
                                    .color(WARN),
                                );
                            } else if difference.abs() <= PAIR_LEVEL_TOLERANCE_DB {
                                ui.label(
                                    RichText::new(format!(
                                        "The sides are within {PAIR_LEVEL_TOLERANCE_DB:.2} dB. No \
                                         level trim is needed."
                                    ))
                                    .size(10.5)
                                    .color(OK),
                                );
                            } else if result.left_geq.is_some() && result.right_geq.is_some() {
                                ui.label(
                                    RichText::new(
                                        "A trim cannot close the remaining difference within the \
                                         ±15 dB GEQ trim range. Re-tune or check the side routing.",
                                    )
                                    .size(10.5)
                                    .color(WARN),
                                );
                            } else {
                                ui.label(
                                    RichText::new(
                                        "The app could not read both side GEQ trims. Refresh the \
                                         console and measure both sides again.",
                                    )
                                    .size(10.5)
                                    .color(WARN),
                                );
                            }
                        } else {
                            if response.is_some() && !response_ok {
                                ui.label(
                                    RichText::new(
                                        "These trims match level only. The frequency responses still \
                                         differ; correct that in the side GEQ, then measure again.",
                                    )
                                    .size(9.5)
                                    .color(WARN),
                                );
                            }
                            for plan in plan_list {
                                let verb = plan.kind.verb();
                                let side = plan.side.label().to_lowercase();
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(format!(
                                        "{}{} {} by {:.2} dB → FX{} trim {:+.2} → {:+.2} dB. \
                                         Predicted {:.1} dB, target {:.1} dB.",
                                        if plan.recommended {
                                            "Recommended: "
                                        } else {
                                            "Alternative: "
                                        },
                                        verb,
                                        side,
                                        plan.delta_db.abs(),
                                        plan.slot,
                                        plan.current_trim_db,
                                        plan.new_trim_db,
                                        plan.predicted_level_db,
                                        plan.target_level_db
                                    ))
                                    .size(11.0)
                                    .color(if plan.recommended { TEXT } else { MUTED }),
                                );
                                if plan.recommended {
                                    ui.label(
                                        RichText::new(if plan.kind == TrimMatchKind::LowerLouder {
                                            "Lowering the louder side is recommended: it adds no \
                                             headroom or clipping risk."
                                        } else {
                                            "Raising the quieter side is recommended because it \
                                             gives the closest match within the available trim range."
                                        })
                                        .size(9.5)
                                        .color(MUTED),
                                    );
                                }
                                if plan.residual_db().abs() > 0.25 {
                                    ui.label(
                                        RichText::new(format!(
                                            "This reaches a trim stop and will leave about {:.2} dB \
                                             of difference.",
                                            plan.residual_db().abs()
                                        ))
                                        .size(9.5)
                                        .color(WARN),
                                    );
                                }
                                if !plan.recommended {
                                    if ui
                                        .add(secondary_button(&format!(
                                            "Use {} {} instead…",
                                            verb, side
                                        )))
                                        .clicked()
                                    {
                                        self.confirm = Some(Confirm::PairTrim(plan));
                                    }
                                } else if ui
                                    .add(accent_button(&format!(
                                        "Apply {} {} {:.2} dB…",
                                        verb,
                                        side,
                                        plan.delta_db.abs()
                                    )))
                                    .clicked()
                                {
                                    self.confirm = Some(Confirm::PairTrim(plan));
                                }
                            }
                        }
                    } else if difference.abs() >= 1.0 {
                        let suggested = (result.main_balance_db
                            + (result.left_db - result.right_db) / 2.0)
                            .clamp(-9.0, 9.0);
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(accent_button(&format!(
                                    "Set main balance trim {suggested:+.1} dB"
                                )))
                                .clicked()
                            {
                                self.confirm = Some(Confirm::MainBalance(suggested));
                            }
                            ui.label(
                                RichText::new(format!(
                                    "Current Main 1 balance {:+.1} dB; negative is assumed to \
                                     attenuate the right side.",
                                    result.main_balance_db
                                ))
                                .size(10.0)
                                .color(MUTED),
                            );
                        });
                    }
                }
            }

            ui.add_space(6.0);
            let can_check = self.identity.is_some()
                && !self.routed_channels.is_empty()
                && self.wants_rta()
                && self.input_ready()
                && !self.run_active()
                && !self.awaiting_apply
                && !self.solo_pending
                && self.live_other_oscillator().is_none()
                && (!stereo || bindings.is_some());
            let button_label = if stereo && awaiting {
                "Confirm match (measure both sides)"
            } else if stereo && confirmation.is_some() {
                "Measure both sides again"
            } else if stereo {
                "Measure both sides"
            } else {
                "Check left/right"
            };
            if action_button(ui, can_check, button_label)
                .on_disabled_hover_text(if self.live_other_oscillator().is_some() {
                    "Mute the other console oscillator before measuring"
                } else if pending_trim {
                    "Wait for the trim write to finish and verify"
                } else if self.routed_channels.is_empty() {
                    "Check the WING oscillator routing in Setup first"
                } else if stereo && bindings.is_none() {
                    "Finish both Left and Right GEQ bindings first"
                } else {
                    "Connect the WING and wait for its RTA stream"
                })
                .clicked()
            {
                self.confirm = Some(Confirm::Balance);
            }
            if (baseline.is_some() || confirmation.is_some())
                && !pending_trim
                && ui.small_button("Start a new match").clicked()
            {
                self.clear_pair_match();
                self.balance_result = None;
            }
            if self.routed_channels.is_empty() {
                ui.label(
                    RichText::new(
                        "The oscillator routing is not known yet. Open Setup → Advanced → Check \
                         routing, then return here.",
                    )
                    .size(10.0)
                    .color(MUTED),
                );
            }
        });

        ui.add_space(8.0);
        card(ui, "Live signal", |ui| {
            if self.settings.measurement_source == MeasurementSource::WingNetwork {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "WING network RTA · CH{} · 120 bands",
                            self.settings.mic_channel
                        ))
                        .size(11.0)
                        .color(TEXT),
                    );
                    if let Some(frame) = &self.rta_frame {
                        ui.label(
                            RichText::new(format!("input {:.1} dB", frame.input_db))
                                .size(11.0)
                                .color(MUTED),
                        );
                    }
                    let recent = self
                        .rta_last_seen
                        .map(|t| t.elapsed() < Duration::from_secs(1))
                        .unwrap_or(false);
                    ui.label(
                        RichText::new(if recent { "streaming" } else { "waiting" })
                            .size(10.5)
                            .color(if recent { OK } else { WARN }),
                    );
                });
                ui.add_space(6.0);
                if let Some(frame) = &self.rta_frame {
                    let points: Vec<(f64, f64)> = frame
                        .bands_db
                        .iter()
                        .enumerate()
                        .filter(|(_, db)| db.is_finite())
                        .map(|(i, db)| (20.0 * 2f64.powf(i as f64 / 12.0), *db))
                        .collect();
                    let series = [plot::Series::line(&points, ACCENT, "WING RTA")];
                    plot::response_plot(
                        ui,
                        240.0,
                        &series,
                        -90.0,
                        0.0,
                        "WING RTA · one-twelfth octave (dB)",
                    );
                } else {
                    if let Some(error) = &self.rta_error {
                        empty_graph(ui, "WING RTA stream error", error);
                    } else {
                        empty_graph(
                            ui,
                            "Waiting for the WING RTA",
                            "Connect the console; the network stream starts automatically.",
                        );
                    }
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    stat(
                        ui,
                        "Input",
                        self.rta_frame
                            .as_ref()
                            .map(|f| format!("{:.1} dB", f.input_db))
                            .unwrap_or_else(|| "—".into()),
                    );
                    stat(ui, "Source", "WING RTA".into());
                    stat(ui, "Bands", "120 (1/12 oct)".into());
                    stat(ui, "Cable", "none".into());
                });
                ui.label(
                    RichText::new(
                        "The console's RTA source, detector and decay are set only for the \
                         measurement and restored when it stops.",
                    )
                    .size(10.0)
                    .color(MUTED),
                );
                return;
            }
            ui.horizontal(|ui| {
                let mut view = self.rta_view;
                ui.selectable_value(&mut view, RtaView::ThirdOctave, "1/3 octave");
                ui.selectable_value(&mut view, RtaView::HighResolution, "High resolution");
                self.rta_view = view;
                ui.separator();
                ui.label("Average");
                if ui
                    .add(
                        egui::Slider::new(&mut self.averaging_tau_s, 0.0..=2.0)
                            .suffix(" s")
                            .fixed_decimals(2),
                    )
                    .changed()
                {
                    let _ = self.audio.tx.send(AudioCommand::SetDisplay {
                        averaging_tau_s: self.averaging_tau_s,
                        peak_hold: self.peak_hold,
                    });
                }
                if ui.checkbox(&mut self.peak_hold, "Peak hold").changed() {
                    let _ = self.audio.tx.send(AudioCommand::SetDisplay {
                        averaging_tau_s: self.averaging_tau_s,
                        peak_hold: self.peak_hold,
                    });
                }
            });
            ui.add_space(6.0);

            match (&self.frame, self.rta_view) {
                (Some(frame), RtaView::ThirdOctave) => {
                    let bands: Vec<(f64, f64)> = THIRD_OCTAVE_CENTERS
                        .iter()
                        .zip(frame.bands_db.iter())
                        .filter(|(_, db)| db.is_finite())
                        .map(|(f, db)| (*f, *db))
                        .collect();
                    let peaks: Vec<(f64, f64)> = frame
                        .peaks_db
                        .as_ref()
                        .map(|peaks| {
                            THIRD_OCTAVE_CENTERS
                                .iter()
                                .zip(peaks.iter())
                                .filter(|(_, db)| db.is_finite())
                                .map(|(f, db)| (*f, *db))
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut series = vec![plot::Series::bars(&bands, ACCENT, "1/3 octave")];
                    if self.peak_hold && !peaks.is_empty() {
                        series.push(plot::Series::line(&peaks, WARN, "peak"));
                    }
                    plot::response_plot(
                        ui,
                        430.0,
                        &series,
                        -90.0,
                        0.0,
                        "Z-weighted spectrum (dBFS)",
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        for (label, db) in THIRD_OCTAVE_LABELS.iter().zip(frame.bands_db.iter()) {
                            if db.is_finite() {
                                ui.label(
                                    RichText::new(format!("{label}: {db:.1}"))
                                        .size(10.0)
                                        .color(MUTED),
                                );
                            }
                        }
                    });
                }
                (Some(frame), RtaView::HighResolution) => {
                    let freqs = hires_frequencies();
                    let points: Vec<(f64, f64)> = freqs
                        .iter()
                        .zip(frame.hires_db.iter())
                        .filter(|(_, db)| db.is_finite())
                        .map(|(f, db)| (*f, *db))
                        .collect();
                    let series = [plot::Series::area(&points, TARGET_COLOR, "line spectrum")];
                    plot::response_plot(
                        ui,
                        430.0,
                        &series,
                        -90.0,
                        0.0,
                        "High-resolution spectrum (dBFS)",
                    );
                }
                (None, _) => {
                    empty_graph(
                        ui,
                        "No audio yet",
                        "Select the WING USB input in Setup, start capture, then return here.",
                    );
                    if ui.small_button("Open setup").clicked() {
                        self.tab = Tab::Setup;
                    }
                }
            }

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                stat(ui, "Fast Z", format!("{:.1} dBFS", self.last_level_db));
                stat(
                    ui,
                    "Peak",
                    format!("{:.1} dBFS", 20.0 * self.last_peak.max(1e-9).log10()),
                );
                stat(
                    ui,
                    "Input",
                    if self.audio_status.running {
                        format!("{} ch", self.audio_status.channels)
                    } else {
                        "stopped".into()
                    },
                );
                stat(
                    ui,
                    "Calibration",
                    match &self.calibration {
                        Some(cal) => cal.name.clone(),
                        None => "none".into(),
                    },
                );
            });
            if let Some(frame) = &self.frame {
                if frame.clipped {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("INPUT CLIPPING — lower the preamp gain before measuring.")
                            .color(DANGER)
                            .strong(),
                    );
                }
            }
        });

        if let Some(measurement) = self.measurement.clone() {
            ui.add_space(8.0);
            card(ui, "Last measurement", |ui| {
                ui.horizontal(|ui| {
                    let (text, color) = if self.measurement_usable {
                        ("Quality checks passed", OK)
                    } else {
                        ("Quality checks failed", DANGER)
                    };
                    ui.label(RichText::new(text).size(11.0).color(color));
                    ui.label(
                        RichText::new(format!(
                            "{:.1} s · {:.0} dBFS · stability {:.2} dB",
                            measurement.duration_s,
                            measurement.quality.level_dbfs,
                            measurement.quality.stability_db
                        ))
                        .size(11.0)
                        .color(MUTED),
                    );
                });
                for issue in &measurement.quality.issues {
                    ui.label(
                        RichText::new(format!("• {}", issue.message()))
                            .size(11.0)
                            .color(if issue.blocking() { DANGER } else { WARN }),
                    );
                }
                ui.add_space(4.0);
                if action_button(ui, self.measurement_usable, "Review correction").clicked() {
                    self.tab = Tab::Tune;
                }
            });
        }
    }
}
