//! Log-frequency response plots drawn with egui's painter.
//!
//! Keeping the plot local means the axes, grid, hover readout and RTA bar
//! rendering behave the same in every section without a second chart crate.

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use target_curves::TargetPoint;

pub const X_MIN: f64 = 20.0;
pub const X_MAX: f64 = 20_000.0;

// Reuse the app palette so a plot can never drift from the chrome around it.
const BG: Color32 = crate::BG;
const BORDER: Color32 = crate::BORDER;
const GRID: Color32 = Color32::from_rgb(38, 41, 46);
const GRID_ZERO: Color32 = Color32::from_rgb(76, 72, 62);
const TEXT: Color32 = crate::MUTED;
const TITLE: Color32 = crate::TEXT;
const TARGET: Color32 = crate::TARGET_COLOR;
const AXIS: Color32 = Color32::from_rgb(108, 101, 85);
const CURSOR: Color32 = Color32::from_rgb(150, 132, 90);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SeriesStyle {
    Line,
    Dashed,
    Dotted,
    Area,
    Bars,
}

pub struct Series<'a> {
    pub points: &'a [(f64, f64)],
    pub color: Color32,
    pub label: &'a str,
    pub style: SeriesStyle,
}

impl<'a> Series<'a> {
    pub fn line(points: &'a [(f64, f64)], color: Color32, label: &'a str) -> Self {
        Self {
            points,
            color,
            label,
            style: SeriesStyle::Line,
        }
    }

    /// A broken line. Used for the goal curve so a target can never be
    /// mistaken for something that was measured.
    pub fn dashed(points: &'a [(f64, f64)], color: Color32, label: &'a str) -> Self {
        Self {
            points,
            color,
            label,
            style: SeriesStyle::Dashed,
        }
    }

    /// A finely broken line. Used for model predictions, which are never
    /// measurements.
    pub fn dotted(points: &'a [(f64, f64)], color: Color32, label: &'a str) -> Self {
        Self {
            points,
            color,
            label,
            style: SeriesStyle::Dotted,
        }
    }

    pub fn area(points: &'a [(f64, f64)], color: Color32, label: &'a str) -> Self {
        Self {
            points,
            color,
            label,
            style: SeriesStyle::Area,
        }
    }

    pub fn bars(points: &'a [(f64, f64)], color: Color32, label: &'a str) -> Self {
        Self {
            points,
            color,
            label,
            style: SeriesStyle::Bars,
        }
    }
}

const MAJOR_HZ: [f64; 10] = [
    20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 20_000.0,
];
const MINOR_HZ: [f64; 18] = [
    30.0, 40.0, 60.0, 70.0, 80.0, 90.0, 300.0, 400.0, 600.0, 700.0, 800.0, 900.0, 3000.0, 4000.0,
    6000.0, 7000.0, 8000.0, 9000.0,
];

