use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn ui_rta(&mut self, ui: &mut egui::Ui) {
        page_title(
            ui,
            "Real-time analyser",
            "Z-weighted 1/3-octave and high-resolution spectrum.",
        );
        ui.horizontal(|ui| {
            let mut view = self.rta_view;
            ui.selectable_value(&mut view, RtaView::ThirdOctave, "1/3 octave");
            ui.selectable_value(&mut view, RtaView::HighResolution, "High resolution");
            if view != self.rta_view {
                self.rta_view = view;
            }
            ui.separator();
            ui.label("Average");
            if ui
                .add(
                    egui::Slider::new(&mut self.averaging_tau_s, 0.0..=2.0)
                        .suffix(" s")
                        .fixed_decimals(2),
                )
                .changed()
            {
                let _ = self.audio.tx.send(AudioCommand::SetDisplay {
                    averaging_tau_s: self.averaging_tau_s,
                    peak_hold: self.peak_hold,
                });
            }
            if ui.checkbox(&mut self.peak_hold, "Peak hold").changed() {
                let _ = self.audio.tx.send(AudioCommand::SetDisplay {
                    averaging_tau_s: self.averaging_tau_s,
                    peak_hold: self.peak_hold,
                });
            }
            if ui.button("Refresh inputs").clicked() {
                self.reload_devices();
            }
        });
        ui.add_space(6.0);

        match (&self.frame, self.rta_view) {
            (Some(frame), RtaView::ThirdOctave) => {
                let bands: Vec<(f64, f64)> = THIRD_OCTAVE_CENTERS
                    .iter()
                    .zip(frame.bands_db.iter())
                    .filter(|(_, db)| db.is_finite())
                    .map(|(f, db)| (*f, *db))
                    .collect();
                let peaks: Vec<(f64, f64)> = frame
                    .peaks_db
                    .as_ref()
                    .map(|peaks| {
                        THIRD_OCTAVE_CENTERS
                            .iter()
                            .zip(peaks.iter())
                            .filter(|(_, db)| db.is_finite())
                            .map(|(f, db)| (*f, *db))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut series = vec![plot::Series::bars(&bands, ACCENT, "1/3 octave")];
                if self.peak_hold && !peaks.is_empty() {
                    series.push(plot::Series::line(&peaks, WARN, "peak"));
                }
                plot::response_plot(ui, 430.0, &series, -90.0, 0.0, "Z-weighted spectrum (dBFS)");
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for (label, db) in THIRD_OCTAVE_LABELS.iter().zip(frame.bands_db.iter()) {
                        if db.is_finite() {
                            ui.label(
                                RichText::new(format!("{label}: {db:.1}"))
                                    .size(10.0)
                                    .color(MUTED),
                            );
                        }
                    }
                });
            }
            (Some(frame), RtaView::HighResolution) => {
                let freqs = hires_frequencies();
                let points: Vec<(f64, f64)> = freqs
                    .iter()
                    .zip(frame.hires_db.iter())
                    .filter(|(_, db)| db.is_finite())
                    .map(|(f, db)| (*f, *db))
                    .collect();
                let peak_points: Vec<(f64, f64)> = frame
                    .peaks_db
                    .as_ref()
                    .map(|_| Vec::new())
                    .unwrap_or_default();
                let _ = peak_points;
                let series = [plot::Series::area(&points, TARGET_COLOR, "line spectrum")];
                plot::response_plot(
                    ui,
                    430.0,
                    &series,
                    -90.0,
                    0.0,
                    "High-resolution spectrum (dBFS)",
                );
            }
            (None, _) => {
                empty_graph(
                    ui,
                    "No audio yet",
                    "Select an input device and start capture in Setup.",
                );
            }
        }

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            stat(ui, "Fast Z", format!("{:.1} dBFS", self.last_level_db));
            stat(
                ui,
                "Peak",
                format!("{:.1} dBFS", 20.0 * self.last_peak.max(1e-9).log10()),
            );
            stat(
                ui,
                "Input",
                if self.audio_status.running {
                    format!("{} ch", self.audio_status.channels)
                } else {
                    "stopped".into()
                },
            );
            stat(
                ui,
                "Calibration",
                match &self.calibration {
                    Some(cal) => cal.name.clone(),
                    None => "none".into(),
                },
            );
        });
        if let Some(frame) = &self.frame {
            if frame.clipped {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("INPUT CLIPPING — lower the preamp gain before measuring.")
                        .color(DANGER)
                        .strong(),
                );
            }
        }
        if let Some((msg, _)) = &self.toast {
            ui.add_space(4.0);
            ui.label(RichText::new(msg).size(11.0).color(MUTED));
        }
    }
}
