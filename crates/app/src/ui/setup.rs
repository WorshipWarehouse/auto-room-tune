use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn ui_setup(&mut self, ui: &mut egui::Ui) {
        page_title(
            ui,
            "Setup",
            "Choose the microphone input, oscillator, EQ destination and target.",
        );
        let mut selected_device = self.settings.audio_device.clone();
        card(ui, "Audio input (this Mac)", |ui| {
            ui.horizontal(|ui| {
                ui.label("Device");
                egui::ComboBox::from_id_salt("audio_device")
                    .width(300.0)
                    .selected_text(
                        self.devices
                            .iter()
                            .find(|d| Some(&d.id) == selected_device.as_ref())
                            .map(|d| d.name.clone())
                            .unwrap_or_else(|| "Select an input".into()),
                    )
                    .show_ui(ui, |ui| {
                        for device in &self.devices {
                            if ui
                                .selectable_label(
                                    selected_device.as_deref() == Some(&device.id),
                                    format!(
                                        "{}  ({} ch, {} Hz)",
                                        device.name, device.channels, device.default_sample_rate
                                    ),
                                )
                                .clicked()
                            {
                                selected_device = Some(device.id.clone());
                                self.settings.input_channel = 0;
                            }
                        }
                    });
                if ui.small_button("Refresh").clicked() {
                    self.reload_devices();
                }
            });
            if selected_device != self.settings.audio_device {
                self.settings.audio_device = selected_device;
                self.persist_settings();
            }
            let channels = self
                .devices
                .iter()
                .find(|d| Some(&d.id) == self.settings.audio_device.as_ref())
                .map(|d| d.channels)
                .unwrap_or(1)
                .max(1);
            ui.horizontal(|ui| {
                ui.label("Channel");
                let mut channel = self.settings.input_channel + 1;
                if ui
                    .add(egui::DragValue::new(&mut channel).range(1..=channels as usize))
                    .changed()
                {
                    self.settings.input_channel = channel.saturating_sub(1);
                }
                ui.label(
                    RichText::new(format!("of {channels}"))
                        .size(11.0)
                        .color(MUTED),
                );
                if self.audio_status.running {
                    if ui.add(egui::Button::new("Stop capture")).clicked()
                        && self.audio.tx.send(AudioCommand::Stop).is_err()
                    {
                        self.error("The audio worker is not running. Restart the application.");
                    }
                } else if ui.add(accent_button("Start capture")).clicked() {
                    self.start_audio();
                }
            });
            ui.add_space(4.0);
            if self.audio_status.running {
                ui.label(
                    RichText::new(format!(
                        "Capturing {} · {} Hz · {} channels · input {}",
                        self.audio_status.device_name,
                        self.audio_status.sample_rate,
                        self.audio_status.channels,
                        self.audio_status.channel + 1
                    ))
                    .size(11.0)
                    .color(OK),
                );
            } else if let Some(error) = &self.audio_status.error {
                ui.label(RichText::new(error).size(11.0).color(DANGER));
            } else {
                ui.label(
                    RichText::new(
                        "Capture is stopped. The WING channel selection below is not an audio \
                         device; it does not route console audio to this Mac.",
                    )
                    .size(11.0)
                    .color(MUTED),
                );
            }
        });

        ui.add_space(8.0);
        card(ui, "Microphone calibration", |ui| {
            ui.horizontal(|ui| {
                ui.label("CSV");
                ui.add(
                    egui::TextEdit::singleline(&mut self.cal_path)
                        .desired_width(330.0)
                        .hint_text("frequency_hz,response_db"),
                );
                if ui.button("Load").clicked() {
                    self.load_calibration();
                }
                if ui.button("Clear").clicked() {
                    self.clear_calibration();
                }
            });
            match &self.calibration {
                Some(cal) => ui.label(
                    RichText::new(format!(
                        "Loaded: {} · {} points · correction is subtracted from the spectrum",
                        cal.name,
                        cal.points.len()
                    ))
                    .size(11.0)
                    .color(OK),
                ),
                None => ui.label(
                    RichText::new("No calibration. A flat microphone is assumed.")
                        .size(11.0)
                        .color(MUTED),
                ),
            };
        });

        ui.add_space(8.0);
        card(ui, "Test signal", |ui| {
            ui.horizontal(|ui| {
                ui.label("Oscillator");
                egui::ComboBox::from_id_salt("osc_index")
                    .width(90.0)
                    .selected_text(format!("OSC {}", self.settings.oscillator_index))
                    .show_ui(ui, |ui| {
                        for index in [1u8, 2] {
                            if ui
                                .selectable_value(
                                    &mut self.settings.oscillator_index,
                                    index,
                                    format!("OSC {index}"),
                                )
                                .clicked()
                            {
                                self.wing.send(WingCommand::ReadOscillator(index));
                            }
                        }
                    });
                ui.label("Mode");
                egui::ComboBox::from_id_salt("osc_mode")
                    .width(90.0)
                    .selected_text(&self.settings.oscillator_mode)
                    .show_ui(ui, |ui| {
                        for mode in ["PINK", "WHITE", "SINE"] {
                            ui.selectable_value(
                                &mut self.settings.oscillator_mode,
                                mode.to_string(),
                                mode,
                            );
                        }
                    });
                ui.label("Level");
                ui.add(
                    egui::DragValue::new(&mut self.settings.oscillator_level_db)
                        .range(-40.0..=-6.0)
                        .suffix(" dB"),
                );
            });
            ui.horizontal(|ui| {
                if ui.button("Read oscillator").clicked() {
                    let index = self.settings.oscillator_index;
                    self.wing.send(WingCommand::ReadOscillator(index));
                }
                if ui.button("Check routing").clicked() {
                    self.wing.send(WingCommand::ReadOscillatorRouting);
                }
                if self.osc_started {
                    if ui
                        .add(egui::Button::new("Stop test noise").fill(DANGER))
                        .clicked()
                    {
                        self.stop_test_oscillator();
                    }
                } else if ui.add(accent_button("Start test noise")).clicked() {
                    self.confirm = Some(Confirm::StartOscillator);
                }
            });
            if let Some(osc) = &self.oscillator {
                ui.label(
                    RichText::new(format!(
                        "Console reports: {} · {:.0} Hz · {:.1} dB · {}",
                        osc.mode,
                        osc.frequency_hz,
                        osc.level_db,
                        if osc.muted { "muted" } else { "unmuted" }
                    ))
                    .size(11.0)
                    .color(if osc.muted { MUTED } else { WARN }),
                );
            }
            if !self.routed_channels.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "OSC currently feeds channel(s): {}",
                        self.routed_channels
                            .iter()
                            .map(u8::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                    .size(11.0)
                    .color(TEXT),
                );
            }
            ui.label(
                RichText::new(
                    "The oscillator is audible. The app never changes channel routing; route \
                     OSC to the system input on the console first.",
                )
                .size(11.0)
                .color(MUTED),
            );
        });

        ui.add_space(8.0);
        card(ui, "EQ destination", |ui| {
            ui.horizontal(|ui| {
                ui.label("Destination");
                let current = self
                    .destination
                    .and_then(|d| self.destination_info(d))
                    .map(|s| format!("{} — {}", s.destination, s.name))
                    .unwrap_or_else(|| "Select a strip".into());
                egui::ComboBox::from_id_salt("destination")
                    .width(300.0)
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        let mut choose = None;
                        for strip in &self.inventory {
                            let insert = self.selected_insert(strip);
                            let text = format!(
                                "{} — {}  [{} {}]",
                                strip.destination,
                                strip.name,
                                self.insert_point,
                                match insert.fx {
                                    Some(slot) if insert.on => format!("FX{slot}"),
                                    Some(slot) => format!("FX{slot} bypassed"),
                                    None => "no FX".into(),
                                }
                            );
                            if ui
                                .selectable_label(self.destination == Some(strip.destination), text)
                                .clicked()
                            {
                                choose = Some(strip.destination);
                            }
                        }
                        if let Some(dest) = choose {
                            self.set_destination(dest);
                        }
                    });
                ui.label("Insert");
                egui::ComboBox::from_id_salt("insert_point")
                    .width(80.0)
                    .selected_text(match self.insert_point {
                        InsertPoint::Pre => "Pre",
                        InsertPoint::Post => "Post",
                    })
                    .show_ui(ui, |ui| {
                        let mut point = self.insert_point;
                        ui.selectable_value(&mut point, InsertPoint::Pre, "Pre");
                        ui.selectable_value(&mut point, InsertPoint::Post, "Post");
                        if point != self.insert_point {
                            self.insert_point = point;
                            self.settings.insert_point = point;
                            self.destination_verified = None;
                            self.persist_settings();
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.label("GEQ slot");
                egui::ComboBox::from_id_salt("geq_slot")
                    .width(120.0)
                    .selected_text(
                        self.geq_slot
                            .map(|s| format!("FX{s}"))
                            .unwrap_or_else(|| "None".into()),
                    )
                    .show_ui(ui, |ui| {
                        let mut choose = None;
                        for slot in &self.geq_slots {
                            if ui
                                .selectable_label(
                                    self.geq_slot == Some(slot.slot),
                                    format!("FX{} · {}", slot.slot, slot.model),
                                )
                                .clicked()
                            {
                                choose = Some(slot.slot);
                            }
                        }
                        if let Some(slot) = choose {
                            self.set_geq_slot(slot);
                        }
                    });
                if let Some(slot) = self.geq_slot {
                    if ui.button("Read GEQ").clicked() {
                        self.wing.send(WingCommand::ReadGeq(slot));
                    }
                    if let Some(dest) = self.destination {
                        if ui.button("Verify insert").clicked() {
                            self.wing.send(WingCommand::VerifyDestination {
                                destination: dest,
                                point: self.insert_point,
                                slot,
                            });
                        }
                    }
                }
            });
            if let Some(info) = &self.destination_verified {
                ui.label(
                    RichText::new(format!(
                        "Verified: {} insert points to {} and is active.",
                        self.insert_point,
                        info.fx.map(|s| format!("FX{s}")).unwrap_or_default()
                    ))
                    .size(11.0)
                    .color(OK),
                );
            }
            if let Some(state) = &self.geq_current {
                let changed = state.gains_db.iter().filter(|g| g.abs() > 0.125).count();
                ui.label(
                    RichText::new(format!(
                        "Read: {} · {} band(s) non-flat · max {:.2} dB · trim {:.2} dB",
                        state.kind.label(),
                        changed,
                        state.max_abs_gain(),
                        state.trim_db
                    ))
                    .size(11.0)
                    .color(TEXT),
                );
            } else {
                ui.label(
                    RichText::new("Read the GEQ before measuring; the snapshot is the safety net.")
                        .size(11.0)
                        .color(MUTED),
                );
            }
            if self.inventory.is_empty() && self.identity.is_some() {
                ui.label(
                    RichText::new("No strips loaded. Refresh the console connection.")
                        .size(11.0)
                        .color(WARN),
                );
            }
        });

        ui.add_space(8.0);
        card(ui, "Measurement and target", |ui| {
            ui.horizontal(|ui| {
                ui.label("Average");
                ui.add(
                    egui::DragValue::new(&mut self.settings.averaging_seconds)
                        .range(2.0..=120.0)
                        .suffix(" s"),
                );
                ui.label("Smoothing");
                ui.add(
                    egui::DragValue::new(&mut self.settings.smoothing_octaves)
                        .range(0.05..=1.0)
                        .speed(0.01)
                        .suffix(" oct"),
                );
                ui.label("Target");
                egui::ComboBox::from_id_salt("target_select")
                    .width(220.0)
                    .selected_text(&self.target.name)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(self.selected_curve_id.is_none(), "Flat (built-in)")
                            .clicked()
                        {
                            self.target = TargetCurve::flat();
                            self.selected_curve_id = None;
                            self.settings.target_name = "Flat".into();
                            self.persist_settings();
                        }
                        let mut choose = None;
                        for saved in &self.saved_curves {
                            if ui
                                .selectable_label(
                                    self.selected_curve_id.as_deref() == Some(&saved.id),
                                    &saved.curve.name,
                                )
                                .clicked()
                            {
                                choose = Some(saved.id.clone());
                            }
                        }
                        if let Some(id) = choose {
                            self.select_saved_curve(&id);
                        }
                    });
            });
            ui.add_space(6.0);
            if self.measure_state.active() {
                if ui
                    .add(egui::Button::new("STOP MEASUREMENT").fill(DANGER))
                    .clicked()
                {
                    self.stop_measurement();
                }
                ui.label(
                    RichText::new("Stopping also mutes the WING oscillator immediately.")
                        .size(11.0)
                        .color(WARN),
                );
            } else {
                let ready = self.can_measure();
                if ui
                    .add_enabled(ready, accent_button("Start guided measurement"))
                    .clicked()
                {
                    self.confirm = Some(Confirm::StartMeasurement);
                }
                if !ready {
                    ui.label(
                        RichText::new(
                            "Connect, start capture, select a destination and read a GEQ first.",
                        )
                        .size(10.5)
                        .color(MUTED),
                    );
                }
            }
            ui.label(
                RichText::new(
                    "The guided measurement checks the insert, reads the GEQ, verifies oscillator \
                     routing, starts the noise, then waits for a clean microphone signal.",
                )
                .size(11.0)
                .color(MUTED),
            );
        });
    }
}