/// Draw a response plot. Returns the frequency under the pointer, if any.
/// Pass `y_min >= y_max` to choose the vertical range from the data.
pub fn response_plot(
    ui: &mut Ui,
    height: f32,
    series: &[Series<'_>],
    y_min: f64,
    y_max: f64,
    title: &str,
) -> Option<f64> {
    let (y_min, y_max) = if y_min >= y_max {
        auto_range(series)
    } else {
        (y_min, y_max)
    };
    let width = ui.available_width().max(240.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, crate::RADIUS_CARD, BG);
    painter.rect_stroke(
        rect,
        crate::RADIUS_CARD,
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );

    let left = 46.0;
    let top = 30.0;
    let bottom = 24.0;
    let right = 12.0;
    let area = Rect::from_min_max(
        Pos2::new(rect.left() + left, rect.top() + top),
        Pos2::new(rect.right() - right, rect.bottom() - bottom),
    );

    painter.text(
        Pos2::new(rect.left() + 12.0, rect.top() + 8.0),
        Align2::LEFT_TOP,
        title,
        FontId::proportional(12.0),
        TITLE,
    );

    let log_span = (X_MAX / X_MIN).ln() as f32;
    let x_of = |f: f64| -> f32 {
        let u = ((f.clamp(X_MIN, X_MAX) / X_MIN).ln() as f32) / log_span;
        area.left() + u * area.width()
    };
    let y_of = |db: f64| -> f32 {
        let u = ((db - y_min) / (y_max - y_min)) as f32;
        area.bottom() - u.clamp(-0.1, 1.1) * area.height()
    };

    for &f in &MINOR_HZ {
        let x = x_of(f);
        painter.line_segment(
            [Pos2::new(x, area.top()), Pos2::new(x, area.bottom())],
            Stroke::new(1.0, GRID),
        );
    }
    for &f in &MAJOR_HZ {
        let x = x_of(f);
        painter.line_segment(
            [Pos2::new(x, area.top()), Pos2::new(x, area.bottom())],
            Stroke::new(1.0, GRID_ZERO),
        );
        painter.text(
            Pos2::new(x, area.bottom() + 5.0),
            Align2::CENTER_TOP,
            fmt_hz(f),
            FontId::proportional(10.0),
            TEXT,
        );
    }

    let span = y_max - y_min;
    let step = if span <= 12.0 {
        2.0
    } else if span <= 24.0 {
        3.0
    } else if span <= 48.0 {
        6.0
    } else if span <= 96.0 {
        12.0
    } else {
        24.0
    };
    let first = (y_min / step).ceil() * step;
    let mut db = first;
    while db <= y_max + 1e-9 {
        let y = y_of(db);
        let stroke = if db.abs() < 1e-9 {
            Stroke::new(1.0, AXIS)
        } else {
            Stroke::new(1.0, GRID)
        };
        painter.line_segment(
            [Pos2::new(area.left(), y), Pos2::new(area.right(), y)],
            stroke,
        );
        painter.text(
            Pos2::new(area.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format!("{db:.0}"),
            FontId::proportional(10.0),
            TEXT,
        );
        db += step;
    }
    painter.text(
        Pos2::new(area.left(), area.top() - 16.0),
        Align2::LEFT_TOP,
        "dB",
        FontId::proportional(10.0),
        TEXT,
    );
    painter.text(
        Pos2::new(area.right(), area.bottom() + 5.0),
        Align2::RIGHT_TOP,
        "Hz",
        FontId::proportional(10.0),
        TEXT,
    );

    let clip = painter.with_clip_rect(area.intersect(rect));
    for s in series {
        if s.points.len() < 2 {
            continue;
        }
        match s.style {
            SeriesStyle::Line => {
                let points: Vec<Pos2> = s
                    .points
                    .iter()
                    .filter(|(f, db)| f.is_finite() && db.is_finite())
                    .map(|(f, db)| Pos2::new(x_of(*f), y_of(*db)))
                    .collect();
                if points.len() >= 2 {
                    clip.add(Shape::line(points, Stroke::new(1.6, s.color)));
                }
            }
            SeriesStyle::Dashed => {
                let points = finite_points(s.points, &x_of, &y_of);
                if points.len() >= 2 {
                    dashed_path(&clip, &points, Stroke::new(1.5, s.color), 8.0, 5.0);
                }
            }
            SeriesStyle::Dotted => {
                let points = finite_points(s.points, &x_of, &y_of);
                if points.len() >= 2 {
                    dashed_path(&clip, &points, Stroke::new(1.5, s.color), 2.0, 4.0);
                }
            }
            SeriesStyle::Area => {
                let mut points = Vec::with_capacity(s.points.len());
                for (f, db) in s.points {
                    if !f.is_finite() || !db.is_finite() {
                        continue;
                    }
                    points.push(Pos2::new(x_of(*f), y_of(*db)));
                }
                if points.len() >= 2 {
                    // Fill with convex strips: an arbitrary response curve can
                    // be concave, and epaint only fills convex paths.
                    let fill = s.color.gamma_multiply(0.22);
                    for pair in points.windows(2) {
                        let (a, b) = (pair[0], pair[1]);
                        let quad = vec![
                            Pos2::new(a.x, area.bottom()),
                            a,
                            b,
                            Pos2::new(b.x, area.bottom()),
                        ];
                        clip.add(Shape::convex_polygon(quad, fill, Stroke::NONE));
                    }
                    clip.add(Shape::line(points, Stroke::new(1.2, s.color)));
                }
            }
            SeriesStyle::Bars => {
                let mut sorted: Vec<(f64, f64)> = s
                    .points
                    .iter()
                    .copied()
                    .filter(|(f, db)| f.is_finite() && db.is_finite())
                    .collect();
                sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
                for (i, (f, db)) in sorted.iter().enumerate() {
                    let x = x_of(*f);
                    let prev = if i == 0 {
                        x - 4.0
                    } else {
                        x_of(sorted[i - 1].0)
                    };
                    let next = if i + 1 == sorted.len() {
                        x + 4.0
                    } else {
                        x_of(sorted[i + 1].0)
                    };
                    let w = ((next - prev) * 0.62).clamp(1.0, 22.0);
                    let y = y_of(*db).clamp(area.top(), area.bottom());
                    let bar = Rect::from_min_max(
                        Pos2::new(x - w / 2.0, y),
                        Pos2::new(x + w / 2.0, area.bottom()),
                    );
                    clip.rect_filled(bar, 0.0, s.color.gamma_multiply(0.55));
                    clip.line_segment(
                        [Pos2::new(x - w / 2.0, y), Pos2::new(x + w / 2.0, y)],
                        Stroke::new(1.0, s.color),
                    );
                }
            }
        }
    }

    // Legend, top right, without covering the title.
    let mut x = area.right();
    for s in series.iter().rev() {
        let label_width = s.label.len() as f32 * 6.0;
        painter.text(
            Pos2::new(x, rect.top() + 8.0),
            Align2::RIGHT_TOP,
            s.label,
            FontId::proportional(10.5),
            s.color,
        );
        let line_end = x - label_width - 6.0;
        let legend = [
            Pos2::new(line_end - 14.0, rect.top() + 13.0),
            Pos2::new(line_end, rect.top() + 13.0),
        ];
        // The legend repeats the line style: a colour-blind operator, or a
        // black-and-white screenshot, still reads goal from measured.
        match s.style {
            SeriesStyle::Dashed => {
                dashed_path(&painter, &legend, Stroke::new(2.0, s.color), 4.0, 3.0)
            }
            SeriesStyle::Dotted => {
                dashed_path(&painter, &legend, Stroke::new(2.0, s.color), 1.5, 3.0)
            }
            _ => {
                painter.line_segment(legend, Stroke::new(2.0, s.color));
            }
        }
        x = line_end - 22.0;
    }

    let hovered = response
        .hover_pos()
        .filter(|p| area.contains(*p))
        .map(|pos| {
            let u = ((pos.x - area.left()) / area.width()).clamp(0.0, 1.0);
            let f = X_MIN * (X_MAX / X_MIN).powf(u as f64);
            let x = x_of(f);
            painter.line_segment(
                [Pos2::new(x, area.top()), Pos2::new(x, area.bottom())],
                Stroke::new(1.0, CURSOR),
            );
            let db = y_min + ((area.bottom() - pos.y) / area.height()) as f64 * (y_max - y_min);
            for s in series {
                if let Some((pf, pdb)) = nearest(s.points, f) {
                    let _ = pf;
                    if (pdb - y_min).abs() < (y_max - y_min) * 1.5 {
                        painter.circle_filled(Pos2::new(x_of(f), y_of(pdb)), 2.6, s.color);
                    }
                }
            }
            painter.text(
                Pos2::new(x + 6.0, area.top() + 4.0),
                Align2::LEFT_TOP,
                format!("{}  {db:.1} dB", fmt_hz(f)),
                FontId::monospace(10.5),
                TITLE,
            );
            f
        });

    hovered
}

fn finite_points(
    points: &[(f64, f64)],
    x_of: &impl Fn(f64) -> f32,
    y_of: &impl Fn(f64) -> f32,
) -> Vec<Pos2> {
    points
        .iter()
        .filter(|(f, db)| f.is_finite() && db.is_finite())
        .map(|(f, db)| Pos2::new(x_of(*f), y_of(*db)))
        .collect()
}

/// Draw a polyline as dashes with a fixed on/off pattern, carrying the phase
/// across vertices so corners do not restart the pattern.
fn dashed_path(painter: &egui::Painter, points: &[Pos2], stroke: Stroke, dash: f32, gap: f32) {
    let cycle_len = dash + gap;
    if cycle_len <= 0.0 {
        painter.add(Shape::line(points.to_vec(), stroke));
        return;
    }
    let mut phase = 0.0f32;
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let length = (b - a).length();
        if !length.is_finite() || length <= f32::EPSILON {
            continue;
        }
        let direction = (b - a) / length;
        let mut travelled = 0.0f32;
        while travelled < length {
            let in_cycle = phase % cycle_len;
            let step = (cycle_len - in_cycle).min(length - travelled);
            if in_cycle < dash {
                painter.line_segment(
                    [
                        a + direction * travelled,
                        a + direction * (travelled + step),
                    ],
                    stroke,
                );
            }
            travelled += step;
            phase += step;
        }
    }
}

/// Interactive target-curve editor. Points are dragged in log-frequency and
/// dB space; the caller owns the point list and drag state. Returns true when
/// a point changed.
pub fn target_editor(
    ui: &mut Ui,
    height: f32,
    points: &mut [TargetPoint],
    drag: &mut Option<usize>,
) -> bool {
    let width = ui.available_width().max(240.0);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, crate::RADIUS_CARD, BG);
    painter.rect_stroke(
        rect,
        crate::RADIUS_CARD,
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );

    let left = 46.0;
    let top = 30.0;
    let bottom = 24.0;
    let right = 12.0;
    let area = Rect::from_min_max(
        Pos2::new(rect.left() + left, rect.top() + top),
        Pos2::new(rect.right() - right, rect.bottom() - bottom),
    );
    let y_min = -24.0;
    let y_max = 24.0;
    let log_span = (X_MAX / X_MIN).ln() as f32;
    let x_of = |f: f64| -> f32 {
        let u = ((f.clamp(X_MIN, X_MAX) / X_MIN).ln() as f32) / log_span;
        area.left() + u * area.width()
    };
    let y_of = |db: f64| -> f32 {
        let u = ((db - y_min) / (y_max - y_min)) as f32;
        area.bottom() - u.clamp(-0.1, 1.1) * area.height()
    };

    painter.text(
        Pos2::new(rect.left() + 12.0, rect.top() + 8.0),
        Align2::LEFT_TOP,
        "Target response (drag points, dB)",
        FontId::proportional(12.0),
        TITLE,
    );
    for &f in &MINOR_HZ {
        let x = x_of(f);
        painter.line_segment(
            [Pos2::new(x, area.top()), Pos2::new(x, area.bottom())],
            Stroke::new(1.0, GRID),
        );
    }
    for &f in &MAJOR_HZ {
        let x = x_of(f);
        painter.line_segment(
            [Pos2::new(x, area.top()), Pos2::new(x, area.bottom())],
            Stroke::new(1.0, GRID_ZERO),
        );
        painter.text(
            Pos2::new(x, area.bottom() + 5.0),
            Align2::CENTER_TOP,
            fmt_hz(f),
            FontId::proportional(10.0),
            TEXT,
        );
    }
    for db in [-24.0, -18.0, -12.0, -6.0, 0.0, 6.0, 12.0, 18.0, 24.0] {
        let y = y_of(db);
        painter.line_segment(
            [Pos2::new(area.left(), y), Pos2::new(area.right(), y)],
            Stroke::new(1.0, if db == 0.0 { GRID_ZERO } else { GRID }),
        );
        painter.text(
            Pos2::new(area.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format!("{db:.0}"),
            FontId::proportional(10.0),
            TEXT,
        );
    }
    painter.text(
        Pos2::new(area.left(), area.top() - 16.0),
        Align2::LEFT_TOP,
        "dB",
        FontId::proportional(10.0),
        TEXT,
    );

    let clip = painter.with_clip_rect(area.intersect(rect));
    if points.len() >= 2 {
        let sampled: Vec<Pos2> = (0..=240)
            .map(|i| {
                let u = i as f64 / 240.0;
                let f = X_MIN * (X_MAX / X_MIN).powf(u);
                Pos2::new(x_of(f), y_of(log_interp(points, f)))
            })
            .collect();
        clip.add(Shape::line(sampled, Stroke::new(1.8, TARGET)));
    }

    let mut changed = false;
    let pointer = response.interact_pointer_pos();
    if response.drag_started() || response.clicked() {
        *drag = pointer.and_then(|p| {
            points
                .iter()
                .enumerate()
                .map(|(i, point)| (i, x_of(point.frequency_hz), y_of(point.gain_db)))
                .filter(|(_, x, y)| (Pos2::new(*x, *y) - p).length() <= 14.0)
                .min_by(|a, b| {
                    (Pos2::new(a.1, a.2) - p)
                        .length()
                        .total_cmp(&(Pos2::new(b.1, b.2) - p).length())
                })
                .map(|(i, _, _)| i)
        });
    }
    if response.dragged() {
        if let Some(index) = *drag {
            if let Some(p) = pointer {
                let u = ((p.x - area.left()) / area.width()).clamp(0.0, 1.0) as f64;
                let frequency = X_MIN * (X_MAX / X_MIN).powf(u);
                let gain = y_min + ((area.bottom() - p.y) / area.height()) as f64 * (y_max - y_min);
                let lo = if index > 0 {
                    points[index - 1].frequency_hz * 1.001
                } else {
                    X_MIN
                };
                let hi = if index + 1 < points.len() {
                    points[index + 1].frequency_hz / 1.001
                } else {
                    X_MAX
                };
                if lo <= hi {
                    points[index].frequency_hz = frequency.clamp(lo, hi);
                }
                points[index].gain_db = gain.clamp(-24.0, 24.0);
                changed = true;
            }
        }
    }
    if response.drag_stopped() {
        *drag = None;
    }

    for (i, point) in points.iter().enumerate() {
        let center = Pos2::new(x_of(point.frequency_hz), y_of(point.gain_db));
        let selected = *drag == Some(i);
        painter.circle_filled(center, if selected { 7.0 } else { 5.0 }, TARGET);
        painter.circle_stroke(
            center,
            if selected { 7.0 } else { 5.0 },
            Stroke::new(1.5, BG),
        );
    }
    if let Some(index) = *drag {
        if let Some(point) = points.get(index) {
            painter.text(
                Pos2::new(area.left() + 4.0, area.top() + 4.0),
                Align2::LEFT_TOP,
                format!("{}  {:+.1} dB", fmt_hz(point.frequency_hz), point.gain_db),
                FontId::monospace(10.5),
                TITLE,
            );
        }
    }
    changed
}

fn log_interp(points: &[TargetPoint], f: f64) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    if f <= points[0].frequency_hz {
        return points[0].gain_db;
    }
    if f >= points[points.len() - 1].frequency_hz {
        return points[points.len() - 1].gain_db;
    }
    let hi = points.partition_point(|p| p.frequency_hz <= f);
    let lo = hi - 1;
    let a = points[lo].frequency_hz.ln();
    let b = points[hi].frequency_hz.ln();
    let u = ((f.ln() - a) / (b - a)).clamp(0.0, 1.0);
    points[lo].gain_db * (1.0 - u) + points[hi].gain_db * u
}

