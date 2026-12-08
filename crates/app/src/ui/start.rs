use super::common::*;
use crate::auto_tune::AutoPhase;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn ui_start(&mut self, ui: &mut egui::Ui) {
        page_header(
            ui,
            "Guided tonal balance",
            "Shape the tonal balance",
            "Three steps, one wireless connection. The app listens through the WING, writes the correction, and checks the result.",
        );

        if let Some(pending) = self.pending_apply_recovery.clone() {
            let mut recover = false;
            card(ui, "Recovery needed", |ui| {
                ui.label(
                    RichText::new(format!(
                        "An unfinished GEQ write to FX{} is recorded.",
                        pending.slot
                    ))
                    .color(WARN)
                    .strong(),
                );
                ui.label(
                    "Save the before-state recovery snapshot now, or it is already in History. \
                     Connect the WING, select the same target, and restore it before applying \
                     another correction. New writes stay blocked until the journal is cleared.",
                );
                if ui.button("Save recovery snapshot").clicked() {
                    recover = true;
                }
            });
            if recover {
                self.recover_pending_apply();
            }
            ui.add_space(8.0);
        }

        let current = if self.identity.is_none() {
            Some(Tab::Setup)
        } else if !self.measurement_usable {
            Some(Tab::Measure)
        } else {
            Some(Tab::Tune)
        };
        if let Some(tab) = workflow_rail(
            ui,
            current,
            self.identity.is_some(),
            self.measurement_usable,
            self.last_receipt.is_some(),
        ) {
            self.tab = tab;
        }

        ui.add_space(8.0);
        self.auto_tune_card(ui);

        ui.add_space(6.0);
        ui.label(
            RichText::new("SYSTEM STATUS")
                .size(9.0)
                .strong()
                .color(MUTED),
        );
        ui.add_space(4.0);

        let console_value = self
            .identity
            .as_ref()
            .map(|id| short(&id.name, 18))
            .unwrap_or_else(|| "Not connected".into());
        let console_detail = self
            .identity
            .as_ref()
            .map(|id| id.host.clone())
            .unwrap_or_else(|| "Connect the WING to begin".into());
        let console_tone = if self.identity.is_some() { OK } else { DANGER };
        let rta_value = if !self.wants_rta() {
            if self.audio_status.running {
                "USB input running".into()
            } else {
                "USB input stopped".into()
            }
        } else if self.identity.is_none() {
            "Waiting for console".into()
        } else if self.rta_live() {
            format!("CH{} · streaming", self.settings.mic_channel)
        } else {
            "No recent RTA stream".into()
        };
        let rta_detail = if !self.wants_rta() {
            if self.audio_status.running {
                format!(
                    "{} · {} Hz",
                    self.audio_status.device_name, self.audio_status.sample_rate
                )
            } else {
                "USB fallback · automatic tune needs the network".into()
            }
        } else {
            self.rta_frame
                .as_ref()
                .map(|frame| format!("Input {:+.1} dB · no USB cable", frame.input_db))
                .unwrap_or_else(|| "Wireless RTA will start automatically".into())
        };
        let rta_tone = if !self.wants_rta() {
            if self.audio_status.running {
                OK
            } else {
                MUTED
            }
        } else if self.rta_live() {
            OK
        } else if self.identity.is_some() {
            WARN
        } else {
            MUTED
        };
        let target_value = match (&self.destination, self.geq_slot) {
            (Some(destination), Some(_)) => {
                format!("{} · {}", destination, self.eq_slot_label())
            }
            _ => "Not selected".into(),
        };
        let target_detail = format!(
            "Goal: {} · {}-band {}",
            self.goal_label(),
            self.correction_band_count(),
            if self.geq_slot == Some(PIA_SLOT) {
                "PIA 560"
            } else {
                "GEQ"
            }
        );
        let target_tone = if self.destination.is_some()
            && self.geq_slot.is_some()
            && self.geq_current.is_some()
        {
            OK
        } else {
            MUTED
        };

        let mut open = None;
        ui.columns(3, |cols| {
            if status_tile(
                &mut cols[0],
                "Console",
                &console_value,
                &console_detail,
                console_tone,
                "Open connect",
            ) {
                open = Some((Tab::Setup, 0));
            }
            if status_tile(
                &mut cols[1],
                if self.wants_rta() {
                    "Wireless RTA"
                } else {
                    "USB input"
                },
                &rta_value,
                &rta_detail,
                rta_tone,
                "Open setup",
            ) {
                open = Some((Tab::Setup, 1));
            }
            if status_tile(
                &mut cols[2],
                "GEQ target",
                &target_value,
                &target_detail,
                target_tone,
                "Choose target",
            ) {
                open = Some((Tab::Setup, 2));
            }
        });
        if let Some((tab, step)) = open {
            self.setup_step = step;
            self.tab = tab;
        }

        ui.add_space(10.0);
        ui.label(
            RichText::new("HOW IT WORKS")
                .size(9.0)
                .strong()
                .color(MUTED),
        );
        ui.add_space(6.0);
        ui.columns(3, |cols| {
            brief_tile(
                &mut cols[0],
                "01",
                "Connect",
                "Plug the reference mic into the WING input you chose (CH1 by default), then join the console's network.",
            );
            brief_tile(
                &mut cols[1],
                "02",
                "Measure",
                "Place the mic where people sit. The WING plays pink noise and streams its RTA to this Mac wirelessly.",
            );
            brief_tile(
                &mut cols[2],
                "03",
                "Apply",
                &format!(
                    "The app writes a safe {}-band correction, verifies every band, and tells you when the tonal balance is ready.",
                    self.correction_band_count()
                ),
            );
        });

        ui.add_space(12.0);
        ui.label(
            RichText::new(
                "Nothing is written to the console without one clear confirmation. Every change is \
                 snapshotted first and can be undone.",
            )
            .size(10.0)
            .color(MUTED),
        );
    }

    pub(crate) fn auto_tune_card(&mut self, ui: &mut egui::Ui) {
        let run = self.auto_run.as_ref().map(|r| {
            (
                r.phase,
                r.pass,
                r.max_passes,
                r.baseline_rms,
                r.last_rms,
                r.summary.clone(),
                r.started.elapsed().as_secs(),
            )
        });
        highlight_card(ui, |ui| match run {
            Some((phase, pass, max_passes, _baseline, last, _summary, elapsed))
                if phase.running() =>
            {
                auto_card_intro(
                    ui,
                    "● AUTOMATIC TONAL TUNE",
                    ACCENT,
                    "HANDS-FREE · WIRELESS",
                    phase.label(),
                    "The WING is playing the test noise while this app listens, corrects and \
                     checks its own work. Stay with the console: there is no console-side \
                     dead-man switch yet.",
                    true,
                );
                ui.add_space(12.0);
                stage_row(ui, phase);
                ui.add_space(10.0);
                let fraction = phase_fraction(phase, pass, max_passes);
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .fill(ACCENT)
                        .desired_width(ui.available_width())
                        .text(format!(
                            "Pass {} of {} · {}",
                            pass.max(1),
                            max_passes,
                            last.map(|v| format!("RMS {v:.2} dB"))
                                .unwrap_or_else(|| format!("{elapsed} s elapsed"))
                        )),
                );
                ui.add_space(10.0);
                if ui
                    .add(
                        egui::Button::new(RichText::new("Stop automatic tune").color(DANGER))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::new(1.0, DANGER.gamma_multiply(0.7)))
                            .min_size(Vec2::new(0.0, 32.0)),
                    )
                    .clicked()
                {
                    self.stop_auto_tune();
                }
            }
            Some((phase, _pass, _max, baseline, last, summary, _elapsed)) => {
                let done = phase == AutoPhase::Done;
                let color = if done { OK } else { WARN };
                let body = if summary.is_empty() {
                    if done {
                        "The correction is written and verified."
                    } else {
                        "The run stopped before it finished."
                    }
                } else {
                    &summary
                };
                auto_card_intro(
                    ui,
                    if done {
                        "● TONAL BALANCE TUNED"
                    } else {
                        "● AUTOMATIC TUNE STOPPED"
                    },
                    color,
                    if done {
                        "READY FOR SERVICE"
                    } else {
                        "CHECK THE NEXT STEP"
                    },
                    phase.label(),
                    body,
                    false,
                );
                if let (Some(before), Some(after)) = (baseline, last) {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        stat(ui, "Before", format!("{before:.2} dB RMS"));
                        stat(ui, "After", format!("{after:.2} dB RMS"));
                        stat(
                            ui,
                            "Improvement",
                            format!("{:.2} dB", (before - after).max(0.0)),
                        );
                    });
                }
                if self.settings.stereo_pair {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "{} speaker done. Next: Setup → switch to the other speaker, isolate it \
                             (solo or mute the other speaker), read its GEQ, and tune. Then choose \
                             Both and run the center match.",
                            self.settings.pair_side.label()
                        ))
                        .size(10.5)
                        .color(ACCENT),
                    );
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if done && ui.add(accent_button("Review correction")).clicked() {
                        self.tab = Tab::Tune;
                    }
                    let tune_again = if done {
                        ui.add_enabled(self.can_auto_tune(), secondary_button("Tune again"))
                    } else {
                        action_button(ui, self.can_auto_tune(), "Tune again")
                    };
                    if tune_again.clicked() {
                        self.confirm = Some(Confirm::AutoTune);
                    }
                    if ui.add(secondary_button("Open setup")).clicked() {
                        self.tab = Tab::Setup;
                    }
                });
            }
            None => {
                if !self.wants_rta() {
                    auto_card_intro(
                        ui,
                        "● AUTOMATIC TONAL TUNE",
                        ACCENT,
                        "",
                        "Automatic tune needs the wireless RTA",
                        "The hands-off path uses the WING's network RTA to set gain \
                         and verify every pass. USB audio stays available for a manual \
                         measurement, but it cannot run the automatic tune.",
                        false,
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add(accent_button("Use wireless RTA")).clicked() {
                            self.use_wireless_rta();
                            self.tab = Tab::Setup;
                        }
                        if ui.add(secondary_button("Open setup")).clicked() {
                            self.tab = Tab::Setup;
                        }
                    });
                    return;
                }
                auto_card_intro(
                    ui,
                    "● AUTOMATIC TONAL TUNE",
                    ACCENT,
                    "ONE CONFIRMATION · HANDS-FREE",
                    "Let the app tune the tonal balance",
                    &format!(
                        "The WING plays pink noise. The app sets the mic gain, listens through the \
                         console's network RTA, writes a safe {}-band correction, and verifies it. \
                         Stay with the console; there is no dead-man switch yet. macOS notifies \
                         you when the run is ready.",
                        self.correction_band_count()
                    ),
                    false,
                );
                ui.add_space(12.0);
                let ready = self.can_auto_tune();
                ui.horizontal(|ui| {
                    if ready {
                        if ui.add(accent_button("Start automatic tune")).clicked() {
                            self.confirm = Some(Confirm::AutoTune);
                        }
                        if ui.add(secondary_button("Review setup")).clicked() {
                            self.tab = Tab::Setup;
                        }
                    } else if ui.add(accent_button("Finish setup")).clicked() {
                        self.tab = Tab::Setup;
                    }
                });
                if !ready {
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        checklist(ui, "WING network", self.identity.is_some());
                        checklist(ui, "RTA stream", self.rta_live());
                        checklist(ui, "GEQ read", self.geq_current.is_some());
                        checklist(ui, "Target", self.destination.is_some());
                        checklist(
                            ui,
                            "Other OSC muted",
                            self.live_other_oscillator().is_none(),
                        );
                    });
                    ui.label(
                        RichText::new(
                            "Finish these checks in Setup, then come back here. The default \
                             wireless path needs no USB cable.",
                        )
                        .size(10.0)
                        .color(MUTED),
                    );
                } else {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "The app will play the test noise, set the gain, measure, \
                             correct and verify without further clicks.",
                        )
                        .size(10.0)
                        .color(MUTED),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("PASSES").size(8.5).strong().color(MUTED));
                        let response = ui.add(
                            egui::DragValue::new(&mut self.settings.auto_passes)
                                .range(1..=5)
                                .speed(0.2),
                        );
                        if response.changed() {
                            self.persist_settings();
                        }
                        ui.label(
                            RichText::new("stops early when the room is close enough")
                                .size(9.5)
                                .color(MUTED),
                        );
                    });
                }
            }
        });
    }
}

