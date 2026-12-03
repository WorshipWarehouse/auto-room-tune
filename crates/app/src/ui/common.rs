use crate::*;
use eframe::egui;
use egui::*;

pub(crate) fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(14, 17, 22);
    visuals.faint_bg_color = PANEL_ALT;
    visuals.selection.bg_fill = ACCENT_DARK;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.override_text_color = Some(TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(30, 36, 44);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(26, 31, 38);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 46, 56);
    visuals.widgets.active.bg_fill = ACCENT_DARK;
    ctx.set_visuals(visuals.clone());
    ctx.all_styles_mut(move |style| {
        style.visuals = visuals.clone();
        style.spacing.item_spacing = Vec2::new(8.0, 7.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
    });
}

pub(crate) fn page_title(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    ui.label(RichText::new(title).size(20.0).strong().color(TEXT));
    ui.label(RichText::new(subtitle).size(11.0).color(MUTED));
    ui.add_space(10.0);
}

pub(crate) fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(7.0)
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            // Frame::show otherwise shrinks to the widest child, which left the
            // pages with ragged card edges. Claim the column width so every
            // card lines up at both supported window sizes.
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).size(12.0).strong().color(TEXT));
            ui.add_space(6.0);
            add(ui);
        });
}

pub(crate) fn highlight_card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(PANEL_ALT)
        .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.55)))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}

pub(crate) fn accent_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text).strong().color(Color32::WHITE))
        .fill(ACCENT_DARK)
        .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.6)))
}

/// Primary action that visibly loses its accent fill when disabled. Calling
/// `add_enabled(false, accent_button(..))` leaves the accent fill in place and
/// makes an unavailable action look clickable.
pub(crate) fn action_button(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let (fill, color) = if enabled {
        (ACCENT_DARK, Color32::WHITE)
    } else {
        (PANEL_ALT, MUTED)
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).strong().color(color))
            .fill(fill)
            .stroke(Stroke::new(1.0, BORDER)),
    )
}

pub(crate) fn status_chip(ui: &mut egui::Ui, ok: bool, text: String) {
    // Allocate the full chip explicitly. Nested layouts inside a right-to-left
    // row can report a zero width, which makes consecutive chips overlap.
    let font = FontId::proportional(10.5);
    let galley = ui.painter().layout_no_wrap(text, font, MUTED);
    let width = 16.0 + galley.size().x;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::hover());
    let painter = ui.painter();
    painter.circle_filled(
        Pos2::new(rect.left() + 4.0, rect.center().y),
        3.2,
        if ok { OK } else { DANGER },
    );
    painter.galley(
        Pos2::new(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0),
        galley,
        MUTED,
    );
}

pub(crate) fn empty_graph(ui: &mut egui::Ui, title: &str, detail: &str) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(240.0), 430.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 5.0, Color32::from_rgb(13, 16, 21));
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
        egui::FontId::proportional(16.0),
        MUTED,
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
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(9.5).color(MUTED));
            ui.label(RichText::new(value).size(13.0).strong().color(TEXT));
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
            RichText::new(if ok { "✓" } else { "✗" })
                .size(12.0)
                .color(if ok { OK } else { DANGER }),
        );
        ui.label(
            RichText::new(label)
                .size(11.0)
                .color(if ok { TEXT } else { DANGER }),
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
    painter.rect_filled(rect, 4.0, Color32::from_rgb(13, 16, 21));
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
    let width = (rect.width() - 16.0) / BAND_COUNT as f32;
    for i in 0..BAND_COUNT {
        let x = rect.left() + 8.0 + width * (i as f32 + 0.5);
        let bar_w = (width * 0.32).max(1.5);
        let scale = (rect.height() / 2.0 - 8.0) / 15.0;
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
        if i % 5 == 0 {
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