fn nearest(points: &[(f64, f64)], f: f64) -> Option<(f64, f64)> {
    points
        .iter()
        .copied()
        .filter(|(x, y)| x.is_finite() && y.is_finite())
        .min_by(|a, b| {
            (a.0.log2() - f.log2())
                .abs()
                .total_cmp(&(b.0.log2() - f.log2()).abs())
        })
}

fn auto_range(series: &[Series<'_>]) -> (f64, f64) {
    let mut lo = 0.0f64;
    let mut hi = 0.0f64;
    for s in series {
        for (_, db) in s.points {
            if db.is_finite() {
                lo = lo.min(*db);
                hi = hi.max(*db);
            }
        }
    }
    lo = (lo - 2.0).floor() / 3.0 * 3.0;
    hi = (hi + 2.0).ceil() / 3.0 * 3.0;
    if hi - lo < 12.0 {
        let mid = (hi + lo) / 2.0;
        lo = mid - 6.0;
        hi = mid + 6.0;
    }
    (lo, hi)
}

pub fn fmt_hz(f: f64) -> String {
    if f >= 1000.0 {
        let k = f / 1000.0;
        if (k - k.round()).abs() < 0.01 {
            format!("{k:.0}k")
        } else {
            format!("{k:.1}k")
        }
    } else {
        format!("{f:.0}")
    }
}