fn brief_tile(ui: &mut egui::Ui, number: &str, title: &str, body: &str) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(number).size(10.0).strong().color(ACCENT));
            ui.label(RichText::new(title).size(13.0).strong().color(TEXT));
            ui.label(RichText::new(body).size(10.0).color(MUTED));
        });
}

fn stage_row(ui: &mut egui::Ui, phase: AutoPhase) {
    let stages = [
        (AutoPhase::Preparing, "PREPARE"),
        (AutoPhase::Gain, "GAIN"),
        (AutoPhase::Measure, "MEASURE"),
        (AutoPhase::Analyze, "SOLVE"),
        (AutoPhase::Apply, "APPLY"),
        (AutoPhase::Verify, "VERIFY"),
    ];
    ui.horizontal_wrapped(|ui| {
        for (stage, label) in stages {
            let active =
                phase == stage || (stage == AutoPhase::Preparing && phase == AutoPhase::Gain);
            let (fill, text_color) = if active {
                (ACCENT.gamma_multiply(0.18), ACCENT)
            } else {
                (PANEL, MUTED)
            };
            egui::Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, if active { ACCENT } else { BORDER }))
                .corner_radius(3.0)
                .inner_margin(egui::Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(RichText::new(label).size(8.5).strong().color(text_color));
                });
        }
    });
}

