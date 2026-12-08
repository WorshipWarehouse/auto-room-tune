use super::common::*;
use crate::*;
use audio_engine::InputDeviceInfo;
use eframe::egui;
use egui::*;
use std::time::Duration;
use storage::MeasurementSource;

impl AutoEqApp {
    pub(crate) fn ui_setup(&mut self, ui: &mut egui::Ui) {
        let (title, subtitle) = match self.setup_step.min(2) {
            0 => (
                "Connect the console".to_string(),
                "Put the WING on this network and enter its address. That is the whole first step."
                    .to_string(),
            ),
            1 => (
                "Where's the mic?".to_string(),
                "The mic stays plugged into the WING; this Mac listens over the network."
                    .to_string(),
            ),
            _ => (
                "What should we fix?".to_string(),
                if self.settings.stereo_pair {
                    format!(
                        "Tuning the {} speaker only. Choose its output and the EQ the app may adjust.",
                        self.settings.pair_side.label().to_lowercase()
                    )
                } else {
                    "Choose the speaker output and the EQ the app may adjust. It never touches \
                     anything else."
                        .to_string()
                },
            ),
        };
        page_header(ui, None, &title, &subtitle);
        match self.setup_step.min(2) {
            0 => self.setup_console(ui),
            1 => self.setup_mic(ui),
            _ => self.setup_target(ui),
        }
        // The target step owns its own footer; the other steps close with the
        // test-tone panel instead.
        if self.setup_step.min(2) != 2 {
            self.setup_advanced(ui);
        }
    }

