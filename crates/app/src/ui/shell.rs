use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(PANEL)
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(RichText::new("WING").size(18.0).strong().color(ACCENT));
                    ui.label(RichText::new("AutoEQ").size(18.0).strong().color(TEXT));
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("system response → 31-band GEQ")
                            .size(11.0)
                            .color(MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        status_chip(
                            ui,
                            self.audio_status.running,
                            if self.audio_status.running {
                                format!(
                                    "{} · {} Hz · ch {}",
                                    short(&self.audio_status.device_name, 24),
                                    self.audio_status.sample_rate,
                                    self.audio_status.channel + 1
                                )
                            } else {
                                "Audio stopped".into()
                            },
                        );
                        ui.add_space(8.0);
                        status_chip(
                            ui,
                            self.identity.is_some(),
                            match &self.identity {
                                Some(id) => format!("{} · {}", id.name, id.host),
                                None => "WING disconnected".into(),
                            },
                        );
                        if self.write_activity() {
                            ui.label(
                                RichText::new("WRITE SESSION")
                                    .size(10.0)
                                    .color(WARN)
                                    .strong(),
                            );
                        } else {
                            ui.label(RichText::new("READ-ONLY").size(10.0).color(MUTED).strong());
                        }
                    });
                });
            });
    }

    pub(crate) fn nav_bar(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(PANEL_ALT)
            .inner_margin(egui::Margin::symmetric(14, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("WORKSPACE").size(10.0).color(MUTED));
                    ui.add_space(6.0);
                    for (tab, label) in Tab::all() {
                        let selected = self.tab == tab;
                        let response = ui.add_sized(
                            [132.0, 30.0],
                            egui::Button::selectable(selected, RichText::new(label).size(13.0)),
                        );
                        if response.clicked() {
                            self.tab = tab;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("31-band GEQ  ·  log-frequency target matching")
                                .size(10.0)
                                .color(MUTED),
                        );
                    });
                });
            });
    }

    pub(crate) fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(PANEL)
            .inner_margin(egui::Margin::symmetric(14, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(self.measure_state_text()).size(11.0).color(
                        if self.measure_state.active() {
                            ACCENT
                        } else {
                            MUTED
                        },
                    ));
                    ui.separator();
                    if let Some((message, is_error)) = &self.toast {
                        let color = if *is_error { DANGER } else { OK };
                        ui.label(RichText::new(message).size(11.0).color(color));
                    } else {
                        ui.label(
                            RichText::new("No console writes occur without confirmation.")
                                .size(11.0)
                                .color(MUTED),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some((_, is_error)) = &self.toast {
                            let _ = is_error;
                            if ui.small_button("×").clicked() {
                                self.toast = None;
                            }
                        }
                        if let Some(level) = self.frame.as_ref() {
                            ui.label(
                                RichText::new(format!(
                                    "{:>6.1} dBFS   peak {:>5.1} dBFS{}",
                                    level.broadband[3],
                                    20.0 * level.peak.max(1e-9).log10(),
                                    if level.clipped { "  CLIP" } else { "" }
                                ))
                                .size(11.0)
                                .color(if level.clipped {
                                    DANGER
                                } else {
                                    MUTED
                                }),
                            );
                        }
                    });
                });
            });
    }

    pub(crate) fn measure_state_text(&self) -> String {
        match &self.measure_state {
            MeasureState::Idle => match &self.measurement {
                Some(m) if self.measurement_usable => {
                    format!("Measurement ready · {:.1} s", m.duration_s)
                }
                Some(_) => "Measurement rejected".into(),
                None => "Idle".into(),
            },
            MeasureState::Starting => "Preparing measurement…".into(),
            MeasureState::AwaitingSignal { .. } => "Waiting for signal…".into(),
            MeasureState::Capturing { session, .. } => {
                let p = session.progress();
                format!("Measuring {:.1} / {:.1} s", p.elapsed_s, p.required_s)
            }
        }
    }

    pub(crate) fn write_activity(&self) -> bool {
        self.osc_started || self.awaiting_apply
    }
}
