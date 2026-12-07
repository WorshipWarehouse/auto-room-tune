use crate::*;
use eframe::egui;
use egui::*;

pub(crate) fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(9, 12, 16);
    visuals.faint_bg_color = PANEL_ALT;
    visuals.selection.bg_fill = ACCENT_DARK;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.override_text_color = Some(TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(30, 37, 45);
    visuals.widgets.inactive.weak_bg_fill = PANEL_ALT;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 47, 57);
    visuals.widgets.active.bg_fill = ACCENT_DARK;
    ctx.set_visuals(visuals.clone());
    ctx.all_styles_mut(move |style| {
        style.visuals = visuals.clone();
        style.spacing.item_spacing = Vec2::new(10.0, 8.0);
        style.spacing.button_padding = Vec2::new(13.0, 7.0);
        style.spacing.interact_size.y = 28.0;
    });
}

pub(crate) fn page_header(ui: &mut egui::Ui, eyebrow: &str, title: &str, subtitle: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(18.0, 2.0), Sense::hover());
        ui.painter()
            .rect_filled(rect, 1.0, ACCENT.gamma_multiply(0.85));
        ui.label(
            RichText::new(eyebrow.to_uppercase())
                .size(9.5)
                .strong()
                .color(ACCENT),
        );
    });
    ui.add_space(4.0);
    ui.label(RichText::new(title).size(26.0).strong().color(TEXT));
    ui.add(
        egui::Label::new(RichText::new(subtitle).size(12.0).color(MUTED))
            .wrap_mode(egui::TextWrapMode::Wrap),
    );
    ui.add_space(12.0);
}

pub(crate) fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            // Frame::show otherwise shrinks to the widest child, which left the
            // pages with ragged card edges. Claim the column width so every
            // card lines up at both supported window sizes.
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(3.0, 13.0), Sense::hover());
                ui.painter().rect_filled(rect, 1.0, ACCENT);
                ui.label(RichText::new(title).size(12.0).strong().color(TEXT));
            });
            ui.add_space(8.0);
            add(ui);
        });
}

pub(crate) fn highlight_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(PANEL_ALT)
        .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.7)))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(20))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

pub(crate) fn accent_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).strong().color(BG))
        .fill(ACCENT)
        .stroke(Stroke::new(1.0, ACCENT))
        .min_size(Vec2::new(0.0, 32.0))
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
            .min_size(Vec2::new(0.0, 34.0)),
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
    painter.rect_filled(rect, 4.0, PANEL_ALT);
    painter.rect_stroke(
        rect,
        4.0,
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

pub(crate) fn brand_mark(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 5.0, ACCENT);
    for i in 0..3 {
        let x = rect.left() + 8.0 + i as f32 * 6.0;
        painter.line_segment(
            [
                Pos2::new(x, rect.top() + 7.0),
                Pos2::new(x, rect.bottom() - 7.0),
            ],
            Stroke::new(1.5, BG.gamma_multiply(0.75)),
        );
        let knob_y = rect.top() + 11.0 + i as f32 * 4.0;
        painter.rect_filled(
            Rect::from_center_size(Pos2::new(x, knob_y), Vec2::new(4.5, 3.0)),
            1.0,
            BG,
        );
    }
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
            Color32::from_rgb(38, 46, 55)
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
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (badge, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                ui.painter()
                    .circle_filled(badge.center(), 13.0, ACCENT.gamma_multiply(0.16));
                ui.painter().circle_stroke(
                    badge.center(),
                    13.0,
                    Stroke::new(1.0, ACCENT.gamma_multiply(0.65)),
                );
                ui.painter().text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    number.to_string(),
                    FontId::proportional(12.0),
                    ACCENT,
                );
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).size(14.0).strong().color(TEXT));
                    ui.label(RichText::new(subtitle).size(10.5).color(MUTED));
                });
            });
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            add(ui);
        });
}

