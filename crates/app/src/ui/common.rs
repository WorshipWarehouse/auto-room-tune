use crate::*;
use eframe::egui;
use egui::*;

pub(crate) fn configure_style(ctx: &egui::Context) {
    // The console is a dark surface. Pin the preference so a Mac in light mode
    // does not put light native chrome and popups around a dark app.
    ctx.set_theme(egui::Theme::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = BG;
    visuals.faint_bg_color = PANEL_ALT;
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.override_text_color = Some(TEXT);
    // egui's default caret is pale blue; a blue caret would be the one
    // non-WING colour left in the app.
    visuals.text_cursor.stroke = Stroke::new(2.0, ACCENT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.bg_fill = FIELD;
    visuals.widgets.inactive.weak_bg_fill = PANEL_ALT;
    visuals.widgets.hovered.bg_fill = FIELD_HOVER;
    visuals.widgets.active.bg_fill = ACCENT_DARK;
    visuals.widgets.active.weak_bg_fill = ACCENT_SOFT;
    // Dialogs and menus are WING panels too: warm-bordered, set on the same
    // graphite and rounded like the cards behind them.
    visuals.window_corner_radius = egui::CornerRadius::same(RADIUS_CARD as u8);
    visuals.menu_corner_radius = egui::CornerRadius::same(RADIUS_NAV as u8);
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.window_shadow = egui::Shadow {
        offset: [0, 12],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(160),
    };
    visuals.popup_shadow = egui::Shadow {
        offset: [0, 8],
        blur: 20,
        spread: 0,
        color: Color32::from_black_alpha(140),
    };
    // One radius family for interactive controls: 8 px fields and buttons,
    // with cards at 12 px. Keeping controls on a smaller radius than their
    // container is what makes a rounded interface look drawn rather than
    // inflated.
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(RADIUS_CONTROL as u8);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(RADIUS_CONTROL as u8);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(RADIUS_CONTROL as u8);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(RADIUS_CONTROL as u8);
    ctx.set_visuals(visuals.clone());
    ctx.all_styles_mut(move |style| {
        style.visuals = visuals.clone();
        // One type scale for the whole app. Nine-pixel body copy is what a
        // console skin does; a first-time operator needs readable prose.
        style.text_styles = [
            (egui::TextStyle::Heading, FontId::proportional(20.0)),
            (egui::TextStyle::Body, FontId::proportional(TYPE_BODY)),
            (egui::TextStyle::Monospace, FontId::monospace(12.0)),
            (egui::TextStyle::Button, FontId::proportional(13.0)),
            (egui::TextStyle::Small, FontId::proportional(TYPE_SMALL)),
        ]
        .into_iter()
        .collect();
        style.spacing.item_spacing = Vec2::new(10.0, 10.0);
        style.spacing.button_padding = Vec2::new(18.0, 8.0);
        style.spacing.interact_size.y = 32.0;
        // Airier popups: the default menu padding crowds rounded corners.
        style.spacing.menu_margin = egui::Margin::same(6);
    });
}

// Type scale. Keeping every size here stops a page from inventing a seventh
// body size, which is the fastest way for an interface to look assembled
// rather than designed.
pub(crate) const TYPE_DISPLAY: f32 = 30.0;
pub(crate) const TYPE_TITLE: f32 = 21.0;
pub(crate) const TYPE_HEADING: f32 = 15.0;
pub(crate) const TYPE_BODY: f32 = 13.0;
pub(crate) const TYPE_SMALL: f32 = 11.5;
pub(crate) const TYPE_CAPS: f32 = 10.0;

pub(crate) fn page_header(ui: &mut egui::Ui, eyebrow: Option<&str>, title: &str, subtitle: &str) {
    if let Some(eyebrow) = eyebrow {
        ui.horizontal(|ui| {
            let (rail, _) = ui.allocate_exact_size(Vec2::new(3.0, 13.0), Sense::hover());
            ui.painter().rect_filled(rail, 0.0, ACCENT);
            ui.add_space(3.0);
            ui.label(
                RichText::new(eyebrow.to_uppercase())
                    .size(TYPE_CAPS)
                    .strong()
                    .color(ACCENT),
            );
        });
        ui.add_space(10.0);
    }
    // A full-width 1040 px line reads as a wall; prose is laid out at a
    // comfortable measure while the page itself stays full width.
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width().min(760.0), 0.0),
        Layout::top_down(Align::Min),
        |ui| {
            ui.label(RichText::new(title).size(TYPE_DISPLAY).strong().color(TEXT));
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(RichText::new(subtitle).size(TYPE_BODY + 0.5).color(MUTED))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        },
    );
    ui.add_space(if eyebrow.is_some() { 22.0 } else { 16.0 });
}

