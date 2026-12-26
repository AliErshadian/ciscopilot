use eframe::egui;
use std::fs;

use crate::gui::state::{
    SharedTopology,
    SharedDiscoveryProgress,
};

use crate::topology::models::NetworkTopology;
use crate::topology::recursive::DiscoveryProgress;

pub struct CiscoPilotApp {
    topology: Option<NetworkTopology>,
    selected_device: Option<String>,
    status_message: String,
    topology_path: String,

    shared_topology: SharedTopology,
    shared_progress: SharedDiscoveryProgress,

    discovery_progress: Option<DiscoveryProgress>,
}

impl CiscoPilotApp {
    pub fn new(
        _cc: &eframe::CreationContext<'_>,
        shared_topology: SharedTopology,
        shared_progress: SharedDiscoveryProgress,
    ) -> Self {
        Self {
            topology: None,
            selected_device: None,
            status_message: "Waiting for discovery...".to_string(),
            topology_path: "logs/topology/network_topology.json".to_string(),
            shared_topology,
            shared_progress,
            discovery_progress: None,
        }
    }


    // --------------------------------------------------
    // LOAD TOPOLOGY FROM JSON
    // --------------------------------------------------

    fn reload_topology(&mut self) {
        match fs::read_to_string(&self.topology_path) {
            Ok(content) => {
                match serde_json::from_str::<NetworkTopology>(&content) {
                    Ok(topology) => {
                        self.topology = Some(topology);

                        self.status_message =
                            "Topology loaded successfully".to_string();
                    }

                    Err(error) => {
                        self.status_message =
                            format!("JSON parsing error: {}", error);
                    }
                }
            }

            Err(error) => {
                self.status_message =
                    format!("Cannot load topology: {}", error);
            }
        }
    }

    // --------------------------------------------------
    // SYNC WITH BACKEND
    // --------------------------------------------------

    fn sync_topology(&mut self) {
        let latest = match self.shared_topology.read() {
            Ok(shared) => shared.clone(),

            Err(_) => {
                self.status_message =
                    "Cannot read shared topology state".to_string();

                return;
            }
        };

        if let Some(topology) = latest {
            let changed = self.topology.as_ref()
                .map(|current| {
                    current.generated_at != topology.generated_at
                })
                .unwrap_or(true);

            if changed {
                self.topology = Some(topology);

                self.status_message =
                    "Live topology updated".to_string();
            }
        }
    }

