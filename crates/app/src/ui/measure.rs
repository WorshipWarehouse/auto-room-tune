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
                "The WING plays pink noise and streams its RTA to this Mac over the network. No USB cable and no one needs to stay in the room."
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
        card(ui, "Left / right speaker check", |ui| {
            ui.label(
                RichText::new(
                    "Keep the mic where it is. The app sends the test noise to the left, then \
                     the right, and tells you which side is louder at that seat. It restores the \
                     original pan afterwards. This is a relative check, not an SPL calibration.",
                )
                .size(10.5)
                .color(MUTED),
            );
            if self.balance_running {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label(
                        RichText::new(
                            "Measuring left, then right… the test noise is steered automatically.",
                        )
                        .size(11.0)
                        .color(WARN),
                    );
                });
            }
            if let Some(result) = self.balance_result.clone() {
                let difference = result.difference_db();
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    stat(ui, "Left", format!("{:.1} dB", result.left_db));
                    stat(ui, "Right", format!("{:.1} dB", result.right_db));
                    stat(ui, "Difference", format!("{difference:+.1} dB",));
                });
                if !result.channels.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "Measured through oscillator-fed channel(s) {}; pans restored.",
                            result
                                .channels
                                .iter()
                                .map(|c| format!("CH{c}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                        .size(10.0)
                        .color(MUTED),
                    );
                }
                ui.label(
                    RichText::new(if difference.abs() < 1.0 {
                        format!(
                            "The two sides are within {:.1} dB. No balance change is suggested.",
                            difference.abs()
                        )
                    } else {
                        format!(
                            "{} is {:.1} dB louder at the microphone.",
                            if difference > 0.0 { "Right" } else { "Left" },
                            difference.abs()
                        )
                    })
                    .size(11.0)
                    .color(if difference.abs() < 1.0 { OK } else { WARN }),
                );
                if difference.abs() >= 1.0 {
                    let suggested = (result.main_balance_db
                        + (result.left_db - result.right_db) / 2.0)
                        .clamp(-9.0, 9.0);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(accent_button(&format!("Set main balance {suggested:+.1} dB")))
                            .clicked()
                        {
                            self.confirm = Some(Confirm::MainBalance(suggested));
                        }
                        ui.label(
                            RichText::new(format!(
                                "Current Main 1 balance {:+.1} dB; negative is assumed to attenuate \
                                 the right side.",
                                result.main_balance_db
                            ))
                            .size(10.0)
                            .color(MUTED),
                        );
                    });
                }
            }
            ui.add_space(6.0);
            let can_check = self.identity.is_some()
                && !self.routed_channels.is_empty()
                && self.rta_live()
                && !self.balance_running
                && !self.auto_active()
                && !self.awaiting_apply;
            if action_button(ui, can_check, "Check left/right")
                .on_disabled_hover_text(if self.routed_channels.is_empty() {
                    "Check the WING oscillator routing in Setup first"
                } else {
                    "Connect the WING and wait for its RTA stream"
                })
                .clicked()
            {
                self.confirm = Some(Confirm::Balance);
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