/// The single decision a page is asking for. Every guided page opens with one
/// so a first-time operator never has to work out what to press.
pub(crate) fn action_banner(
    ui: &mut egui::Ui,
    kicker: &str,
    title: &str,
    body: &str,
    tone: Color32,
    button: Option<&str>,
) -> bool {
    let mut clicked = false;
    egui::Frame::new()
        .fill(PANEL_ALT)
        .stroke(Stroke::new(1.0, tone.gamma_multiply(0.5)))
        .corner_radius(RADIUS_CARD)
        .inner_margin(egui::Margin::symmetric(24, 22))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(kicker.to_uppercase())
                    .size(TYPE_CAPS)
                    .strong()
                    .color(tone),
            );
            ui.add_space(6.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width().min(720.0), 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.label(RichText::new(title).size(TYPE_TITLE).strong().color(TEXT));
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(RichText::new(body).size(TYPE_BODY).color(MUTED))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                },
            );
            if let Some(label) = button {
                ui.add_space(16.0);
                if ui.add(accent_button(label)).clicked() {
                    clicked = true;
                }
            }
        });
    clicked
}

/// One card in the three-step map on the start page.
pub(crate) fn step_tile(
    ui: &mut egui::Ui,
    number: &str,
    title: &str,
    detail: &str,
    done: bool,
    active: bool,
) -> bool {
    let response = egui::Frame::new()
        .fill(if active { PANEL_ALT } else { PANEL })
        .stroke(Stroke::new(1.0, if active { ACCENT } else { BORDER }))
        .corner_radius(RADIUS_CARD)
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(88.0);
            ui.horizontal(|ui| {
                let (badge, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                ui.painter()
                    .circle_filled(badge.center(), 12.0, if done { ACCENT } else { FIELD });
                ui.painter().text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    if done { "✓" } else { number },
                    FontId::proportional(12.0),
                    if done { BG } else { MUTED },
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(if done {
                        "DONE"
                    } else if active {
                        "NEXT"
                    } else {
                        "LATER"
                    })
                    .size(9.0)
                    .strong()
                    .color(if done {
                        OK
                    } else if active {
                        ACCENT
                    } else {
                        MUTED
                    }),
                );
            });
            ui.add_space(10.0);
            ui.label(RichText::new(title).size(TYPE_HEADING).strong().color(TEXT));
            ui.add(
                egui::Label::new(RichText::new(detail).size(TYPE_SMALL).color(MUTED))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        })
        .response
        .interact(Sense::click());
    if response.hovered() {
        ui.painter().rect_stroke(
            response.rect,
            RADIUS_CARD,
            Stroke::new(1.0, ACCENT.gamma_multiply(0.7)),
            egui::StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response.clicked()
}

pub(crate) fn progress_meter(ui: &mut egui::Ui, done: usize, total: usize) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
    ui.painter().rect_filled(rect, 2.0, FIELD);
    let filled = rect.width() * (done as f32 / total.max(1) as f32);
    if filled > 0.0 {
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(filled, rect.height())),
            2.0,
            ACCENT,
        );
    }
}

pub(crate) fn body_text(ui: &mut egui::Ui, text: &str) {
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width().min(760.0), 0.0),
        Layout::top_down(Align::Min),
        |ui| {
            ui.add(
                egui::Label::new(RichText::new(text).size(TYPE_BODY).color(MUTED))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        },
    );
}

pub(crate) fn hint(ui: &mut egui::Ui, text: &str) {
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width().min(760.0), 0.0),
        Layout::top_down(Align::Min),
        |ui| {
            ui.add(
                egui::Label::new(RichText::new(text).size(TYPE_SMALL).color(MUTED))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        },
    );
}

pub(crate) fn caps(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .size(TYPE_CAPS)
            .strong()
            .color(MUTED),
    );
}

pub(crate) fn panel(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12.0)
        .inner_margin(egui::Margin::same(20))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

pub(crate) fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(RADIUS_CARD)
        .inner_margin(egui::Margin::same(20))
        .show(ui, |ui| {
            // Frame::show otherwise shrinks to the widest child, which left the
            // pages with ragged card edges. Claim the column width so every
            // card lines up at both supported window sizes.
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(3.0, 14.0), Sense::hover());
                ui.painter().rect_filled(rect, 1.5, ACCENT);
                ui.add_space(2.0);
                ui.label(
                    RichText::new(title.to_uppercase())
                        .size(TYPE_SMALL)
                        .strong()
                        .color(TEXT),
                );
            });
            ui.add_space(10.0);
            add(ui);
        });
}

