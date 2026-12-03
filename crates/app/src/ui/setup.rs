use super::common::*;
use crate::*;
use audio_engine::InputDeviceInfo;
use eframe::egui;
use egui::*;
use std::time::Duration;
use storage::MeasurementSource;

impl AutoEqApp {
    pub(crate) fn ui_setup(&mut self, ui: &mut egui::Ui) {
        let (eyebrow, title, subtitle) = match self.setup_step.min(2) {
            0 => (
                "Step 1 · console",
                "Connect your WING",
                "Join the console's network, then tell the app where the reference mic is plugged in.",
            ),
            1 => (
                "Step 2 · reference mic",
                "Point the app at the room mic",
                "Wireless by default: the mic stays plugged into the WING, not the Mac.",
            ),
            _ => (
                "Step 3 · target",
                "Choose what to tune",
                "Pick the speaker bus, GEQ and target the app may correct.",
            ),
        };
        page_header(ui, eyebrow, title, subtitle);

        if let Some(tab) = workflow_rail(
            ui,
            Some(Tab::Setup),
            self.identity.is_some() && self.input_ready(),
            self.measurement_usable,
            self.last_receipt.is_some(),
        ) {
            self.tab = tab;
        }
        ui.add_space(12.0);
        self.setup_step_tabs(ui);

        match self.setup_step.min(2) {
            0 => self.setup_console(ui),
            1 => self.setup_mic(ui),
            _ => self.setup_target(ui),
        }
        // Target owns its routing/GEQ/target panel; the other steps expose the
        // test-noise and measurement panel. Keep one advanced surface per screen.
        if self.setup_step.min(2) != 2 {
            self.setup_advanced(ui);
        }
    }