    fn setup_console(&mut self, ui: &mut egui::Ui) {
        step_card(
            ui,
            1,
            "Console address",
            "Where the app should look for the WING.",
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
                    if self.identity.is_some() {
                        let can_disconnect = !self.run_active();
                        if ui
                            .add_enabled(can_disconnect, egui::Button::new("Disconnect"))
                            .on_hover_text(
                                "Restores the RTA and preamp before closing the session. Stop the \
                                 current action first.",
                            )
                            .clicked()
                        {
                            self.disconnect_console();
                        }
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
                        ui.label(RichText::new("●").size(TYPE_BODY).color(OK));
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
                                    ui.label(RichText::new("Model").size(TYPE_BODY).color(MUTED));
                                    ui.label(
                                        RichText::new(id.model.as_deref().unwrap_or("—"))
                                            .size(TYPE_BODY)
                                            .color(TEXT),
                                    );
                                    ui.end_row();
                                    ui.label(RichText::new("Serial").size(TYPE_BODY).color(MUTED));
                                    ui.label(RichText::new(&id.serial).size(TYPE_BODY).color(TEXT));
                                    ui.end_row();
                                    ui.label(
                                        RichText::new("Firmware").size(TYPE_BODY).color(MUTED),
                                    );
                                    ui.label(
                                        RichText::new(&id.firmware).size(TYPE_BODY).color(TEXT),
                                    );
                                    ui.end_row();
                                });
                        });
                } else {
                    ui.add_space(4.0);
                    body_text(
                        ui,
                        "Not connected yet. Once it is, the app only reads the console and \
                     writes the EQ you pick here.",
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

        ui.add_space(6.0);
        hint(
            ui,
            "You will need: the console on this network, a measurement mic on one of its \
             inputs, and a room quiet enough to hear a test tone.",
        );
    }

    fn setup_mic(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        let wireless = self.settings.measurement_source == MeasurementSource::WingNetwork;
        let powered = if wireless {
            self.settings.mic_preflight_confirmed
        } else {
            self.settings.usb_preflight_confirmed
        };
        let hearing = self.mic_is_live();
        panel(ui, |ui| {
            substep(ui, 1, "How should the app hear the mic?", false, |ui| {
                let gap = 10.0;
                let width = ((ui.available_width() - gap) / 2.0).max(140.0);
                ui.spacing_mut().item_spacing.x = gap;
                ui.horizontal(|ui| {
                    if option_card(
                        ui,
                        width,
                        "Through the console",
                        "Recommended. No cable to this Mac.",
                        wireless,
                    ) {
                        self.set_measurement_source(MeasurementSource::WingNetwork);
                    }
                    if option_card(
                        ui,
                        width,
                        "Through a USB cable",
                        "Uses the WING's USB audio interface. Auto-tune needs the network option.",
                        !wireless,
                    ) {
                        self.set_measurement_source(MeasurementSource::UsbAudio);
                    }
                });
                ui.add_space(10.0);
                if wireless {
                    self.mic_input_row(ui);
                } else {
                    self.mic_usb_row(ui);
                }
            });
            substep(ui, 2, "Is the mic powered and plugged in?", powered, |ui| {
                let mut identified = powered;
                let label = if wireless {
                    format!(
                        "Phantom power is on and input CH{} has the measurement mic",
                        self.settings.mic_channel
                    )
                } else {
                    "The selected USB input and channel carry the measurement mic".into()
                };
                if ui
                    .add_enabled(
                        !self.run_active(),
                        egui::Checkbox::new(&mut identified, label),
                    )
                    .changed()
                {
                    if wireless {
                        self.settings.mic_preflight_confirmed = identified;
                    } else {
                        self.settings.usb_preflight_confirmed = identified;
                    }
                    self.persist_settings();
                }
                hint(
                    ui,
                    "The app cannot check phantom power, so it asks you once.",
                );
            });
            substep(ui, 3, "Can the app hear it?", hearing, |ui| {
                self.mic_status_row(ui);
            });
            self.setup_mic_advanced(ui);
        });
    }

    /// Pinned navigation for the three setup steps. Living outside the scroll
    /// area means Continue is always on screen, however tall a step becomes.
    pub(crate) fn setup_footer(&mut self, ui: &mut egui::Ui) {
        let step = self.setup_step.min(2);
        let (enabled, label, hint) = match step {
            0 => (
                self.identity.is_some(),
                "Next: the mic →",
                "Connect the console to continue.",
            ),
            1 => {
                let hint = if self.identity.is_none() {
                    "Connect the console to continue."
                } else if !self.input_ready() {
                    if self.wants_rta() && self.rta_channel_applied != self.settings.mic_channel {
                        "Press Use this input so the meter follows the chosen channel."
                    } else if !self.wants_rta() && self.audio_status.running {
                        "Stop capture and start it again on the chosen input."
                    } else {
                        "Wait until the mic is hearing the room."
                    }
                } else if !self.measurement_identity_confirmed() {
                    "Tick the powered-mic check above."
                } else {
                    ""
                };
                (hint.is_empty(), "Next: the speakers →", hint)
            }
            _ => {
                let blockers = self.measurement_blockers();
                let hint = blockers.first().copied().unwrap_or("");
                (hint.is_empty(), "Next: measure the room →", hint)
            }
        };
        ui.horizontal(|ui| {
            if step > 0 && ui.add(secondary_button("← Back")).clicked() {
                self.setup_step = step - 1;
            }
            if action_button(ui, enabled, label).clicked() {
                if step < 2 {
                    self.setup_step = step + 1;
                } else {
                    self.tab = Tab::Measure;
                }
            }
            if !enabled {
                ui.label(RichText::new(hint).size(TYPE_BODY).color(MUTED));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("Step {} of 3", step + 1))
                        .size(TYPE_SMALL)
                        .color(MUTED),
                );
            });
        });
    }

    /// Switch between the console's network meter and the WING USB interface.
    fn set_measurement_source(&mut self, source: MeasurementSource) {
        if source == self.settings.measurement_source {
            return;
        }
        if self.run_active() {
            self.error("Stop the current measurement before changing the input source.");
            return;
        }
        self.settings.measurement_source = source;
        self.settings.mic_preflight_confirmed = false;
        self.settings.usb_preflight_confirmed = false;
        self.persist_settings();
        if source == MeasurementSource::WingNetwork {
            self.restart_rta_stream();
        } else if self.audio_status.running {
            let _ = self.audio.tx.send(AudioCommand::Stop);
        }
    }

    fn mic_is_live(&self) -> bool {
        if self.settings.measurement_source == MeasurementSource::WingNetwork {
            self.rta_last_seen
                .map(|t| t.elapsed() < Duration::from_secs(1))
                .unwrap_or(false)
        } else {
            self.audio_status.running && self.input_ready()
        }
    }

    fn mic_input_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("The mic is plugged into input")
                    .size(TYPE_BODY)
                    .color(TEXT),
            );
            let mut channel = self.settings.mic_channel.clamp(1, 40) as usize;
            let busy = self.run_active();
            let response = ui
                .add_enabled(
                    !busy,
                    egui::DragValue::new(&mut channel)
                        .range(1..=40)
                        .prefix("CH "),
                )
                .on_hover_text("The WING input channel carrying the reference microphone");
            if response.changed() {
                self.settings.mic_channel = channel as u8;
                self.settings.mic_preflight_confirmed = false;
                self.persist_settings();
            }
            if !busy && response.drag_stopped() {
                self.restart_rta_stream();
            }
            if ui
                .add_enabled(!busy, secondary_button("Use this input"))
                .clicked()
            {
                self.restart_rta_stream();
            }
        });
    }

    fn mic_usb_row(&mut self, ui: &mut egui::Ui) {
        let mut selected_device = self.settings.audio_device.clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new("WING USB input").size(TYPE_BODY).color(TEXT));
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
                            self.settings.usb_preflight_confirmed = false;
                            if self.audio_status.running {
                                let _ = self.audio.tx.send(AudioCommand::Stop);
                            }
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
                    .size(TYPE_BODY)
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
                    RichText::new("Pick the WING's own USB input for the mic.")
                        .size(TYPE_BODY)
                        .color(WARN),
                );
                if ui.small_button("Use WING USB").clicked() {
                    self.settings.audio_device = Some(wing_id);
                    self.settings.input_channel = 0;
                    self.settings.usb_preflight_confirmed = false;
                    self.persist_settings();
                }
            });
        } else {
            hint(
                ui,
                "No WING USB audio input found. Connect the WING's USB port, then Refresh.",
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
            ui.label(
                RichText::new("Mic channel on that input")
                    .size(TYPE_BODY)
                    .color(TEXT),
            );
            let mut channel = self.settings.input_channel + 1;
            if ui
                .add(egui::DragValue::new(&mut channel).range(1..=channels as usize))
                .changed()
            {
                self.settings.input_channel = channel.saturating_sub(1);
                self.settings.usb_preflight_confirmed = false;
                if self.audio_status.running {
                    let _ = self.audio.tx.send(AudioCommand::Stop);
                }
            }
            ui.label(
                RichText::new(format!("of {channels}"))
                    .size(TYPE_SMALL)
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
        if self.audio_status.running {
            ui.label(
                RichText::new(format!(
                    "Capturing {} · {} Hz · {} channels · input {}",
                    self.audio_status.device_name,
                    self.audio_status.sample_rate,
                    self.audio_status.channels,
                    self.audio_status.channel + 1
                ))
                .size(TYPE_SMALL)
                .color(OK),
            );
        } else if let Some(error) = &self.audio_status.error {
            ui.label(RichText::new(error).size(TYPE_SMALL).color(DANGER));
        }
    }

    fn mic_status_row(&mut self, ui: &mut egui::Ui) {
        if self.settings.measurement_source == MeasurementSource::WingNetwork {
            if self.mic_is_live() {
                let input = self
                    .rta_frame
                    .as_ref()
                    .map(|f| format!("{:.1} dB", f.input_db))
                    .unwrap_or_else(|| "—".into());
                ui.label(
                    RichText::new(format!(
                        "Hearing the room · input CH{} · {input}",
                        self.rta_channel_applied
                    ))
                    .size(TYPE_BODY)
                    .color(OK),
                );
            } else if self.identity.is_none() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Connect the console first — the meter comes from it.")
                            .size(TYPE_BODY)
                            .color(MUTED),
                    );
                    if ui.add(secondary_button("Open Connect")).clicked() {
                        self.setup_step = 0;
                    }
                });
            } else if let Some(error) = self.rta_error.clone() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("The console's meter is unavailable: {error}"))
                            .size(TYPE_BODY)
                            .color(DANGER),
                    );
                    if ui.add(secondary_button("Retry")).clicked() {
                        self.restart_rta_stream();
                    }
                });
            } else {
                ui.label(
                    RichText::new("Connected. Waiting for the console's meter to start…")
                        .size(TYPE_BODY)
                        .color(WARN),
                );
            }
            if self.identity.is_some() && self.settings.mic_channel != self.rta_channel_applied {
                ui.label(
                    RichText::new(format!(
                        "Input is set to CH{}, but the meter is still on CH{}. Press Use this input.",
                        self.settings.mic_channel, self.rta_channel_applied
                    ))
                    .size(TYPE_BODY)
                    .color(WARN),
                );
            }
            if self.mic_is_live() {
                hint(ui, "Say something or tap the mic — the level should move.");
            }
        } else {
            if self.audio_status.running && self.input_ready() {
                ui.label(
                    RichText::new(format!(
                        "Hearing the room · {} · input {}",
                        self.audio_status.device_name,
                        self.audio_status.channel + 1
                    ))
                    .size(TYPE_BODY)
                    .color(OK),
                );
            } else if self.audio_status.running {
                ui.label(
                    RichText::new(
                        "Capture is using a different input. Stop it and start it again.",
                    )
                    .size(TYPE_BODY)
                    .color(DANGER),
                );
            } else if let Some(error) = &self.audio_status.error {
                ui.label(RichText::new(error).size(TYPE_BODY).color(DANGER));
            } else {
                ui.label(
                    RichText::new("Capture is stopped.")
                        .size(TYPE_BODY)
                        .color(MUTED),
                );
            }
            if self.mic_is_live() {
                hint(ui, "Say something or tap the mic — the level should move.");
            }
        }
    }

    fn setup_mic_advanced(&mut self, ui: &mut egui::Ui) {
        ui.add_space(2.0);
        egui::CollapsingHeader::new(
            RichText::new("Input level, troubleshooting and calibration")
                .size(TYPE_BODY)
                .color(MUTED),
        )
        .default_open(false)
        .show(ui, |ui| {
            if self.settings.measurement_source == MeasurementSource::WingNetwork {
                ui.horizontal(|ui| {
                    if let Some(gain) = self.input_gain {
                        ui.label(
                            RichText::new(format!("Console input gain: {gain:+.1} dB"))
                                .size(TYPE_SMALL)
                                .color(TEXT),
                        );
                    } else {
                        ui.label(
                            RichText::new("Console input gain: —")
                                .size(TYPE_SMALL)
                                .color(MUTED),
                        );
                    }
                    if ui.small_button("Read gain").clicked() {
                        self.wing
                            .send(WingCommand::ReadInputGain(self.settings.mic_channel));
                    }
                });
            }
            self.setup_mic_troubleshooting(ui);
            self.setup_mic_calibration(ui);
        });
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
                        .size(TYPE_BODY)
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
                    .size(TYPE_BODY)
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
        if let Some(osc) = self.live_other_oscillator().cloned() {
            ui.label(
                RichText::new(format!(
                    "The console's test tone OSC{} is already playing ({} at {:+.1} dB). Mute \
                     it on the WING before measuring.",
                    osc.index, osc.mode, osc.level_db
                ))
                .size(TYPE_BODY)
                .color(DANGER),
            );
            ui.add_space(8.0);
        }
        panel(ui, |ui| {
            substep(
                ui,
                1,
                "Which speakers are we tuning?",
                self.destination.is_some() && self.identity.is_some(),
                |ui| {
                    self.target_destination_row(ui);
                },
            );
            substep(
                ui,
                2,
                "Which EQ may the app adjust?",
                self.geq_current.is_some(),
                |ui| {
                    self.target_eq_row(ui);
                },
            );
            substep(ui, 3, "What should it sound like?", false, |ui| {
                ui.horizontal(|ui| {
                    let locked = self.run_active();
                    ui.add_enabled_ui(!locked, |ui| {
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
                                            friendly_curve_name(&saved.curve.name),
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
                    if ui
                        .add_enabled(!locked, egui::Button::new("Edit target…"))
                        .clicked()
                    {
                        self.target_editor_open = true;
                    }
                });
                hint(
                        ui,
                        "Flat keeps the sound even. A saved curve is how you ask for more bass or a softer top end.",
                    );
            });
            ui.add_space(2.0);
            egui::CollapsingHeader::new(
                RichText::new("More options — left and right speakers, insert point")
                    .size(TYPE_BODY)
                    .color(MUTED),
            )
            .default_open(false)
            .show(ui, |ui| {
                self.setup_speaker_pair(ui);
                if self.destination.is_some() && self.geq_slot != Some(PIA_SLOT) {
                    self.insert_point_row(ui);
                }
            });
        });
    }

    fn target_destination_row(&mut self, ui: &mut egui::Ui) {
        if self.identity.is_none() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Connect the console first — the speaker list comes from it.")
                        .size(TYPE_BODY)
                        .color(MUTED),
                );
                if ui.add(secondary_button("Open Connect")).clicked() {
                    self.setup_step = 0;
                }
            });
            return;
        }
        if self.inventory.is_empty() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Reading the console's outputs…")
                        .size(TYPE_BODY)
                        .color(MUTED),
                );
                if ui.add(secondary_button("Refresh")).clicked() {
                    self.wing.send(WingCommand::RefreshInventory);
                }
            });
            return;
        }
        let current = self
            .destination
            .and_then(|d| self.destination_info(d))
            .map(|s| format!("{} — {}", s.destination, s.name))
            .unwrap_or_else(|| "Choose an output".into());
        let mut choose = None;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("target_destination")
                .width(340.0)
                .selected_text(current)
                .show_ui(ui, |ui| {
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
                });
            if ui.add(secondary_button("Refresh")).clicked() {
                self.wing.send(WingCommand::RefreshInventory);
            }
        });
        if let Some(dest) = choose {
            self.set_destination(dest);
        }
        hint(
            ui,
            "Pick the bus or channel your PA is connected to. Nothing is written until you confirm a tune.",
        );
    }

    fn target_eq_row(&mut self, ui: &mut egui::Ui) {
        if self.identity.is_none() {
            hint(ui, "Connect the console first — its EQ list comes from it.");
            return;
        }
        let Some(dest) = self.destination else {
            hint(ui, "Choose the speakers above first.");
            return;
        };
        let geq_ready = self.geq_current.is_some();
        // The built-in EQ is an alternative to a loaded FX GEQ, not a separate
        // workflow. It is offered on every bus, matrix and main — including
        // each side of the left/right pair — so a rig with only two FX slots
        // can still tune the subs without giving one up.
        if pia_destination_ok(dest) {
            let selected = self.geq_slot == Some(PIA_SLOT);
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(selected, "Use the console's built-in EQ (PIA 560)")
                    .clicked()
                {
                    self.set_pia_eq(dest);
                }
                if selected {
                    let label = if geq_ready { "Read again" } else { "Read EQ" };
                    if ui.add(secondary_button(label)).clicked() {
                        self.read_geq(dest, PIA_SLOT);
                    }
                }
            });
            if selected {
                hint(
                    ui,
                    "No FX slot or insert used. Ten fixed bands, so the correction is coarser \
                     than a 31-band GEQ. The console must already have this EQ switched on for \
                     that output.",
                );
            } else {
                hint(
                    ui,
                    "No FX slot free? The console's own EQ needs no insert and no extra gear.",
                );
            }
        }
        if self.geq_slot == Some(PIA_SLOT)
            && !self.geq_slots.is_empty()
            && ui
                .add(secondary_button("Use an FX-slot EQ instead"))
                .clicked()
        {
            if let Some(slot) = self.geq_slots.first().map(|s| s.slot) {
                self.set_geq_slot(slot);
            }
        }
        if self.geq_slot != Some(PIA_SLOT) {
            if self.geq_slots.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("No extra EQ is loaded on the console yet.")
                            .size(TYPE_BODY)
                            .color(WARN),
                    );
                    if ui.add(secondary_button("Refresh slots")).clicked() {
                        self.wing.send(WingCommand::ListGeqSlots);
                    }
                });
                hint(ui, "Load an EQ in an FX slot on the WING, then refresh.");
            } else {
                let mut choose = None;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("EQ the app may change")
                            .size(TYPE_BODY)
                            .color(TEXT),
                    );
                    egui::ComboBox::from_id_salt("target_slot")
                        .width(180.0)
                        .selected_text(
                            self.geq_slot
                                .map(|s| format!("FX{s}"))
                                .unwrap_or_else(|| "Choose a slot".into()),
                        )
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
                    if let Some(slot) = self.geq_slot {
                        let label = if geq_ready { "Read again" } else { "Read EQ" };
                        if ui.add(secondary_button(label)).clicked() {
                            self.read_geq(dest, slot);
                        }
                        if ui.add(secondary_button("Check the insert")).clicked() {
                            if self.run_active() {
                                self.error(
                                    "Stop the current measurement before checking the insert.",
                                );
                            } else {
                                self.wing.send(WingCommand::VerifyDestination {
                                    destination: dest,
                                    point: self.insert_point,
                                    slot,
                                });
                            }
                        }
                    }
                });
                self.insert_warning_row(ui, dest);
            }
        }
        if let Some(state) = &self.geq_current {
            let changed = state.gains_db.iter().filter(|g| g.abs() > 0.125).count();
            ui.label(
                RichText::new(format!(
                    "Read · {} band(s) already adjusted · max {:.2} dB",
                    changed,
                    state.max_abs_gain()
                ))
                .size(TYPE_BODY)
                .color(OK),
            );
        } else if self.geq_slot.is_some() {
            hint(
                ui,
                "Read the EQ so the app knows what is already there before it changes anything.",
            );
        }
    }

    fn read_geq(&mut self, destination: Destination, slot: u8) {
        if self.run_active() {
            self.error("Stop the current measurement before reading the EQ.");
            return;
        }
        self.wing.send(WingCommand::ReadGeq { slot, destination });
        self.ok(if slot == PIA_SLOT {
            "Reading the built-in EQ…"
        } else {
            "Reading the selected GEQ…"
        });
    }

    fn insert_warning_row(&mut self, ui: &mut egui::Ui, dest: Destination) {
        let Some(info) = self.destination_info(dest) else {
            return;
        };
        let insert = self.selected_insert(info);
        let warning = match insert.fx {
            Some(slot) if !self.geq_slots.iter().any(|s| s.slot == slot) => Some(format!(
                "The console has an effect at the {} insert, but it is not an EQ \
                 the app can adjust. Load an EQ there, or change the insert point.",
                self.insert_point
            )),
            Some(_) if !insert.on => Some(format!(
                "The EQ at the {} insert is switched off on the console. Switch it on, \
                 or choose another insert point.",
                self.insert_point
            )),
            Some(slot) if self.geq_slot != Some(slot) => Some(format!(
                "FX{slot} is inserted at the {} insert on {dest}, but {} is selected.",
                self.insert_point,
                self.geq_slot
                    .map(|s| format!("FX{s}"))
                    .unwrap_or_else(|| "no GEQ".into())
            )),
            None => Some(format!(
                "Nothing is inserted at the {} insert on {dest}. Insert an EQ there, or \
                 change the insert point.",
                self.insert_point
            )),
            _ => None,
        };
        if let Some(warning) = warning {
            ui.label(RichText::new(warning).size(TYPE_BODY).color(WARN));
        }
    }

    fn insert_point_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Insert point").size(TYPE_BODY).color(TEXT));
            let mut point = self.insert_point;
            egui::ComboBox::from_id_salt("insert_point")
                .width(80.0)
                .selected_text(match point {
                    InsertPoint::Pre => "Pre",
                    InsertPoint::Post => "Post",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut point, InsertPoint::Pre, "Pre");
                    ui.selectable_value(&mut point, InsertPoint::Post, "Post");
                });
            if point != self.insert_point {
                if self.run_active() {
                    self.error("Stop the current measurement before changing the insert point.");
                } else {
                    self.insert_point = point;
                    self.settings.insert_point = point;
                    self.destination_verified = None;
                    let inserted = self
                        .destination
                        .and_then(|dest| self.destination_info(dest))
                        .and_then(|info| inserted_geq_slot(info, point, &self.geq_slots));
                    if inserted != self.geq_slot {
                        self.geq_current = None;
                    }
                    self.geq_slot = inserted;
                    self.settings.fx_slot = inserted;
                    self.save_active_speaker_profile();
                    self.persist_settings();
                }
            }
            hint(ui, "Most rooms use Post.");
        });
    }

    fn setup_speaker_pair(&mut self, ui: &mut egui::Ui) {
        let other_live = self.live_other_oscillator().cloned();
        card(ui, "Speaker pair", |ui| {
            let mut enabled = self.settings.stereo_pair;
            if ui
                .add_enabled(
                    !self.run_active(),
                    egui::Checkbox::new(&mut enabled, "Tune left and right speakers separately"),
                )
                .on_hover_text("Off keeps the single-bus workflow. On gives Left and Right their own EQ and destination.")
                .changed()
            {
                self.set_stereo_pair(enabled);
            }
            if !self.settings.stereo_pair {
                ui.label(
                    RichText::new(
                        "Off: one target and one EQ, as before. Turn this on when left and right \
                         have their own inserts.",
                    )
                    .size(TYPE_BODY)
                    .color(MUTED),
                );
                return;
            }

            let left_summary = self.speaker_side_summary(PairSide::Left);
            let right_summary = self.speaker_side_summary(PairSide::Right);
            let active = self.settings.pair_side;
            let switching_allowed = !self.run_active();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                for side in [PairSide::Left, PairSide::Right] {
                    let selected = active == side;
                    let label = format!("{} speaker", side.label());
                    if ui
                        .add_enabled(
                            switching_allowed,
                            egui::Button::new(RichText::new(label).size(12.0).strong())
                                .fill(if selected { ACCENT_SOFT } else { PANEL_ALT })
                                .stroke(egui::Stroke::new(
                                    1.0,
                                    if selected { ACCENT } else { BORDER },
                                )),
                        )
                        .clicked()
                        && !selected
                    {
                        self.switch_pair_side(side);
                    }
                    ui.label(
                        RichText::new(if side == PairSide::Left {
                            left_summary.clone()
                        } else {
                            right_summary.clone()
                        })
                        .size(9.5)
                        .color(if selected { TEXT } else { MUTED }),
                    );
                    if side == PairSide::Left {
                        ui.separator();
                    }
                }
            });
            ui.label(
                RichText::new(format!(
                    "Tuning the {} side. Read its EQ. The app mutes the other channels and outputs \
                     for each capture, then restores them. Switch sides after the result is \
                     written.",
                    active.label()
                ))
                .size(TYPE_BODY)
                .color(ACCENT),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Tuning subs or another output as well? Turn this pair off, choose that output \
                     and the console's built-in EQ, then turn the pair back on. Both side \
                     bindings are kept.",
                )
                .size(TYPE_BODY)
                .color(MUTED),
            );

            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "The app mutes every other console input, aux, bus, matrix and main for each \
                     capture, then restores them. Your reference mic, the test-signal feed and the \
                     selected speaker stay live.",
                )
                .size(TYPE_BODY)
                .color(MUTED),
            );
            if let Some(osc) = &other_live {
                ui.label(
                    RichText::new(format!(
                        "The console's test tone OSC{} is already playing ({} at {:+.1} dB). \
                         Mute it on the WING before measuring — the app refuses to run while it \
                         is audible.",
                        osc.index, osc.mode, osc.level_db
                    ))
                    .size(TYPE_BODY)
                    .color(DANGER),
                );
            }
        });
    }

    fn setup_advanced(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        egui::CollapsingHeader::new(
            RichText::new("Test tone and timing — you can skip this")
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
                        if ui.add(danger_button("Stop test noise")).clicked() {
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
                    .size(TYPE_BODY)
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
                        .size(TYPE_BODY)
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