pub(crate) fn highlight_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(PANEL_ALT)
        .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.8)))
        .corner_radius(RADIUS_CARD)
        .inner_margin(egui::Margin::same(22))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

pub(crate) fn accent_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).strong().color(BG))
        .fill(ACCENT)
        .stroke(Stroke::new(1.0, ACCENT))
        .corner_radius(RADIUS_CONTROL)
        .min_size(Vec2::new(0.0, 36.0))
}

/// Destructive filled action. Black lettering keeps 6.6:1 contrast on the red
/// fill; the default warm white was only 2.6:1.
pub(crate) fn danger_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).strong().color(BG))
        .fill(DANGER)
        .stroke(Stroke::new(1.0, DANGER))
        .corner_radius(RADIUS_CONTROL)
        .min_size(Vec2::new(0.0, 34.0))
}

/// Primary action that visibly loses its accent fill when disabled. Calling
/// `add_enabled(false, accent_button(..))` leaves the accent fill in place and
/// makes an unavailable action look clickable.
pub(crate) fn action_button(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let (fill, color) = if enabled {
        (ACCENT, BG)
    } else {
        (PANEL_ALT, MUTED)
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).strong().color(color))
            .fill(fill)
            .stroke(Stroke::new(1.0, if enabled { ACCENT } else { BORDER }))
            .corner_radius(RADIUS_CONTROL)
            .min_size(Vec2::new(0.0, 36.0)),
    )
}

pub(crate) fn status_chip(ui: &mut egui::Ui, ok: bool, text: String) {
    // Allocate the full chip explicitly. Nested layouts inside a right-to-left
    // row can report a zero width, which makes consecutive chips overlap.
    let font = FontId::proportional(10.5);
    let galley = ui.painter().layout_no_wrap(text, font, MUTED);
    let width = 24.0 + galley.size().x;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, RADIUS_PILL, PANEL_ALT);
    painter.rect_stroke(
        rect,
        RADIUS_PILL,
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(
        Pos2::new(rect.left() + 10.0, rect.center().y),
        3.5,
        if ok { OK } else { DANGER },
    );
    painter.galley(
        Pos2::new(rect.left() + 18.0, rect.center().y - galley.size().y / 2.0),
        galley,
        TEXT,
    );
}

pub(crate) fn input_meter(ui: &mut egui::Ui, db: f64, label: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(82.0, 24.0), Sense::hover());
    let painter = ui.painter();
    painter.text(
        Pos2::new(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(8.0),
        MUTED,
    );
    let lit = (((db.clamp(-60.0, 0.0) + 60.0) / 60.0) * 12.0).round() as usize;
    for i in 0..12 {
        let x = rect.left() + 24.0 + i as f32 * 4.5;
        let color = if i < lit {
            if i >= 10 {
                DANGER
            } else if i >= 8 {
                WARN
            } else {
                OK
            }
        } else {
            METER_OFF
        };
        painter.rect_filled(
            Rect::from_min_size(Pos2::new(x, rect.top() + 6.0), Vec2::new(3.0, 12.0)),
            1.0,
            color,
        );
    }
}

pub(crate) fn secondary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).color(TEXT))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, BORDER))
        .min_size(Vec2::new(0.0, 34.0))
}

pub(crate) fn step_card(
    ui: &mut egui::Ui,
    number: usize,
    title: &str,
    subtitle: &str,
    add: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(RADIUS_CARD)
        .inner_margin(egui::Margin::same(20))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (badge, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                ui.painter().circle_filled(badge.center(), 15.0, ACCENT);
                ui.painter().text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    number.to_string(),
                    FontId::proportional(13.0),
                    BG,
                );
                ui.add_space(2.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).size(TYPE_HEADING).strong().color(TEXT));
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(RichText::new(subtitle).size(TYPE_SMALL).color(MUTED))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                });
            });
            ui.add_space(14.0);
            ui.separator();
            ui.add_space(10.0);
            add(ui);
        });
}

pub(crate) fn empty_graph(ui: &mut egui::Ui, title: &str, detail: &str) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(240.0), 430.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, RADIUS_CARD, BG);
    painter.rect_stroke(
        rect,
        RADIUS_CARD,
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        title,
        egui::FontId::proportional(17.0),
        TEXT,
    );
    painter.text(
        rect.center() + Vec2::new(0.0, 24.0),
        egui::Align2::CENTER_CENTER,
        detail,
        egui::FontId::proportional(11.0),
        MUTED,
    );
}