    fn setup_step_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (index, label) in [(0usize, "1 · Console"), (1, "2 · Mic"), (2, "3 · Target")] {
                if ui
                    .selectable_label(self.setup_step == index, label)
                    .clicked()
                {
                    self.setup_step = index;
                }
            }
        });
        ui.add_space(10.0);
    }

    fn setup_console(&mut self, ui: &mut egui::Ui) {
        step_card(
            ui,
            1,
            "Connect to the WING",
            "The Mac and console must be on the same network.",
            |ui| {
                ui.horizontal(|ui| {
                    ui.label("Address");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.wing_host)
                            .desired_width(180.0)
                            .hint_text("192.168.1.50"),
                    );
                    if ui
                        .add(accent_button("Connect"))
                        .on_hover_text("Open a console session on TCP 2222")
                        .clicked()
                    {
                        let host = self.settings.wing_host.trim().to_string();
                        if host.is_empty() {
                            self.error("Enter the console's IP address or hostname.");
                        } else {
                            self.persist_settings();
                            self.identity = None;
                            self.inventory.clear();
                            self.geq_current = None;
                            self.wing.send(WingCommand::Connect(host));
                            self.ok("Connecting to the WING…");
                        }
                    }
                    if self.identity.is_some() && ui.add(egui::Button::new("Disconnect")).clicked()
                    {
                        self.wing.send(WingCommand::Disconnect);
                    }
                    if ui
                        .add(egui::Button::new("Discover"))
                        .on_hover_text("IPv4 broadcast discovery on directly attached networks")
                        .clicked()
                    {
                        self.scanning = true;
                        self.discovered.clear();
                        self.wing.send(WingCommand::Scan);
                    }
                    if self.scanning {
                        ui.spinner();
                    }
                });

                if let Some(id) = &self.identity {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("●").size(10.0).color(OK));
                        ui.label(
                            RichText::new(format!(
                                "{} · {} · firmware {}",
                                id.name, id.host, id.firmware
                            ))
                            .size(11.0)
                            .color(TEXT),
                        );
                        if ui.small_button("Refresh console").clicked() {
                            self.wing.send(WingCommand::RefreshInventory);
                            self.wing.send(WingCommand::ListGeqSlots);
                        }
                    });
                    egui::CollapsingHeader::new("Console details")
                        .default_open(false)
                        .show(ui, |ui| {
                            egui::Grid::new("console_details")
                                .num_columns(2)
                                .spacing([16.0, 4.0])
                                .show(ui, |ui| {
                                    ui.label(RichText::new("Model").size(10.0).color(MUTED));
                                    ui.label(
                                        RichText::new(id.model.as_deref().unwrap_or("—"))
                                            .size(10.5)
                                            .color(TEXT),
                                    );
                                    ui.end_row();
                                    ui.label(RichText::new("Serial").size(10.0).color(MUTED));
                                    ui.label(RichText::new(&id.serial).size(10.5).color(TEXT));
                                    ui.end_row();
                                    ui.label(RichText::new("Firmware").size(10.0).color(MUTED));
                                    ui.label(RichText::new(&id.firmware).size(10.5).color(TEXT));
                                    ui.end_row();
                                });
                        });
                } else {
                    ui.add_space(4.0);
                    ui.label(
                RichText::new(
                    "Not connected. A confirmed session can read the console and write only \
                     the GEQ you choose.",
                )
                    .size(11.0)
                    .color(MUTED),
            );
                }

                if !self.discovered.is_empty() {
                    ui.add_space(6.0);
                    for d in &self.discovered {
                        ui.horizontal(|ui| {
                            if ui.small_button("Use").clicked() {
                                self.settings.wing_host = d.ip.clone();
                            }
                            ui.label(
                                RichText::new(format!(
                                    "{}  ·  {}  ·  {}  ·  fw {}",
                                    d.ip, d.name, d.model, d.firmware
                                ))
                                .size(11.0)
                                .color(TEXT),
                            );
                        });
                    }
                }
            },
        );

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if action_button(ui, self.identity.is_some(), "Continue to microphone →").clicked() {
                self.setup_step = 1;
            }
            if self.identity.is_none() {
                ui.label(
                    RichText::new("Connect the console to continue.")
                        .size(10.0)
                        .color(MUTED),
                );
            }
        });

        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "Before you start  ·  WING on this network  ·  reference mic in CH1  ·  quiet \
                 room, PA on",
            )
            .size(10.0)
            .color(MUTED),
        );
    }

    fn setup_mic(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        let mut selected_device = self.settings.audio_device.clone();
        step_card(
            ui,
            2,
            "Point the app at the room mic",
            "Wireless by default: the mic plugs into the WING, not the Mac.",
            |ui| {
                ui.horizontal(|ui| {
                    ui.label("Input");
                    let mut source = self.settings.measurement_source;
                    ui.selectable_value(
                        &mut source,
                        MeasurementSource::WingNetwork,
                        "WING network · wireless",
                    );
                    ui.selectable_value(&mut source, MeasurementSource::UsbAudio, "USB audio");
                    if source != self.settings.measurement_source {
                        self.settings.measurement_source = source;
                        self.persist_settings();
                        if source == MeasurementSource::WingNetwork {
                            self.wing
                                .send(WingCommand::SetRtaChannel(self.settings.mic_channel));
                        }
                    }
                });
                ui.add_space(4.0);

                if self.settings.measurement_source == MeasurementSource::WingNetwork {
                    self.setup_mic_wireless(ui);
                } else {
                    ui.label(
            RichText::new(
                "Plug the mic into a WING input. The WING's USB audio interface carries it to \
                 this app.",
            )
            .size(10.5)
            .color(MUTED),
        );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("WING USB input");
                        egui::ComboBox::from_id_salt("audio_device")
                            .width(320.0)
                            .selected_text(
                                self.devices
                                    .iter()
                                    .find(|d| Some(&d.id) == selected_device.as_ref())
                                    .map(device_title)
                                    .unwrap_or_else(|| "Select an input".into()),
                            )
                            .show_ui(ui, |ui| {
                                for device in &self.devices {
                                    if ui
                                        .selectable_label(
                                            selected_device.as_deref() == Some(&device.id),
                                            format!(
                                                "{}  ({} ch, {} Hz)",
                                                device_title(device),
                                                device.channels,
                                                device.default_sample_rate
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

                    let using_wing = self
                        .settings
                        .audio_device
                        .as_ref()
                        .and_then(|id| self.devices.iter().find(|d| &d.id == id))
                        .map(is_wing_audio_device)
                        .unwrap_or(false);
                    if using_wing {
                        ui.label(
                            RichText::new("Using the WING USB audio input.")
                                .size(10.5)
                                .color(OK),
                        );
                    } else if let Some(wing_id) = self
                        .devices
                        .iter()
                        .find(|d| is_wing_audio_device(d))
                        .map(|d| d.id.clone())
                    {
                        ui.horizontal(|ui| {
                            ui.label(
                        RichText::new(
                            "Use the WING's USB audio input for the measurement microphone.",
                        )
                        .size(10.5)
                        .color(WARN),
                    );
                            if ui.small_button("Use WING USB").clicked() {
                                self.settings.audio_device = Some(wing_id);
                                self.settings.input_channel = 0;
                                self.persist_settings();
                            }
                        });
                    } else {
                        ui.label(
                RichText::new(
                    "No WING USB audio input found. Connect the WING's USB audio port, then \
                     Refresh.",
                )
                .size(10.5)
                .color(MUTED),
            );
                    }

                    let channels = self
                        .devices
                        .iter()
                        .find(|d| Some(&d.id) == self.settings.audio_device.as_ref())
                        .map(|d| d.channels)
                        .unwrap_or(1)
                        .max(1);
                    ui.horizontal(|ui| {
                        ui.label("USB channel").on_hover_text(
                            "The WING input channel that carries the measurement microphone",
                        );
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
                                self.error(
                                    "The audio worker is not running. Restart the application.",
                                );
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
                    "Capture is stopped. Select the WING USB input above, then start capture.",
                )
                .size(11.0)
                .color(MUTED),
            );
                    }
                    self.setup_mic_troubleshooting(ui);
                    self.setup_mic_calibration(ui);
                }
            },
        );

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add(secondary_button("← Back")).clicked() {
                self.setup_step = 0;
            }
            if action_button(ui, self.identity.is_some(), "Continue to target →").clicked() {
                self.setup_step = 2;
            }
        });
    }

    fn setup_mic_wireless(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(
                "The WING streams its RTA over the network. No USB cable or macOS \
                     microphone permission is needed. The app points the RTA at the mic \
                     input for each measurement and restores the console setting afterwards.",
            )
            .size(10.5)
            .color(MUTED),
        );
        ui.horizontal(|ui| {
            ui.label("WING mic input");
            let mut channel = self.settings.mic_channel.clamp(1, 40) as usize;
            if ui
                .add(egui::DragValue::new(&mut channel).range(1..=40))
                .on_hover_text("The WING input channel carrying the reference microphone")
                .changed()
            {
                self.settings.mic_channel = channel as u8;
                self.persist_settings();
                self.wing
                    .send(WingCommand::SetRtaChannel(self.settings.mic_channel));
            }
            ui.label(
                RichText::new("RTA source tap: input, pre-processing")
                    .size(10.5)
                    .color(MUTED),
            );
        });
        ui.horizontal(|ui| {
            if let Some(gain) = self.input_gain {
                ui.label(
                    RichText::new(format!("Preamp gain: {gain:+.1} dB"))
                        .size(11.0)
                        .color(TEXT),
                );
            } else {
                ui.label(RichText::new("Preamp gain: —").size(11.0).color(MUTED));
            }
            if ui.small_button("Read gain").clicked() {
                self.wing
                    .send(WingCommand::ReadInputGain(self.settings.mic_channel));
            }
        });
        let recent = self
            .rta_last_seen
            .map(|t| t.elapsed() < Duration::from_secs(1))
            .unwrap_or(false);
        if recent {
            let input = self
                .rta_frame
                .as_ref()
                .map(|f| format!("{:.1} dB", f.input_db))
                .unwrap_or_else(|| "—".into());
            ui.label(
                RichText::new(format!(
                    "WING RTA streaming · 120 bands · CH{} input {}",
                    self.settings.mic_channel, input
                ))
                .size(11.0)
                .color(OK),
            );
        } else if self.identity.is_some() {
            ui.label(
                RichText::new("Connected; waiting for the WING RTA stream…")
                    .size(11.0)
                    .color(WARN),
            );
        } else {
            ui.label(
                RichText::new(
                    "Connect the WING on the Console step to start the network RTA. No audio \
                         device is opened in this mode.",
                )
                .size(11.0)
                .color(MUTED),
            );
        }
        ui.label(
            RichText::new(
                "The microphone still plugs into the WING. The app never changes input \
                     routing; only the WING RTA source is temporarily pointed at that input.",
            )
            .size(10.0)
            .color(MUTED),
        );
    }

    fn setup_mic_troubleshooting(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Troubleshoot the input")
            .default_open(self.mic_permission.is_denied() || self.last_audio_error.is_some())
            .show(ui, |ui| {
                let permission_color = if self.mic_permission.is_denied() {
                    DANGER
                } else if self.mic_permission == MicPermission::Authorized {
                    OK
                } else {
                    WARN
                };
                ui.horizontal(|ui| {
                    ui.label("macOS permission");
                    ui.label(
                        RichText::new(self.mic_permission.label())
                            .size(12.0)
                            .color(permission_color),
                    );
                    if ui.small_button("Open Microphone Settings").clicked() {
                        self.open_microphone_settings();
                    }
                    if ui.small_button("Refresh status").clicked() {
                        self.mic_permission = mic_permission::current();
                    }
                });
                ui.label(
                    RichText::new(self.mic_permission.detail())
                        .size(10.5)
                        .color(MUTED),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.audio_diagnostic_running,
                            accent_button("Test microphone"),
                        )
                        .clicked()
                    {
                        self.start_audio_diagnostic();
                    }
                    if self.audio_diagnostic_running {
                        ui.add(egui::Spinner::new().size(15.0));
                        ui.label(
                            RichText::new("Opening the selected input for two seconds…")
                                .size(11.0)
                                .color(MUTED),
                        );
                    }
                });
                if let Some(diagnostic) = &self.audio_diagnostic {
                    ui.add_space(4.0);
                    let color = if diagnostic.permission == CapturePermission::Granted {
                        OK
                    } else if diagnostic.permission == CapturePermission::Denied {
                        DANGER
                    } else {
                        WARN
                    };
                    if diagnostic.active_stream {
                        ui.label(
                            RichText::new(format!(
                                "{} · capture is already running · {} input(s) found",
                                diagnostic.permission.label(),
                                diagnostic.devices.len()
                            ))
                            .size(11.0)
                            .color(color),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "{} · {} frame(s) · {} input(s) found",
                                diagnostic.permission.label(),
                                diagnostic.frames,
                                diagnostic.devices.len()
                            ))
                            .size(11.0)
                            .color(color),
                        );
                    }
                    if !diagnostic.device_name.is_empty() {
                        ui.label(
                            RichText::new(format!("Device: {}", diagnostic.device_name))
                                .size(11.0)
                                .color(TEXT),
                        );
                    }
                    if diagnostic.status.sample_rate > 0 {
                        ui.label(
                            RichText::new(format!(
                                "Stream: {} Hz · {} channels · input {}",
                                diagnostic.status.sample_rate,
                                diagnostic.status.channels,
                                diagnostic.status.channel + 1
                            ))
                            .size(11.0)
                            .color(MUTED),
                        );
                    }
                    for error in &diagnostic.errors {
                        ui.label(RichText::new(error).size(11.0).color(DANGER));
                    }
                } else if let Some(error) = &self.last_audio_error {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Last capture error: {error}"))
                            .size(11.0)
                            .color(DANGER),
                    );
                }
                ui.label(
                    RichText::new(
                        "The test uses the device and channel above. If macOS asks for \
                         microphone access, choose Allow, then test again if the first \
                         attempt was interrupted.",
                    )
                    .size(10.5)
                    .color(MUTED),
                );
            });
    }

    fn setup_mic_calibration(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Calibration (optional)")
            .default_open(false)
            .show(ui, |ui| {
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
                            "Loaded: {} · {} points · correction is subtracted from the \
                             spectrum",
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
    }

    fn setup_target(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        step_card(
            ui,
            3,
            "Choose what to tune",
            "The app only writes the GEQ you select here.",
            |ui| {
                let destination = self
                    .destination
                    .and_then(|d| self.destination_info(d))
                    .map(|s| format!("{} · {}", s.destination, self.insert_point))
                    .unwrap_or_else(|| "Not selected".into());
                let slot = self
                    .geq_slot
                    .map(|s| format!("FX{s} · 31-band"))
                    .unwrap_or_else(|| "Not read yet".into());
                ui.horizontal_wrapped(|ui| {
                    stat(ui, "Speaker bus", destination);
                    stat(ui, "Correction", slot);
                    stat(ui, "Target", self.goal_label());
                });
                ui.label(
                    RichText::new(
                        "Recommended for most rooms: the app tunes the main speaker bus, writes \
                     one 31-band GEQ and aims for a flat room. Open the advanced controls only \
                     if your PA is routed somewhere else.",
                    )
                    .size(10.0)
                    .color(MUTED),
                );
                ui.add_space(6.0);
                let geq_ready = self.geq_current.is_some();
                ui.horizontal(|ui| {
                    if let Some(slot) = self.geq_slot {
                        let read = if geq_ready {
                            secondary_button("Read GEQ again")
                        } else {
                            accent_button("Read GEQ")
                        };
                        if ui.add(read).clicked() {
                            self.wing.send(WingCommand::ReadGeq(slot));
                            self.ok("Reading the selected GEQ…");
                        }
                        if let Some(dest) = self.destination {
                            if ui.add(secondary_button("Verify insert")).clicked() {
                                self.wing.send(WingCommand::VerifyDestination {
                                    destination: dest,
                                    point: self.insert_point,
                                    slot,
                                });
                            }
                        }
                    } else {
                        if self.geq_slots.is_empty() {
                            ui.label(
                                RichText::new("Connect the WING to load its GEQ slots.")
                                    .size(10.0)
                                    .color(MUTED),
                            );
                            if ui.add(secondary_button("Open console")).clicked() {
                                self.setup_step = 0;
                            }
                        } else {
                            ui.label(RichText::new("GEQ slot").size(10.0).color(MUTED));
                            let mut choose = None;
                            egui::ComboBox::from_id_salt("target_slot")
                                .width(150.0)
                                .selected_text("Choose a slot")
                                .show_ui(ui, |ui| {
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
                                });
                            if let Some(slot) = choose {
                                self.set_geq_slot(slot);
                            }
                        }
                    }
                    if geq_ready {
                        ui.label(
                            RichText::new("GEQ ready for correction.")
                                .size(10.0)
                                .color(OK),
                        );
                    }
                });
                self.setup_target_advanced(ui);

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
                }
                if self.inventory.is_empty() && self.identity.is_some() {
                    ui.label(
                        RichText::new("No strips loaded. Refresh the console connection.")
                            .size(11.0)
                            .color(WARN),
                    );
                }
            },
        );

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add(secondary_button("← Back")).clicked() {
                self.setup_step = 1;
            }
            if action_button(ui, self.can_auto_tune(), "Finish setup → Tune the room").clicked() {
                self.tab = Tab::Start;
            }
            if !self.can_auto_tune() {
                ui.label(
                    RichText::new("Read the GEQ and wait for the wireless RTA to finish setup.")
                        .size(9.5)
                        .color(MUTED),
                );
            }
        });
    }

    fn setup_target_advanced(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        egui::CollapsingHeader::new(
            RichText::new("Change routing, GEQ slot or target (advanced)")
                .size(10.5)
                .color(MUTED),
        )
        .default_open(false)
        .show(ui, |ui| {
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
            });
            ui.horizontal(|ui| {
                ui.label("Goal");
                egui::ComboBox::from_id_salt("target_select")
                    .width(240.0)
                    .selected_text(self.goal_label())
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                self.selected_curve_id.is_none(),
                                "Flat response (built-in)",
                            )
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
                if ui.button("Edit target…").clicked() {
                    self.target_editor_open = true;
                }
            });
            ui.label(
                RichText::new(
                    "Flat aims for an even room response; a saved target curve shapes it.",
                )
                .size(10.5)
                .color(MUTED),
            );
        });
    }

    fn setup_advanced(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        egui::CollapsingHeader::new(
            RichText::new("Test noise & measurement (advanced)")
                .size(12.0)
                .strong()
                .color(TEXT),
        )
        .default_open(false)
        .show(ui, |ui| {
            ui.add_space(4.0);
            card(ui, "WING pink noise", |ui| {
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
                        "The WING oscillator is audible. The app starts and mutes it for a \
                             measurement but never changes routing; the WING must route OSC to \
                             the PA.",
                    )
                    .size(10.5)
                    .color(MUTED),
                );
            });
            ui.add_space(8.0);
            card(ui, "Measurement options", |ui| {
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
                });
                ui.label(
                    RichText::new("The guided measurement uses these values.")
                        .size(10.5)
                        .color(MUTED),
                );
            });
        });
    }
}

fn device_title(device: &InputDeviceInfo) -> String {
    if is_wing_audio_device(device) && !device.name.to_lowercase().contains("wing") {
        format!("WING USB · {}", device.name)
    } else {
        device.name.clone()
    }
}