/// The three-step console strip shown above the guided pages. It is painted in
/// one pass so the connector line, badges and click targets line up at every
/// supported width.
pub(crate) fn workflow_rail(
    ui: &mut egui::Ui,
    current: Option<Tab>,
    console: bool,
    measured: bool,
    applied: bool,
) -> Option<Tab> {
    let steps = [
        (Tab::Setup, "Connect", "WING + reference mic", console),
        (Tab::Measure, "Measure", "Pink noise + RTA", measured),
        (Tab::Tune, "Review", "Correction + apply", applied),
    ];
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 64.0), Sense::hover());
    let segment = width / steps.len() as f32;
    let painter = ui.painter();
    let dot_y = rect.top() + 17.0;
    for i in 0..steps.len().saturating_sub(1) {
        let left_center = rect.left() + segment * (i as f32 + 0.5);
        let right_center = rect.left() + segment * (i as f32 + 1.5);
        painter.line_segment(
            [
                Pos2::new(left_center + 11.0, dot_y),
                Pos2::new(right_center - 11.0, dot_y),
            ],
            Stroke::new(1.0, BORDER),
        );
    }
    let mut chosen = None;
    for (i, (tab, label, detail, complete)) in steps.iter().enumerate() {
        let node = Rect::from_min_size(
            Pos2::new(rect.left() + segment * i as f32, rect.top()),
            Vec2::new(segment, rect.height()),
        );
        let response = ui.interact(node, ui.scope_id().with(("workflow", i)), Sense::click());
        let active = current == Some(*tab);
        let center = Pos2::new(node.center().x, dot_y);
        if *complete {
            painter.circle_filled(center, 11.0, ACCENT.gamma_multiply(0.18));
            painter.circle_stroke(center, 11.0, Stroke::new(1.0, ACCENT));
            painter.text(
                center,
                Align2::CENTER_CENTER,
                "✓",
                FontId::proportional(12.0),
                ACCENT,
            );
        } else if active {
            painter.circle_filled(center, 11.0, PANEL_ALT);
            painter.circle_stroke(center, 11.0, Stroke::new(1.5, ACCENT));
            painter.text(
                center,
                Align2::CENTER_CENTER,
                (i + 1).to_string(),
                FontId::proportional(11.0),
                ACCENT,
            );
        } else {
            painter.circle_filled(center, 11.0, PANEL);
            painter.circle_stroke(center, 11.0, Stroke::new(1.0, BORDER));
            painter.text(
                center,
                Align2::CENTER_CENTER,
                (i + 1).to_string(),
                FontId::proportional(11.0),
                MUTED,
            );
        }
        painter.text(
            Pos2::new(node.center().x, rect.top() + 39.0),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(12.5),
            if active || *complete { TEXT } else { MUTED },
        );
        painter.text(
            Pos2::new(node.center().x, rect.top() + 53.0),
            Align2::CENTER_CENTER,
            detail,
            FontId::proportional(9.5),
            MUTED,
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if response.clicked() {
            chosen = Some(*tab);
        }
    }
    chosen
}

/// A console-style status tile. Returns true when its action was chosen.
pub(crate) fn status_tile(
    ui: &mut egui::Ui,
    label: &str,
    value: &str,
    detail: &str,
    tone: Color32,
    action: &str,
) -> bool {
    let response = egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(12, 11))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.5, tone);
                ui.label(
                    RichText::new(label.to_uppercase())
                        .size(9.0)
                        .strong()
                        .color(MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{action} →"))
                            .size(8.5)
                            .strong()
                            .color(ACCENT),
                    );
                });
            });
            ui.add_space(2.0);
            ui.label(RichText::new(value).size(14.0).strong().color(TEXT));
            ui.label(RichText::new(detail).size(9.5).color(MUTED));
        })
        .response
        .interact(Sense::click());
    if response.hovered() {
        ui.painter().rect_stroke(
            response.rect,
            6.0,
            Stroke::new(1.0, ACCENT.gamma_multiply(0.65)),
            egui::StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    response.clicked()
}

pub(crate) fn empty_graph(ui: &mut egui::Ui, title: &str, detail: &str) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(240.0), 430.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 5.0, Color32::from_rgb(9, 12, 16));
    painter.rect_stroke(
        rect,
        5.0,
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

pub(crate) fn stat(ui: &mut egui::Ui, label: &str, value: String) {
    egui::Frame::new()
        .fill(PANEL_ALT)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(10, 6))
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

pub(crate) fn quality_table(ui: &mut egui::Ui, quality: &QualityReport) {
    egui::Grid::new("quality_table")
        .num_columns(2)
        .spacing([18.0, 4.0])
        .show(ui, |ui| {
            for (key, value) in [
                ("Level", format!("{:.1} dBFS", quality.level_dbfs)),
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
    painter.rect_filled(rect, 4.0, Color32::from_rgb(9, 12, 16));
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let mid = rect.center().y;
    painter.line_segment(
        [
            egui::Pos2::new(rect.left() + 8.0, mid),
            egui::Pos2::new(rect.right() - 8.0, mid),
        ],
        Stroke::new(1.0, Color32::from_rgb(60, 69, 82)),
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
            Color32::from_rgb(100, 110, 125),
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
                Color32::from_rgb(60, 70, 82)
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
