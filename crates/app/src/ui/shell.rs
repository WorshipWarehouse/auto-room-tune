use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.columns(2, |cols| {
            cols[0].horizontal_centered(|ui| {
                brand_mark(ui);
                ui.add_space(4.0);
                ui.label(RichText::new("WING").size(18.0).strong().color(ACCENT));
                ui.label(RichText::new("AUTO EQ").size(18.0).strong().color(TEXT));
                ui.add_space(12.0);
                let (line, _) = ui.allocate_exact_size(Vec2::new(1.0, 18.0), Sense::hover());
                ui.painter().rect_filled(line, 0.0, BORDER);
                ui.add_space(10.0);
                ui.label(
                    RichText::new("WIRELESS ROOM TUNING")
                        .size(9.0)
                        .strong()
                        .color(MUTED),
                );
            });
            cols[1].with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(6.0);
                if let Some(id) = &self.identity {
                    status_chip(ui, true, format!("{} · {}", short(&id.name, 18), id.host));
                    ui.add_space(8.0);
                } else {
                    status_chip(ui, false, "NO CONSOLE".into());
                }
                if self.identity.is_none() {
                    // The empty side keeps the layout balanced at narrow widths.
                } else if self.wants_rta() {
                    let recent = self
                        .rta_last_seen
                        .map(|t| t.elapsed() < std::time::Duration::from_secs(1))
                        .unwrap_or(false);
                    status_chip(
                        ui,
                        recent,
                        if recent {
                            format!("RTA LIVE · CH{}", self.settings.mic_channel)
                        } else {
                            "RTA WAITING".into()
                        },
                    );
                } else {
                    status_chip(
                        ui,
                        self.audio_status.running,
                        if self.audio_status.running {
                            "USB INPUT LIVE".into()
                        } else {
                            "USB INPUT OFF".into()
                        },
                    );
                }
                if self.identity.is_some() {
                    if let Some(frame) = self.rta_frame.as_ref() {
                        ui.add_space(8.0);
                        input_meter(ui, frame.input_db, "MIC");
                    }
                }
            });
        });
    }

    pub(crate) fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(16.0);
        ui.label(RichText::new("TUNE A ROOM").size(9.0).strong().color(MUTED));
        ui.label(
            RichText::new("Guided console setup")
                .size(10.0)
                .color(MUTED),
        );
        ui.add_space(14.0);

        let ready = [
            self.identity.is_some(),
            self.measurement_usable,
            self.last_receipt.is_some(),
        ]
        .into_iter()
        .filter(|ready| *ready)
        .count();
        ui.label(
            RichText::new(format!("{ready} of 3 steps ready"))
                .size(9.5)
                .color(if ready == 3 { OK } else { MUTED }),
        );
        ui.add_space(8.0);

        let mut chosen = None;
        for (tab, step, label) in [
            (Tab::Start, "◆", "Room tune"),
            (Tab::Setup, "1", "Connect"),
            (Tab::Measure, "2", "Measure"),
            (Tab::Tune, "3", "Review"),
            (Tab::History, "≡", "History"),
        ] {
            if nav_item(ui, step, label, self.tab == tab, self.tab_state(tab)).clicked() {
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
                    .size(8.5)
                    .color(MUTED),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let write = self.write_activity();
                ui.label(
                    RichText::new("●")
                        .size(9.0)
                        .color(if write { WARN } else { OK }),
                );
                ui.label(
                    RichText::new(if write {
                        "WRITE SESSION"
                    } else {
                        "SAFE WRITES"
                    })
                    .size(9.0)
                    .strong()
                    .color(if write { WARN } else { OK }),
                );
            });
            ui.label(
                RichText::new("snapshot · verify · undo")
                    .size(9.0)
                    .color(MUTED),
            );
            ui.add_space(10.0);

            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 82.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, 5.0, PANEL_ALT);
            painter.rect_stroke(
                rect,
                5.0,
                Stroke::new(1.0, BORDER),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.left_top() + Vec2::new(11.0, 10.0),
                Align2::LEFT_TOP,
                "WING LINK",
                FontId::proportional(8.0),
                MUTED,
            );
            let online = self.identity.is_some();
            painter.circle_filled(
                Pos2::new(rect.left() + 15.0, rect.top() + 36.0),
                3.5,
                if online { OK } else { DANGER },
            );
            painter.text(
                Pos2::new(rect.left() + 24.0, rect.top() + 36.0),
                Align2::LEFT_CENTER,
                if online {
                    if self.wants_rta() {
                        "Wireless"
                    } else {
                        "USB audio"
                    }
                } else {
                    "Offline"
                },
                FontId::proportional(11.0),
                if online { TEXT } else { MUTED },
            );
            painter.text(
                Pos2::new(rect.left() + 11.0, rect.top() + 54.0),
                Align2::LEFT_TOP,
                self.identity
                    .as_ref()
                    .map(|id| short(&format!("{} · {}", id.name, id.host), 25))
                    .unwrap_or_else(|| "Connect in Setup".into()),
                FontId::proportional(9.0),
                MUTED,
            );
        });
    }

    pub(crate) fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(self.measure_state_text()).size(10.0).color(
                if self.measure_state.active() {
                    ACCENT
                } else {
                    MUTED
                },
            ));
            let toast = self.toast.clone();
            if let Some((message, is_error)) = &toast {
                ui.separator();
                ui.label(RichText::new(message).size(10.0).color(if *is_error {
                    DANGER
                } else {
                    OK
                }));
                if ui.small_button("Dismiss").clicked() {
                    self.toast = None;
                }
            }
            if self.identity.is_some() {
                ui.separator();
                let input = if self.wants_rta() {
                    format!("MIC CH{}", self.settings.mic_channel)
                } else {
                    "USB INPUT".into()
                };
                let fx = self
                    .geq_slot
                    .map(|slot| format!("FX{slot}"))
                    .unwrap_or_else(|| "GEQ".into());
                let analyser = if self.wants_rta() {
                    "WING RTA"
                } else {
                    "ANALYSER"
                };
                ui.label(
                    RichText::new(format!("{input}  ▸  {analyser}  ▸  {fx}  ▸  MAIN"))
                        .size(9.0)
                        .color(MUTED),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.wants_rta() {
                    if let Some(frame) = self.rta_frame.as_ref() {
                        ui.label(
                            RichText::new(format!("WING RTA {:>6.1} dB", frame.input_db))
                                .size(10.0)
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
                        .size(10.0)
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

    fn tab_state(&self, tab: Tab) -> Color32 {
        match tab {
            Tab::Start => {
                if self.can_auto_tune() {
                    ACCENT
                } else {
                    MUTED
                }
            }
            Tab::Setup => {
                if self.identity.is_some() && self.input_ready() {
                    OK
                } else if self.identity.is_some() {
                    WARN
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
            Tab::History => MUTED,
        }
    }
}

fn nav_item(
    ui: &mut egui::Ui,
    step: &str,
    label: &str,
    selected: bool,
    state: Color32,
) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 5.0, Color32::from_rgb(0, 38, 42));
        painter.rect_filled(
            Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 8.0), Vec2::new(2.5, 22.0)),
            1.0,
            ACCENT,
        );
    } else if response.hovered() {
        painter.rect_filled(rect, 5.0, PANEL_ALT);
    }
    painter.circle_filled(
        Pos2::new(rect.left() + 16.0, rect.center().y),
        9.0,
        if selected {
            ACCENT.gamma_multiply(0.22)
        } else {
            Color32::from_rgb(27, 33, 40)
        },
    );
    painter.text(
        Pos2::new(rect.left() + 16.0, rect.center().y),
        Align2::CENTER_CENTER,
        step,
        FontId::proportional(10.0),
        if selected { ACCENT } else { MUTED },
    );
    painter.text(
        Pos2::new(rect.left() + 32.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.0),
        if selected { TEXT } else { MUTED },
    );
    painter.circle_filled(Pos2::new(rect.right() - 13.0, rect.center().y), 2.8, state);
    response.on_hover_cursor(CursorIcon::PointingHand)
}