    // --------------------------------------------------
    // SIDEBAR
    // --------------------------------------------------

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .resizable(true)
            .default_width(220.0)
            .show(ctx, |ui| {
                ui.heading("CiscoPilot");

                ui.label("Network Automation");

                ui.separator();

                ui.label("NAVIGATION");

                let _ = ui.selectable_label(
                    true,
                    "Network Topology",
                );

                let _ = ui.selectable_label(
                    false,
                    "Devices",
                );

                let _ = ui.selectable_label(
                    false,
                    "Interfaces",
                );

                let _ = ui.selectable_label(
                    false,
                    "Monitoring",
                );

                let _ = ui.selectable_label(
                    false,
                    "Events",
                );

                ui.separator();

                if ui.button("Refresh Topology").clicked() {
                    self.reload_topology();
                    self.sync_topology();
                }

                ui.with_layout(
                    egui::Layout::bottom_up(egui::Align::LEFT),
                    |ui| {
                        ui.separator();

                        ui.label("CiscoPilot v0.1.0");

                        ui.label("Rust Network Automation");
                    },
                );
            });
    }

    // --------------------------------------------------
    // DEVICE DETAILS
    // --------------------------------------------------

    fn render_device_details(
        &self,
        ui: &mut egui::Ui,
    ) {
        ui.heading("Device Details");

        ui.separator();

        let Some(selected) = &self.selected_device else {
            ui.label("Select a router to view its details.");
            return;
        };

        let Some(topology) = &self.topology else {
            ui.label("No topology data available.");
            return;
        };

        let Some(node) = topology.nodes.iter().find(|node| {
            &node.name == selected
        }) else {
            ui.label("Device not found.");
            return;
        };

        ui.heading(&node.name);

        ui.separator();

        ui.label(format!(
            "Hostname: {}",
            node.name
        ));

        ui.label(format!(
            "Management IP: {}",
            node.ip_address
        ));

        ui.label(format!(
            "Discovery depth: {}",
            node.depth
        ));

        ui.horizontal(|ui| {
            ui.label("Status:");

            if node.reachable {
                ui.colored_label(
                    egui::Color32::GREEN,
                    "ONLINE",
                );
            } else {
                ui.colored_label(
                    egui::Color32::RED,
                    "OFFLINE",
                );
            }
        });

        ui.separator();

        ui.label("CDP Connections");

        let mut connection_count = 0;

        for link in &topology.links {
            if link.local_device == node.name {
                connection_count += 1;

                ui.group(|ui| {
                    ui.label(format!(
                        "Remote: {}",
                        link.remote_device
                    ));

                    ui.label(format!(
                        "Local: {}",
                        link.local_interface
                    ));

                    ui.label(format!(
                        "Remote: {}",
                        link.remote_interface
                    ));

                    ui.label(format!(
                        "Protocol: {}",
                        link.protocol
                    ));
                });
            }
        }

        if connection_count == 0 {
            ui.label("No outgoing connections found.");
        }
    }

    // --------------------------------------------------
    // HEADER
    // --------------------------------------------------

    fn render_header(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("header")
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Network Topology");

                    ui.separator();

                    ui.label(&self.status_message);

                    if ui.button("Refresh").clicked() {
                        self.reload_topology();
                        self.sync_topology();
                    }
                });
            });
    }

    // --------------------------------------------------
    // STATISTICS
    // --------------------------------------------------

    fn render_statistics(
        ui: &mut egui::Ui,
        topology: &NetworkTopology,
    ) {
        let online = topology.nodes
            .iter()
            .filter(|node| node.reachable)
            .count();

        let offline = topology.nodes.len() - online;

        ui.horizontal(|ui| {
            ui.group(|ui| {
                ui.label("TOTAL DEVICES");

                ui.heading(
                    topology.nodes.len().to_string()
                );
            });

            ui.group(|ui| {
                ui.label("ONLINE");

                ui.colored_label(
                    egui::Color32::GREEN,
                    online.to_string(),
                );
            });

            ui.group(|ui| {
                ui.label("OFFLINE");

                ui.colored_label(
                    egui::Color32::RED,
                    offline.to_string(),
                );
            });

            ui.group(|ui| {
                ui.label("CONNECTIONS");

                ui.heading(
                    topology.links.len().to_string()
                );
            });

            ui.group(|ui| {
                ui.label("UNKNOWN");

                ui.heading(
                    topology.unknown_neighbors.len().to_string()
                );
            });
        });
    }
}

// --------------------------------------------------
// EFRAME UPDATE
// --------------------------------------------------

impl eframe::App for CiscoPilotApp {
    fn update(
        &mut self,
        ctx: &egui::Context,
        _frame: &mut eframe::Frame,
    ) {
        // Synchronize backend data.
        self.sync_topology();

        // Sidebar.
        self.render_sidebar(ctx);

        // Header.
        self.render_header(ctx);

        // Device details panel.
        egui::SidePanel::right("device_details")
            .resizable(true)
            .default_width(250.0)
            .show(ctx, |ui| {
                self.render_device_details(ui);
            });

        // Main topology panel.
        egui::CentralPanel::default()
            .show(ctx, |ui| {
                if let Some(topology) = &self.topology {
                    Self::render_statistics(
                        ui,
                        topology,
                    );

                    ui.separator();

                    ui.heading("Network Map");

                    ui.label(format!(
                        "Last discovery: {}",
                        topology.generated_at
                    ));

                    ui.separator();

                    crate::gui::topology_view::draw_topology(
                        ui,
                        topology,
                        &mut self.selected_device,
                    );
                } else {
                    ui.centered_and_justified(|ui| {
                        ui.heading(
                            "No topology data available"
                        );

                        ui.label(
                            &self.status_message
                        );

                        ui.label(
                            "Waiting for backend discovery..."
                        );
                    });
                }
            });

        // Keep the GUI responsive and periodically sync.
        ctx.request_repaint_after(
            std::time::Duration::from_secs(1)
        );
    }
}
