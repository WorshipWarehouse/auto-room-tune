use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn top_bar(&mut self, ui: &mut egui::Ui) {
        // Equal columns are reliable inside a horizontal panel: a nested
        // right-to-left layout in a horizontal row otherwise collapses to the
        // current cursor and paints the status chips over the subtitle.
        ui.columns(2, |cols| {
            cols[0].horizontal_centered(|ui| {
                ui.label(RichText::new("WING").size(17.0).strong().color(ACCENT));
                ui.label(RichText::new("AutoEQ").size(17.0).strong().color(TEXT));
                ui.add_space(10.0);
                ui.label(
                    RichText::new("Room tuning for Behringer WING")
                        .size(10.5)
                        .color(MUTED),
                );
            });
            cols[1].with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                if let Some(id) = &self.identity {
                    status_chip(ui, true, format!("{} · {}", short(&id.name, 20), id.host));
                    ui.add_space(12.0);
                }
                if self.identity.is_none() {
                    status_chip(ui, false, "WING disconnected".into());
                } else if self.wants_rta() {
                    let recent = self
                        .rta_last_seen
                        .map(|t| t.elapsed() < std::time::Duration::from_secs(1))
                        .unwrap_or(false);
                    status_chip(
                        ui,
                        recent,
                        if recent {
                            format!("WING RTA · CH{} · wireless", self.settings.mic_channel)
                        } else {
                            "WING RTA · waiting".into()
                        },
                    );
                } else {
                    status_chip(
                        ui,
                        self.audio_status.running,
                        if self.audio_status.running {
                            let wing = self
                                .audio_status
                                .device_name
                                .to_lowercase()
                                .contains("wing");
                            format!(
                                "{} · {} Hz",
                                if wing {
                                    "WING USB".to_string()
                                } else {
                                    short(&self.audio_status.device_name, 24)
                                },
                                self.audio_status.sample_rate
                            )
                        } else {
                            "Audio stopped".into()
                        },
                    );
                }
            });
        });
    }

    pub(crate) fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(14.0);
        ui.label(RichText::new("WORKSPACE").size(9.5).strong().color(MUTED));
        ui.add_space(8.0);

        let mut chosen = None;
        for (tab, label) in Tab::all() {
            if nav_item(ui, label, self.tab == tab, self.tab_dot(tab)).clicked() {
                chosen = Some(tab);
            }
            ui.add_space(2.0);
        }
        if let Some(tab) = chosen {
            self.tab = tab;
        }

        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.add_space(14.0);
            ui.label(
                RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                    .size(9.5)
                    .color(MUTED),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new("Console writes are confirmed,\nsnapshotted and verified.")
                    .size(9.5)
                    .color(MUTED),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let write = self.write_activity();
                ui.label(
                    RichText::new("●")
                        .size(9.0)
                        .color(if write { WARN } else { OK }),
                );
                ui.label(
                    RichText::new(if write { "WRITE SESSION" } else { "READ-ONLY" })
                        .size(9.5)
                        .strong()
                        .color(if write { WARN } else { OK }),
                );
            });
        });
    }

    pub(crate) fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(self.measure_state_text()).size(10.5).color(
                if self.measure_state.active() {
                    ACCENT
                } else {
                    MUTED
                },
            ));
            let toast = self.toast.clone();
            if let Some((message, is_error)) = &toast {
                ui.separator();
                ui.label(RichText::new(message).size(10.5).color(if *is_error {
                    DANGER
                } else {
                    OK
                }));
                if ui.small_button("Dismiss").clicked() {
                    self.toast = None;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.wants_rta() {
                    if let Some(frame) = self.rta_frame.as_ref() {
                        ui.label(
                            RichText::new(format!("WING RTA input {:>6.1} dB", frame.input_db))
                                .size(10.5)
                                .color(MUTED),
                        );
                    }
                } else if let Some(level) = self.frame.as_ref() {
                    ui.label(
                        RichText::new(format!(
                            "{:>6.1} dBFS   peak {:>5.1} dBFS{}",
                            level.broadband[3],
                            20.0 * level.peak.max(1e-9).log10(),
                            if level.clipped { "   CLIP" } else { "" }
                        ))
                        .size(10.5)
                        .color(if level.clipped { DANGER } else { MUTED }),
                    );
                }
            });
        });
    }

    pub(crate) fn measure_state_text(&self) -> String {
        match &self.measure_state {
            MeasureState::Idle => match &self.measurement {
                Some(m) if self.measurement_usable => {
                    format!("Ready · {:.1} s measurement", m.duration_s)
                }
                Some(_) => "Measurement rejected".into(),
                None => "Ready".into(),
            },
            MeasureState::Starting => "Preparing measurement…".into(),
            MeasureState::AwaitingSignal { .. } => {
                if self.wants_rta() {
                    "Waiting for the WING RTA…".into()
                } else {
                    "Waiting for signal…".into()
                }
            }
            MeasureState::Capturing { session, .. } => {
                let p = session.progress();
                format!("Measuring {:.1} / {:.1} s", p.elapsed_s, p.required_s)
            }
        }
    }

    pub(crate) fn write_activity(&self) -> bool {
        self.osc_started || self.awaiting_apply
    }

    fn tab_dot(&self, tab: Tab) -> Color32 {
        match tab {
            Tab::Setup => {
                if self.identity.is_some() && self.audio_status.running {
                    OK
                } else {
                    MUTED
                }
            }
            Tab::Measure => {
                if self.measure_state.active() {
                    ACCENT
                } else if self.measurement_usable {
                    OK
                } else {
                    MUTED
                }
            }
            Tab::Tune => {
                if self.last_receipt.is_some() {
                    OK
                } else if self.proposal.is_some() || self.measurement_usable {
                    ACCENT
                } else {
                    MUTED
                }
            }
            _ => MUTED,
        }
    }
}

fn nav_item(ui: &mut egui::Ui, label: &str, selected: bool, dot: Color32) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 6.0, Color32::from_rgb(23, 45, 44));
        painter.rect_filled(
            Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 7.0), Vec2::new(3.0, 18.0)),
            1.5,
            ACCENT,
        );
    } else if response.hovered() {
        painter.rect_filled(rect, 6.0, PANEL_ALT);
    }
    painter.circle_filled(Pos2::new(rect.left() + 14.0, rect.center().y), 3.0, dot);
    painter.text(
        Pos2::new(rect.left() + 26.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        if selected { TEXT } else { MUTED },
    );
    response.on_hover_cursor(CursorIcon::PointingHand)
}