/// One numbered instruction inside a setup step. The badge becomes a check
/// once the instruction is satisfied, so the page reads as a checklist: what is
/// still missing is visible at a glance instead of buried in a form.
pub(crate) fn substep(
    ui: &mut egui::Ui,
    number: usize,
    title: &str,
    done: bool,
    add: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        let (badge, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
        if done {
            ui.painter().circle_filled(badge.center(), 11.0, ACCENT);
            ui.painter().text(
                badge.center(),
                Align2::CENTER_CENTER,
                "✓",
                FontId::proportional(12.0),
                BG,
            );
        } else {
            ui.painter().circle_filled(badge.center(), 11.0, FIELD);
            ui.painter().text(
                badge.center(),
                Align2::CENTER_CENTER,
                number.to_string(),
                FontId::proportional(11.0),
                MUTED,
            );
        }
        ui.add_space(2.0);
        ui.label(
            RichText::new(title)
                .size(TYPE_HEADING - 1.0)
                .strong()
                .color(if done { MUTED } else { TEXT }),
        );
        if done {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("DONE").size(TYPE_CAPS).strong().color(OK));
            });
        }
    });
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.add_space(32.0);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    });
    ui.add_space(8.0);
}

/// A two-line choice card, used when the first decision on a page is worth
/// reading in full rather than compressing into a radio row.
pub(crate) fn option_card(
    ui: &mut egui::Ui,
    width: f32,
    title: &str,
    detail: &str,
    selected: bool,
) -> bool {
    let inner = egui::Frame::new()
        .fill(if selected { FIELD } else { PANEL })
        .stroke(Stroke::new(1.0, if selected { ACCENT } else { BORDER }))
        .corner_radius(RADIUS_CONTROL)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(width - 24.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(TYPE_BODY)
                        .strong()
                        .color(if selected { ACCENT } else { TEXT }),
                );
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(RichText::new(detail).size(TYPE_SMALL).color(MUTED))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                );
            });
        });
    inner
        .response
        .interact(Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

pub(crate) fn stat(ui: &mut egui::Ui, label: &str, value: String) {
    egui::Frame::new()
        .fill(PANEL_ALT)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(RADIUS_CONTROL)
        .inner_margin(egui::Margin::symmetric(12, 7))
        .show(ui, |ui| {
            ui.label(
                RichText::new(label.to_uppercase())
                    .size(8.5)
                    .strong()
                    .color(MUTED),
            );
            ui.label(RichText::new(value).size(13.5).strong().color(TEXT));
        });
}

/// “ · dBA −38.0 · dBC −24.0” for a capture that carries weighted levels, and
/// nothing for an older record that predates them.
pub(crate) fn weighted_level_suffix(quality: &QualityReport) -> String {
    match (quality.level_dba_dbfs, quality.level_dbc_dbfs) {
        (Some(a), Some(c)) => format!(" · dBA {a:.1} · dBC {c:.1}"),
        (Some(a), None) => format!(" · dBA {a:.1}"),
        (None, Some(c)) => format!(" · dBC {c:.1}"),
        (None, None) => String::new(),
    }
}

pub(crate) fn quality_table(ui: &mut egui::Ui, quality: &QualityReport) {
    egui::Grid::new("quality_table")
        .num_columns(2)
        .spacing([18.0, 4.0])
        .show(ui, |ui| {
            for (key, value) in [
                ("Level (Z)", format!("{:.1} dBFS", quality.level_dbfs)),
                (
                    "Level (A)",
                    quality
                        .level_dba_dbfs
                        .map(|level| format!("{level:.1} dBFS"))
                        .unwrap_or_else(|| "not measured".into()),
                ),
                (
                    "Level (C)",
                    quality
                        .level_dbc_dbfs
                        .map(|level| format!("{level:.1} dBFS"))
                        .unwrap_or_else(|| "not measured".into()),
                ),
                ("Peak", format!("{:.3}", quality.peak)),
                ("Stability", format!("{:.2} dB", quality.stability_db)),
                (
                    "Spectral range",
                    format!("{:.1} dB", quality.spectral_range_db),
                ),
                ("Flatness", format!("{:.2} dB", quality.flatness_db)),
                ("Duration", format!("{:.1} s", quality.duration_s)),
                ("Blocks", quality.blocks.to_string()),
                ("Stalled blocks", quality.stalled_blocks.to_string()),
                (
                    "Noise floor",
                    quality
                        .noise_floor_dbfs
                        .map(|level| format!("{level:.1} dBFS"))
                        .unwrap_or_else(|| "not measured".into()),
                ),
                (
                    "SNR (worst band)",
                    match (quality.snr_worst_db, quality.snr_worst_frequency_hz) {
                        (Some(db), Some(frequency)) => {
                            format!("{db:.1} dB at {}", crate::plot::fmt_hz(frequency))
                        }
                        _ => "not measured".into(),
                    },
                ),
                (
                    "SNR (median)",
                    quality
                        .snr_median_db
                        .map(|db| format!("{db:.1} dB"))
                        .unwrap_or_else(|| "not measured".into()),
                ),
            ] {
                ui.label(RichText::new(key).size(10.0).color(MUTED));
                ui.label(RichText::new(value).size(10.5).color(TEXT));
                ui.end_row();
            }
        });
    for issue in &quality.issues {
        ui.label(
            RichText::new(format!("• {}", issue.message()))
                .size(10.5)
                .color(if issue.blocking() { DANGER } else { WARN }),
        );
    }
}

pub(crate) fn checklist(ui: &mut egui::Ui, label: &str, ok: bool) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(if ok { "✓" } else { "○" })
                .size(12.0)
                .color(if ok { OK } else { MUTED }),
        );
        ui.label(
            RichText::new(label)
                .size(11.0)
                .color(if ok { TEXT } else { MUTED }),
        );
    });
}

