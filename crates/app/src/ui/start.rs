use super::common::*;
use crate::auto_tune::AutoPhase;
use crate::*;
use eframe::egui;
use egui::*;

enum NextAction {
    Setup,
    StartAudio,
    Measure,
    Tune,
    Generate,
}

struct NextStep {
    title: &'static str,
    detail: String,
    button: &'static str,
    action: NextAction,
}

impl AutoEqApp {
    pub(crate) fn ui_start(&mut self, ui: &mut egui::Ui) {
        page_title(
            ui,
            "Start",
            "One path: connect, measure, correct. Wireless over the WING network; read-only until you confirm a write.",
        );

        let step = self.next_step();
        highlight_card(ui, |ui| {
            ui.label(RichText::new("NEXT STEP").size(9.5).strong().color(ACCENT));
            ui.add_space(2.0);
            ui.label(RichText::new(step.title).size(19.0).strong().color(TEXT));
            ui.label(RichText::new(&step.detail).size(11.5).color(MUTED));
            ui.add_space(10.0);
            if ui.add(accent_button(step.button)).clicked() {
                match step.action {
                    NextAction::Setup => self.tab = Tab::Setup,
                    NextAction::StartAudio => self.start_audio(),
                    NextAction::Measure => self.tab = Tab::Measure,
                    NextAction::Tune => self.tab = Tab::Tune,
                    NextAction::Generate => {
                        self.generate_proposal();
                        self.tab = Tab::Tune;
                    }
                }
            }
        });

        ui.add_space(10.0);
        self.auto_tune_card(ui);

        ui.add_space(10.0);
        let console_detail = match &self.identity {
            Some(id) => format!("Connected to {} at {}", id.name, id.host),
            None => "Not connected".into(),
        };
        let selected_device = self
            .settings
            .audio_device
            .as_ref()
            .and_then(|id| self.devices.iter().find(|d| &d.id == id));
        let input_detail = if self.wants_rta() {
            if self.rta_last_seen.is_some() && self.identity.is_some() {
                format!(
                    "WING network RTA · CH{} · no USB cable",
                    self.settings.mic_channel
                )
            } else if self.identity.is_some() {
                "Connected; waiting for WING RTA".into()
            } else {
                "Connect the WING network input".into()
            }
        } else if self.audio_status.running {
            format!(
                "{} · {} Hz · channel {}",
                short(&self.audio_status.device_name, 30),
                self.audio_status.sample_rate,
                self.audio_status.channel + 1
            )
        } else if selected_device.map(is_wing_audio_device).unwrap_or(false) {
            "WING USB input ready".into()
        } else if self.devices.is_empty() {
            "No input device found".into()
        } else {
            "Capture stopped".into()
        };
        let measure_detail = match &self.measurement {
            Some(m) if self.measurement_usable => {
                format!("{:.1} s · quality checks passed", m.duration_s)
            }
            Some(_) => "Failed quality checks".into(),
            None => "Not measured yet".into(),
        };
        let correction_detail = if let Some(receipt) = &self.last_receipt {
            format!("Applied and verified on FX{}", receipt.slot)
        } else if self.proposal.is_some() {
            "Correction ready to review".into()
        } else {
            "Not generated yet".into()
        };

        let rows = [
            (
                1usize,
                "Connect the console",
                console_detail,
                self.identity.is_some(),
                Tab::Setup,
            ),
            (
                2,
                if self.wants_rta() {
                    "Set up the wireless measurement"
                } else {
                    "Set up the WING USB input"
                },
                input_detail,
                self.input_ready(),
                Tab::Setup,
            ),
            (
                3,
                "Measure the room",
                measure_detail,
                self.measurement_usable,
                Tab::Measure,
            ),
            (
                4,
                "Correct the response",
                correction_detail,
                self.last_receipt.is_some(),
                Tab::Tune,
            ),
        ];
        let mut open = None;
        card(ui, "Progress", |ui| {
            for (index, (number, title, detail, ok, tab)) in rows.iter().enumerate() {
                if index > 0 {
                    ui.add_space(7.0);
                }
                progress_row(ui, *number, title, detail, *ok, *tab, &mut open);
            }
        });
        if let Some(tab) = open {
            self.tab = tab;
        }

        ui.add_space(8.0);
        card(ui, "Signal path", |ui| {
            signal_row(
                ui,
                "Mic",
                if self.wants_rta() {
                    "WING input → WING network RTA → this app"
                } else {
                    "WING input → USB audio → this app"
                },
            );
            signal_row(ui, "Pink noise", "WING oscillator → PA");
            signal_row(ui, "Correction", "this app → WING 31-band GEQ");
            ui.add_space(4.0);
            ui.label(
                RichText::new(if self.wants_rta() {
                    "Only the WING's network connection is used for measurement. The Mac can \
                         be anywhere on the same network; no USB cable and no one needs to stay \
                         in the room."
                } else {
                    "Measure, apply, measure again — repeat until the response is flat or \
                         matches the goal."
                })
                .size(10.5)
                .color(MUTED),
            );
        });

        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "Console writes only happen after confirmation. A full snapshot is saved first \
                 and verified afterwards.",
            )
            .size(10.0)
            .color(MUTED),
        );
    }

    fn next_step(&self) -> NextStep {
        if self.measure_state.active() {
            return NextStep {
                title: "Measurement in progress",
                detail: self.measure_state_text(),
                button: "View measurement",
                action: NextAction::Measure,
            };
        }
        if self.identity.is_none() {
            return NextStep {
                title: "Connect your WING",
                detail: "Enter the console's IP address, or discover it on the local network."
                    .into(),
                button: "Open setup",
                action: NextAction::Setup,
            };
        }
        if !self.input_ready() {
            if self.wants_rta() {
                return NextStep {
                    title: "Waiting for the WING network RTA",
                    detail: "The app reads the console RTA over the network. Check the WING \
                             connection, then confirm the mic input channel in Setup."
                        .into(),
                    button: "Open setup",
                    action: NextAction::Setup,
                };
            }
            let device = self
                .settings
                .audio_device
                .as_ref()
                .and_then(|id| self.devices.iter().find(|d| &d.id == id))
                .map(|d| (d.name.clone(), is_wing_audio_device(d)));
            return match device {
                Some((name, true)) => NextStep {
                    title: "Start the WING USB input",
                    detail: format!("Open the WING USB input ({name}) for capture."),
                    button: "Start capture",
                    action: NextAction::StartAudio,
                },
                Some((name, false)) => NextStep {
                    title: "Start the microphone",
                    detail: format!("Open {name} for capture."),
                    button: "Start capture",
                    action: NextAction::StartAudio,
                },
                None => NextStep {
                    title: "Choose the WING USB input",
                    detail: "Select the measurement input in Setup.".into(),
                    button: "Open setup",
                    action: NextAction::Setup,
                },
            };
        }
        if self.destination.is_none() || self.geq_slot.is_none() || self.geq_current.is_none() {
            return NextStep {
                title: "Choose what to correct",
                detail: "Select the strip and GEQ slot, then read the current curve.".into(),
                button: "Open setup",
                action: NextAction::Setup,
            };
        }
        if !self.measurement_usable {
            return if self.measurement.is_some() {
                NextStep {
                    title: "Measure again",
                    detail: "The last measurement failed its quality checks. Check the input \
                             level and try again."
                        .into(),
                    button: "Open measure",
                    action: NextAction::Measure,
                }
            } else {
                NextStep {
                    title: "Measure the room",
                    detail: "The WING plays pink noise while its USB microphone input captures \
                             the room. Keep the room quiet."
                        .into(),
                    button: "Open measure",
                    action: NextAction::Measure,
                }
            };
        }
        if self.last_receipt.is_some() {
            return NextStep {
                title: "Verify the result",
                detail: format!(
                    "The correction was written and verified. Measure again to see whether the \
                     room now matches {}.",
                    self.goal_label()
                ),
                button: "Open measure",
                action: NextAction::Measure,
            };
        }
        if let Some(proposal) = &self.proposal {
            return NextStep {
                title: "Apply the correction",
                detail: format!(
                    "{} bands · RMS {:.2} → {:.2} dB. Review every change before writing toward \
                     {}.",
                    proposal.bands_changed,
                    proposal.rms_error_before_db,
                    proposal.rms_error_after_db,
                    self.goal_label()
                ),
                button: "Review & apply",
                action: NextAction::Tune,
            };
        }
        NextStep {
            title: "Generate a correction",
            detail: format!(
                "Turn this measurement into a constrained 31-band GEQ change toward {}.",
                self.goal_label()
            ),
            button: "Generate correction",
            action: NextAction::Generate,
        }
    }

    fn auto_tune_card(&mut self, ui: &mut egui::Ui) {
        let run = self.auto_run.as_ref().map(|r| {
            (
                r.phase,
                r.pass,
                r.max_passes,
                r.baseline_rms,
                r.last_rms,
                r.summary.clone(),
            )
        });
        match run {
            Some((phase, pass, max_passes, _baseline, last, _summary)) if phase.running() => {
                highlight_card(ui, |ui| {
                    ui.label(
                        RichText::new("AUTOMATIC ROOM TUNE")
                            .size(9.5)
                            .strong()
                            .color(ACCENT),
                    );
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(16.0));
                        ui.label(RichText::new(phase.label()).size(16.0).strong().color(TEXT));
                    });
                    ui.label(
                        RichText::new(format!(
                            "Pass {} of {} · {} · the oscillator and console are controlled by the \
                             app",
                            pass.max(1),
                            max_passes,
                            last.map(|v| format!("RMS {v:.2} dB"))
                                .unwrap_or_else(|| "measuring".into())
                        ))
                        .size(11.0)
                        .color(MUTED),
                    );
                    ui.add_space(8.0);
                    if ui
                        .add(egui::Button::new("Stop automatic tune").fill(DANGER))
                        .clicked()
                    {
                        self.stop_auto_tune();
                    }
                });
            }
            Some((phase, _pass, _max, baseline, last, summary)) => {
                let color = if phase == AutoPhase::Done { OK } else { WARN };
                highlight_card(ui, |ui| {
                    ui.label(
                        RichText::new(if phase == AutoPhase::Done {
                            "ROOM TUNED"
                        } else {
                            "AUTOMATIC TUNE STOPPED"
                        })
                        .size(9.5)
                        .strong()
                        .color(color),
                    );
                    ui.label(RichText::new(phase.label()).size(16.0).strong().color(TEXT));
                    ui.label(RichText::new(&summary).size(11.5).color(MUTED));
                    if let (Some(before), Some(after)) = (baseline, last) {
                        ui.label(
                            RichText::new(format!("RMS error {before:.2} → {after:.2} dB"))
                                .size(11.0)
                                .color(TEXT),
                        );
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if phase == AutoPhase::Done && ui.button("Review tune").clicked() {
                            self.tab = Tab::Tune;
                        }
                        if ui
                            .add_enabled(self.can_auto_tune(), accent_button("Run again"))
                            .clicked()
                        {
                            self.confirm = Some(Confirm::AutoTune);
                        }
                    });
                });
            }
            None => {
                card(ui, "Automatic room tune", |ui| {
                    ui.label(
                        RichText::new(
                            "Hands-off: the app sets the mic gain, raises the WING pink noise, \
                             measures, writes the GEQ, verifies the result, and repeats until the \
                             room matches the goal. You can leave the room; macOS notifies you \
                             when it is done.",
                        )
                        .size(11.0)
                        .color(TEXT),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Passes");
                        let response = ui.add(
                            egui::DragValue::new(&mut self.settings.auto_passes)
                                .range(1..=5)
                                .speed(0.2),
                        );
                        if response.changed() {
                            self.persist_settings();
                        }
                        ui.label(
                            RichText::new("Stops early when the response is within 1 dB RMS or no longer improves.")
                                .size(10.5)
                                .color(MUTED),
                        );
                    });
                    ui.add_space(8.0);
                    if ui
                        .add_enabled(self.can_auto_tune(), accent_button("Start automatic tune"))
                        .clicked()
                    {
                        self.confirm = Some(Confirm::AutoTune);
                    }
                    if !self.can_auto_tune() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            checklist(ui, "WING network", self.identity.is_some());
                            checklist(ui, "RTA stream", self.rta_frame.is_some());
                            checklist(ui, "GEQ read", self.geq_current.is_some());
                            checklist(ui, "Destination", self.destination.is_some());
                        });
                    } else {
                        ui.label(
                            RichText::new(
                                "One confirmation arms the whole run. Snapshot and write verification \
                                 stay on for every GEQ pass.",
                            )
                            .size(10.0)
                            .color(MUTED),
                        );
                    }
                });
            }
        }
    }
}

fn signal_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [76.0, 18.0],
            egui::Label::new(RichText::new(label).size(10.5).color(MUTED)),
        );
        ui.label(RichText::new(value).size(11.0).color(TEXT));
    });
}

fn progress_row(
    ui: &mut egui::Ui,
    number: usize,
    title: &str,
    detail: &str,
    ok: bool,
    tab: Tab,
    open: &mut Option<Tab>,
) {
    ui.horizontal(|ui| {
        let (badge, _) = ui.allocate_exact_size(Vec2::new(22.0, 22.0), Sense::hover());
        if ok {
            ui.painter()
                .circle_filled(badge.center(), 9.0, OK.gamma_multiply(0.25));
        }
        ui.painter().text(
            badge.center(),
            Align2::CENTER_CENTER,
            if ok {
                "✓".to_string()
            } else {
                number.to_string()
            },
            FontId::proportional(11.0),
            if ok { OK } else { MUTED },
        );
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(11.5).strong().color(TEXT));
            ui.label(RichText::new(detail).size(10.5).color(MUTED));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button("Open").clicked() {
                *open = Some(tab);
            }
        });
    });
}
