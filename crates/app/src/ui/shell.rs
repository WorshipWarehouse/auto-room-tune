use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.columns(2, |cols| {
            cols[0].horizontal_centered(|ui| {
                ui.add(egui::Image::from_texture((
                    self.brand_icon.id(),
                    Vec2::splat(32.0),
                )));
                ui.add_space(8.0);
                // WING's yellow name plate, black lettering: the console's most
                // recognisable header element.
                let (plate, _) = ui.allocate_exact_size(Vec2::new(52.0, 24.0), Sense::hover());
                ui.painter().rect_filled(plate, RADIUS_CONTROL, ACCENT);
                ui.painter().text(
                    plate.center(),
                    Align2::CENTER_CENTER,
                    "WING",
                    FontId::proportional(15.0),
                    BG,
                );
                ui.add_space(8.0);
                ui.label(RichText::new("AUTO EQ").size(18.0).strong().color(TEXT));
            });
            cols[1].with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(4.0);
                if self.identity.is_some() {
                    if let Some(frame) = self.rta_frame.as_ref() {
                        input_meter(ui, frame.input_db, "MIC");
                        ui.add_space(6.0);
                    }
                }
                if let Some(id) = &self.identity {
                    if self.wants_rta() {
                        let live = self.rta_live();
                        status_chip(
                            ui,
                            live,
                            if live {
                                "HEARING THE ROOM".into()
                            } else {
                                "MIC IDLE".into()
                            },
                        );
                    } else {
                        status_chip(
                            ui,
                            self.audio_status.running,
                            if self.audio_status.running {
                                "USB MIC LIVE".into()
                            } else {
                                "USB MIC OFF".into()
                            },
                        );
                    }
                    ui.add_space(6.0);
                    status_chip(ui, true, format!("{} · {}", short(&id.name, 16), id.host));
                } else {
                    status_chip(ui, false, "NO CONSOLE".into());
                }
            });
        });
    }

    pub(crate) fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(18.0);
        ui.label(
            RichText::new("WING Auto EQ")
                .size(14.0)
                .strong()
                .color(TEXT),
        );
        ui.add_space(2.0);
        ui.label(RichText::new("Guided room tuning").size(11.0).color(MUTED));
        ui.add_space(18.0);

        let connect_done = self.identity.is_some() && self.input_ready();
        let measure_done = self.measurement_usable;
        let fix_done = self.last_receipt.is_some();
        let done = [connect_done, measure_done, fix_done]
            .into_iter()
            .filter(|done| *done)
            .count();

        progress_meter(ui, done, 3);
        ui.add_space(6.0);
        ui.label(
            RichText::new(match done {
                0 => "Nothing done yet".to_string(),
                3 => "All three steps done".to_string(),
                n => format!("{n} of 3 steps done"),
            })
            .size(10.5)
            .color(if done == 3 { OK } else { MUTED }),
        );
        ui.add_space(14.0);

        let mut chosen = None;
        for (tab, badge, label, detail, is_done) in [
            (Tab::Start, "◆", "Start here", "What to do next", false),
            (Tab::Setup, "1", "Connect", "Console and mic", connect_done),
            (
                Tab::Measure,
                "2",
                "Measure",
                "Listen to the room",
                measure_done,
            ),
            (Tab::Tune, "3", "Fix it", "Review and apply", fix_done),
            (Tab::History, "≡", "History", "Undo or compare", false),
        ] {
            // A finished step needs no colour dot: the tick already says it.
            let state = match tab {
                Tab::Start | Tab::History => None,
                _ if is_done => None,
                _ => Some(self.tab_state(tab)),
            };
            if nav_item(ui, badge, label, detail, self.tab == tab, is_done, state).clicked() {
                chosen = Some(tab);
            }
            ui.add_space(3.0);
        }
        if let Some(tab) = chosen {
            self.tab = tab;
        }

        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.add_space(14.0);
            ui.label(
                RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                    .size(9.5)
                    .color(MUTED),
            );
            ui.add_space(8.0);
            // A wrapped label, not hint(): inside a bottom-up sidebar layout a
            // nested allocate_ui measures its height before wrapping and the
            // third line paints over the version number underneath.
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Every change is backed up first. Nothing is written without your OK.",
                    )
                    .size(TYPE_SMALL)
                    .color(MUTED),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
            ui.add_space(10.0);

            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 76.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, RADIUS_CARD, PANEL_ALT);
            painter.rect_stroke(
                rect,
                RADIUS_CARD,
                Stroke::new(1.0, BORDER),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.left_top() + Vec2::new(12.0, 10.0),
                Align2::LEFT_TOP,
                "CONSOLE",
                FontId::proportional(9.0),
                MUTED,
            );
            let online = self.identity.is_some();
            painter.circle_filled(
                Pos2::new(rect.left() + 16.0, rect.top() + 36.0),
                3.5,
                if online { OK } else { DANGER },
            );
            painter.text(
                Pos2::new(rect.left() + 25.0, rect.top() + 36.0),
                Align2::LEFT_CENTER,
                if online { "Connected" } else { "Not connected" },
                FontId::proportional(12.0),
                if online { TEXT } else { MUTED },
            );
            painter.text(
                Pos2::new(rect.left() + 12.0, rect.top() + 52.0),
                Align2::LEFT_TOP,
                self.identity
                    .as_ref()
                    .map(|id| short(&format!("{} · {}", id.name, id.host), 26))
                    .unwrap_or_else(|| "Set it up in Connect".into()),
                FontId::proportional(10.0),
                MUTED,
            );
        });
    }

    pub(crate) fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            // On Measure the capture card owns the status; repeating it here
            // would put the same sentence on screen twice.
            if !self.measure_state.active() || self.tab != Tab::Measure {
                ui.label(RichText::new(self.measure_state_text()).size(11.0).color(
                    if self.measure_state.active() {
                        ACCENT
                    } else {
                        MUTED
                    },
                ));
            }
            // A capture keeps the PA playing if the operator leaves Measure, so
            // the stop control lives in the bar that every page shares.
            if self.measure_state.active() && self.tab != Tab::Measure {
                let stop = egui::Button::new(RichText::new("Stop tone").strong().color(BG))
                    .fill(DANGER)
                    .stroke(Stroke::new(1.0, DANGER))
                    .corner_radius(RADIUS_CONTROL)
                    .min_size(Vec2::new(0.0, 24.0));
                if ui.add(stop).clicked() {
                    self.stop_measurement();
                }
            }
            // The same rule applies to an automatic run: the operator can be on
            // any page when the console starts changing, so Stop stays here.
            if self.auto_active() && !matches!(self.tab, Tab::Measure | Tab::Start | Tab::Tune) {
                let stop = egui::Button::new(RichText::new("Stop tune").strong().color(BG))
                    .fill(DANGER)
                    .stroke(Stroke::new(1.0, DANGER))
                    .corner_radius(RADIUS_CONTROL)
                    .min_size(Vec2::new(0.0, 24.0));
                if ui.add(stop).clicked() {
                    self.stop_auto_tune();
                }
            }
            // The destination is the answer to "which output is this about?".
            // It stays visible on every page so a volunteer who jumps to
            // History mid-run never loses track of the speaker being tuned.
            if let (Some(destination), Some(slot)) = (self.destination, self.geq_slot) {
                ui.separator();
                ui.label(
                    RichText::new(format!("{destination} · {}", eq_target_label(slot)))
                        .size(11.0)
                        .color(MUTED),
                );
            }
            let toast = self.toast.clone();
            if let Some((message, is_error)) = &toast {
                ui.separator();
                ui.label(RichText::new(message).size(11.0).color(if *is_error {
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
                            RichText::new(format!("Room mic  {:>5.1} dB", frame.input_db))
                                .size(10.5)
                                .color(MUTED),
                        );
                    }
                    // Signal quality in one word, next to the level that
                    // justifies it: an operator can see at a glance whether a
                    // measurement would be accepted.
                    let live = self.rta_live();
                    ui.label(
                        RichText::new(if live { "signal good" } else { "no signal" })
                            .size(10.5)
                            .color(if live { OK } else { WARN }),
                    );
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
            MeasureState::Idle => {
                if self.spatial_mode {
                    let positions = self
                        .spatial_session
                        .as_ref()
                        .map(|session| session.capture.len())
                        .unwrap_or(0);
                    format!("{positions} seat(s) recorded — one more and the average is ready")
                } else {
                    match &self.measurement {
                        Some(m) if self.measurement_usable => {
                            format!("Last measurement: {:.1} s, quality good", m.duration_s)
                        }
                        Some(_) => "That measurement failed its quality check".into(),
                        None => "Ready when you are".into(),
                    }
                }
            }
            MeasureState::Starting => "Getting ready…".into(),
            MeasureState::AwaitingSignal { .. } => {
                if self.wants_rta() {
                    "Waiting for the console's test tone…".into()
                } else {
                    "Waiting for sound…".into()
                }
            }
            MeasureState::Capturing { session, .. } => {
                let p = session.progress();
                format!("Listening… {:.1} of {:.1} s", p.elapsed_s, p.required_s)
            }
            MeasureState::FloorStarting { .. } => "Getting ready to hear the room…".into(),
            MeasureState::FloorCapturing { session, .. } => {
                let p = session.progress();
                format!(
                    "Hearing the room… {:.1} of {:.1} s",
                    p.elapsed_s, p.required_s
                )
            }
            MeasureState::PreFloorCapturing { session, .. } => {
                let p = session.progress();
                format!(
                    "Measuring the signal-off noise floor… {:.1} of {:.1} s",
                    p.elapsed_s, p.required_s
                )
            }
        }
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
    badge: &str,
    label: &str,
    detail: &str,
    selected: bool,
    done: bool,
    state: Option<Color32>,
) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 52.0), Sense::click());
    let painter = ui.painter();
    if selected {
        // A tinted row with an accent edge, not a solid gold block: the
        // navigator stays calm while the current page is still unmistakable.
        painter.rect_filled(rect, RADIUS_NAV, ACCENT_SOFT);
        painter.rect_filled(
            Rect::from_min_size(
                Pos2::new(rect.left() + 1.0, rect.center().y - 12.0),
                Vec2::new(3.0, 24.0),
            ),
            1.5,
            ACCENT,
        );
    } else if response.hovered() {
        painter.rect_filled(rect, RADIUS_NAV, PANEL_ALT);
    }
    let center = Pos2::new(rect.left() + 20.0, rect.center().y);
    painter.circle_filled(center, 11.0, if selected || done { ACCENT } else { FIELD });
    painter.text(
        center,
        Align2::CENTER_CENTER,
        if done && !selected { "✓" } else { badge },
        FontId::proportional(11.0),
        if selected || done { BG } else { MUTED },
    );
    painter.text(
        Pos2::new(rect.left() + 40.0, rect.center().y - 8.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        TEXT,
    );
    painter.text(
        Pos2::new(rect.left() + 40.0, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        detail,
        FontId::proportional(10.5),
        MUTED,
    );
    // The colour dot only appears while a step is unfinished and it is not the
    // page you are looking at; the tick covers the finished case.
    if let Some(tone) = state {
        let dot = Pos2::new(rect.right() - 12.0, rect.center().y);
        painter.circle_filled(dot, 2.6, tone);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}