pub(crate) fn geq_strip(ui: &mut egui::Ui, current: &GeqState, proposed: &GeqState) {
    let height = 96.0;
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(260.0), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, RADIUS_CARD, BG);
    painter.rect_stroke(
        rect,
        RADIUS_CARD,
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let mid = rect.center().y;
    painter.line_segment(
        [
            egui::Pos2::new(rect.left() + 8.0, mid),
            egui::Pos2::new(rect.right() - 8.0, mid),
        ],
        Stroke::new(1.0, GRID_LINE),
    );
    let active = current.kind.band_indices();
    let width = (rect.width() - 16.0) / active.len().max(1) as f32;
    for (pos, &i) in active.iter().enumerate() {
        let x = rect.left() + 8.0 + width * (pos as f32 + 0.5);
        let bar_w = (width * 0.32).max(1.5);
        let scale = (rect.height() / 2.0 - 8.0) / current.kind.max_gain_db() as f32;
        let cur = (current.gains_db[i] as f32 * scale).clamp(-40.0, 40.0);
        let prop = (proposed.gains_db[i] as f32 * scale).clamp(-40.0, 40.0);
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::Pos2::new(x - bar_w - 0.5, (mid - cur).min(mid)),
                egui::Pos2::new(x - 0.5, (mid - cur).max(mid)),
            ),
            0.0,
            GEQ_CURRENT,
        );
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::Pos2::new(x + 0.5, (mid - prop).min(mid)),
                egui::Pos2::new(x + bar_w + 0.5, (mid - prop).max(mid)),
            ),
            0.0,
            if (proposed.gains_db[i] - current.gains_db[i]).abs() > 0.125 {
                ACCENT
            } else {
                GEQ_IDLE
            },
        );
        if pos % 5 == 0 {
            painter.text(
                egui::Pos2::new(x, rect.bottom() - 2.0),
                egui::Align2::CENTER_BOTTOM,
                band_label(i),
                egui::FontId::proportional(8.0),
                MUTED,
            );
        }
    }
    painter.text(
        egui::Pos2::new(rect.left() + 8.0, rect.top() + 4.0),
        egui::Align2::LEFT_TOP,
        "current / proposed",
        egui::FontId::proportional(9.0),
        MUTED,
    );
}

pub(crate) fn sample_curve(curve: &TargetCurve, points: usize) -> Vec<(f64, f64)> {
    geq::log_grid(20.0, 20_000.0, points)
        .into_iter()
        .map(|f| (f, curve.gain_at(f)))
        .collect()
}

pub(crate) fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

pub(crate) fn fmt_date(epoch_s: i64) -> String {
    use time::OffsetDateTime;
    match OffsetDateTime::from_unix_timestamp(epoch_s) {
        Ok(dt) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            dt.year(),
            dt.month() as u8,
            dt.day(),
            dt.hour(),
            dt.minute()
        ),
        Err(_) => epoch_s.to_string(),
    }
}
