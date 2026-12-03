use super::common::*;
use crate::*;
use eframe::egui;
use egui::*;

impl AutoEqApp {
    pub(crate) fn ui_connection(&mut self, ui: &mut egui::Ui) {
        page_title(
            ui,
            "Connection",
            "Connect to the console. Access stays read-only until you confirm a write.",
        );
        card(ui, "WING console", |ui| {
            ui.horizontal(|ui| {
                ui.label("Address");
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.wing_host)
                        .desired_width(190.0)
                        .hint_text("192.168.1.50"),
                );
                if ui
                    .add(accent_button("Connect"))
                    .on_hover_text("Open a read-only session on TCP 2222")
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
                if ui.add(egui::Button::new("Disconnect")).clicked() {
                    self.wing.send(WingCommand::Disconnect);
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add(egui::Button::new("Discover consoles"))
                    .on_hover_text("IPv4 broadcast discovery on directly attached networks")
                    .clicked()
                {
                    self.scanning = true;
                    self.discovered.clear();
                    self.wing.send(WingCommand::Scan);
                }
                if self.scanning {
                    ui.spinner();
                    ui.label(
                        RichText::new("Probing local interfaces…")
                            .size(11.0)
                            .color(MUTED),
                    );
                }
            });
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
        });

        ui.add_space(8.0);
        card(ui, "Console", |ui| match &self.identity {
            Some(id) => {
                kv(ui, "Name", &id.name);
                kv(ui, "Address", &id.host);
                kv(ui, "Firmware", &id.firmware);
                kv(ui, "Serial", &id.serial);
                if let Some(model) = &id.model {
                    kv(ui, "Model", model);
                }
                ui.add_space(6.0);
                if ui.button("Refresh channels and insert state").clicked() {
                    self.wing.send(WingCommand::RefreshInventory);
                    self.wing.send(WingCommand::ListGeqSlots);
                }
            }
            None => {
                ui.label(
                    RichText::new("No console connected. Connection is read-only.").color(MUTED),
                );
            }
        });

        ui.add_space(8.0);
        card(ui, "Protocol notes", |ui| {
            ui.label(
                RichText::new(
                    "The app uses libwing's native protocol implementation on TCP 2222. GEQ \
                     children are discovered at runtime because the console's property tree is \
                     dynamic; no schema generation or model switching is performed.",
                )
                .size(11.0)
                .color(MUTED),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Discovery only covers directly attached broadcast networks. Manual IP \
                     works through routed networks.",
                )
                .size(11.0)
                .color(MUTED),
            );
        });
    }
}
