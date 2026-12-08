use super::common::*;
use crate::auto_tune::AutoPhase;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn ui_start(&mut self, ui: &mut egui::Ui) {
        let connected = self.identity.is_some();
        let ready = self.can_auto_tune();
        let tuned = self.last_receipt.is_some();
        let running = self
            .auto_run
            .as_ref()
            .map(|run| run.phase.running())
            .unwrap_or(false);

        page_header(
            ui,
            Some("Start here"),
            "Tune your system in three steps",
            "Connect the console, let it listen to the room, then let it fix the sound. \
             You do not need to know anything about EQ to use this.",
        );

        if let Some(pending) = self.pending_apply_recovery.clone() {
            let mut recover = false;
            card(ui, "Finish an interrupted change", |ui| {
                ui.label(
                    RichText::new(format!(
                        "An earlier correction to {} was started but not finished.",
                        crate::eq_target_label(pending.slot)
                    ))
                    .size(TYPE_BODY)
                    .strong()
                    .color(WARN),
                );
                ui.add_space(4.0);
                body_text(
                    ui,
                    "Save a copy of the console state first. Then reconnect the console, pick \
                     the same speaker output, and restore it before tuning again.",
                );
                ui.add_space(10.0);
                if ui.add(accent_button("Save a backup now")).clicked() {
                    recover = true;
                }
            });
            if recover {
                self.recover_pending_apply();
            }
            ui.add_space(12.0);
        }

        // One banner, one button: the page always answers "what do I do now?".
        let mut start = false;
        let mut go = None;
        if running {
            action_banner(
                ui,
                "Tuning now",
                "Sit tight — the app is working",
                "The console is playing a test tone and the app is listening, adjusting and \
                 checking its own work. This panel updates by itself.",
                ACCENT,
                None,
            );
        } else if !connected {
            if action_banner(
                ui,
                "First things first",
                "Let's connect your WING",
                "Put this Mac on the same Wi-Fi or Ethernet network as the console, then enter \
                 its address. The app can look for it too — there are no settings to memorise.",
                ACCENT,
                Some("Connect the WING →"),
            ) {
                go = Some((Tab::Setup, 0));
            }
        } else if !ready {
            let missing = self.first_missing_setup_hint();
            if action_banner(
                ui,
                "Almost there",
                "Three quick checks left",
                &missing,
                ACCENT,
                Some("Finish setup →"),
            ) {
                go = Some((Tab::Setup, self.next_setup_step()));
            }
        } else if tuned {
            if action_banner(
                ui,
                "All done",
                "Your room is tuned",
                "The correction is live on the console. Walk the room and listen; if something \
                 still feels off, run it again — it only takes a few minutes.",
                OK,
                Some("See what changed →"),
            ) {
                go = Some((Tab::Tune, 0));
            }
        } else if action_banner(
            ui,
            "Ready when you are",
            "Let's tune the room",
            "Press start and stay nearby. The console makes a short test tone while the app \
             listens, works out the correction and checks it. Nothing is final, and every \
             change can be undone.",
            ACCENT,
            Some("Start tuning →"),
        ) {
            start = true;
        }
        if let Some((tab, step)) = go {
            self.setup_step = step;
            self.tab = tab;
        }
        if start {
            self.confirm = Some(Confirm::AutoTune);
        }

        if running {
            ui.add_space(12.0);
            self.auto_tune_card(ui);
        }

        ui.add_space(24.0);
        caps(ui, "The three steps");
        ui.add_space(8.0);
        let mut chosen = None;
        ui.columns(3, |cols| {
            if step_tile(
                &mut cols[0],
                "1",
                "Connect",
                "Console and room mic, on the same network.",
                connected,
                !connected,
            ) {
                chosen = Some((Tab::Setup, 0));
            }
            if step_tile(
                &mut cols[1],
                "2",
                "Measure",
                "A short test tone tells the app what the room sounds like.",
                self.measurement_usable,
                connected && !self.measurement_usable,
            ) {
                chosen = Some((Tab::Measure, 0));
            }
            if step_tile(
                &mut cols[2],
                "3",
                "Fix it",
                "Review the correction, apply it, then check it worked.",
                tuned,
                self.measurement_usable && !tuned,
            ) {
                chosen = Some((Tab::Tune, 0));
            }
        });
        if let Some((tab, step)) = chosen {
            self.setup_step = step;
            self.tab = tab;
        }

        ui.add_space(22.0);
        hint(
            ui,
            "New to this? The short version: plug a measurement mic into the console, press \
             Start, and let the app do the rest. Every tweak is saved first, so you can always \
             undo it.",
        );
    }

    /// The Setup sub-page a first-time operator should land on.
    pub(crate) fn next_setup_step(&self) -> usize {
        if self.identity.is_none() {
            0
        } else if !self.input_ready() {
            1
        } else {
            2
        }
    }

    /// Plain-language description of the first thing still missing, so the start
    /// page never sends a beginner into a checklist without a sentence of help.
    pub(crate) fn first_missing_setup_hint(&self) -> String {
        if self.identity.is_none() {
            return "Connect the console first: one address, a few seconds.".into();
        }
        if !self.input_ready() {
            return format!(
                "The console is connected. Next, check that the room mic is plugged into input \
                 CH{} and that its meter moves when you talk.",
                self.settings.mic_channel
            );
        }
        if self.destination.is_none() || self.geq_slot.is_none() {
            return "Last check: choose the speaker output and the EQ the app may adjust.".into();
        }
        if self.geq_current.is_none() {
            return "Almost there — read the speaker EQ so the app knows where it starts.".into();
        }
        "One check is still failing. Setup shows which one, in plain words.".into()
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
                    "● AUTOMATIC TUNE",
                    ACCENT,
                    "HANDS-FREE · WIRELESS",
                    phase.label(),
                    "The app isolates the speaker, listens, corrects and checks its own work. \
                     Other channels and outputs stay muted until the run ends. Stay nearby: \
                     the console has no automatic stop yet.",
                    true,
                );
                ui.add_space(12.0);
                stage_row(ui, phase);
                ui.add_space(10.0);
                let fraction = phase_fraction(phase, pass, max_passes);
                ui.label(
                    RichText::new(format!(
                        "Pass {} of {} · {}",
                        pass.max(1),
                        max_passes,
                        last.map(|v| format!("RMS {v:.2} dB"))
                            .unwrap_or_else(|| format!("{elapsed} s elapsed"))
                    ))
                    .size(11.0)
                    .color(MUTED),
                );
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .fill(ACCENT)
                        .desired_width(ui.available_width()),
                );
                ui.add_space(10.0);
                if ui
                    .add(
                        egui::Button::new(RichText::new("Stop tuning").color(DANGER))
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
                        "● ROOM TUNED"
                    } else {
                        "● AUTOMATIC TUNE STOPPED"
                    },
                    color,
                    if done {
                        "ALL DONE"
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
                            "{} speaker done. Next: Setup → switch to the other speaker, read its \
                             EQ, and tune. The app mutes the other channels for each capture. \
                             Then choose Both and run the center match.",
                            self.settings.pair_side.label()
                        ))
                        .size(10.5)
                        .color(ACCENT),
                    );
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if done && ui.add(accent_button("See what changed")).clicked() {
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
                        "● AUTOMATIC TUNE",
                        ACCENT,
                        "",
                        "The automatic tune needs the network",
                        "The automatic tune listens over the console's network. USB audio can \
                         still take a single manual measurement, but it cannot run the \
                         automatic tune.",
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
                    "● AUTOMATIC TUNE",
                    ACCENT,
                    "ONE CLICK · HANDS-OFF",
                    "Let the app tune the room",
                    "The console plays a test tone. The app sets the level, listens, works \
                     out which frequencies are too loud or too quiet, corrects them and \
                     checks its own work. Stay nearby — the console has no automatic stop yet.",
                    false,
                );
                ui.add_space(12.0);
                let ready = self.can_auto_tune();
                ui.horizontal(|ui| {
                    if ready {
                        if ui.add(accent_button("Start tuning")).clicked() {
                            self.confirm = Some(Confirm::AutoTune);
                        }
                        if ui.add(secondary_button("Review setup")).clicked() {
                            self.tab = Tab::Setup;
                        }
                    } else if ui.add(accent_button("Finish setup")).clicked() {
                        self.setup_step = self.next_setup_step();
                        self.tab = Tab::Setup;
                    }
                });
                if !ready {
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        checklist(ui, "Console connected", self.identity.is_some());
                        checklist(ui, "Mic streaming", self.input_ready());
                        checklist(ui, "Mic checked", self.measurement_identity_confirmed());
                        checklist(ui, "Speaker EQ read", self.geq_current.is_some());
                        checklist(ui, "Target chosen", self.destination.is_some());
                        checklist(ui, "EQ insert matches", self.target_insert_matches());
                        checklist(
                            ui,
                            "No other test tone",
                            self.live_other_oscillator().is_none(),
                        );
                    });
                    ui.label(
                        RichText::new(
                            "Open Setup and clear the items above, then come straight back here.",
                        )
                        .size(10.0)
                        .color(MUTED),
                    );
                } else {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "The app mutes the other channels, captures a noise floor, sets the \
                             level and tunes without further clicks.",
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
                (ACCENT_SOFT, ACCENT)
            } else {
                (PANEL, MUTED)
            };
            egui::Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, if active { ACCENT } else { BORDER }))
                .corner_radius(RADIUS_CONTROL)
                .inner_margin(egui::Margin::symmetric(9, 3))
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
        ui.label(
            RichText::new(kicker)
                .size(TYPE_CAPS)
                .strong()
                .color(kicker_color),
        );
        if !corner.is_empty() {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(corner).size(TYPE_CAPS).strong().color(MUTED));
            });
        }
    });
    ui.add_space(4.0);
    if spinner {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(18.0).color(ACCENT));
            ui.label(RichText::new(title).size(TYPE_TITLE).strong().color(TEXT));
        });
    } else {
        ui.label(RichText::new(title).size(TYPE_TITLE).strong().color(TEXT));
    }
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width().min(720.0), 0.0),
        Layout::top_down(Align::Min),
        |ui| {
            ui.add(
                egui::Label::new(RichText::new(body).size(TYPE_BODY).color(MUTED))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        },
    );
}