fn phase_fraction(phase: AutoPhase, pass: u8, max_passes: u8) -> f32 {
    let within_pass = match phase {
        AutoPhase::Preparing => 0.02,
        AutoPhase::Gain => 0.06,
        AutoPhase::Measure => 0.14,
        AutoPhase::Analyze => 0.32,
        AutoPhase::Apply => 0.56,
        AutoPhase::Verify => 0.80,
        AutoPhase::Done => 1.0,
        AutoPhase::Failed | AutoPhase::Cancelled => 0.0,
    };
    ((pass as f32 + within_pass) / max_passes.max(1) as f32).clamp(0.0, 1.0)
}
fn auto_card_intro(
    ui: &mut egui::Ui,
    kicker: &str,
    kicker_color: Color32,
    corner: &str,
    title: &str,
    body: &str,
    spinner: bool,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(kicker).size(9.0).strong().color(kicker_color));
        if !corner.is_empty() {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(corner).size(9.0).strong().color(MUTED));
            });
        }
    });
    ui.add_space(4.0);
    if spinner {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(18.0).color(ACCENT));
            ui.label(RichText::new(title).size(23.0).strong().color(TEXT));
        });
    } else {
        ui.label(RichText::new(title).size(23.0).strong().color(TEXT));
    }
    ui.add(
        egui::Label::new(RichText::new(body).size(11.5).color(MUTED))
            .wrap_mode(egui::TextWrapMode::Wrap),
    );
}
