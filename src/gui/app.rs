use eframe::egui;
use std::fs;

use std::sync::Arc;
use std::sync::mpsc;

use crate::gui::pages::{Page, PageState, status_label};
use crate::gui::state::{DashboardData, SharedUi};

use crate::topology::models::NetworkTopology;
use crate::topology::recursive::DiscoveryProgress;

pub struct CiscoPilotApp {
    pub(super) topology: Option<NetworkTopology>,
    pub(super) selected_device: Option<String>,
    status_message: String,
    topology_path: String,

    pub(super) shared: SharedUi,
    revision: Option<u64>,
    reload_sender: mpsc::Sender<Result<NetworkTopology, String>>,
    reload_receiver: mpsc::Receiver<Result<NetworkTopology, String>>,
    reloading: bool,

    discovery_progress: Option<Arc<DiscoveryProgress>>,
    pub(super) page: Page,
    pub(super) pages: PageState,
    pub(super) dashboard: Arc<DashboardData>,
}

impl CiscoPilotApp {
    pub fn new(cc: &eframe::CreationContext<'_>, shared: SharedUi) -> Self {
        shared.notifications.attach(cc.egui_ctx.clone());
        let (reload_sender, reload_receiver) = mpsc::channel();

        let mut app = Self {
            topology: None,
            selected_device: None,
            status_message: "Waiting for discovery...".to_string(),
            topology_path: "logs/topology/network_topology.json".to_string(),
            shared,
            revision: None,
            reload_sender,
            reload_receiver,
            reloading: false,
            discovery_progress: None,
            page: Page::Topology,
            pages: PageState::default(),
            dashboard: Arc::new(DashboardData::default()),
        };
        app.reload_topology(&cc.egui_ctx);
        app
    }

    // --------------------------------------------------
    // LOAD TOPOLOGY FROM JSON
    // --------------------------------------------------

    fn reload_topology(&mut self, ctx: &egui::Context) {
        if self.reloading {
            return;
        }

        self.reloading = true;
        let path = self.topology_path.clone();
        let sender = self.reload_sender.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let result = fs::read_to_string(&path)
                .map_err(|error| format!("Cannot load topology: {}", error))
                .and_then(|content| {
                    serde_json::from_str::<NetworkTopology>(&content)
                        .map_err(|error| format!("JSON parsing error: {}", error))
                });

            let _ = sender.send(result);
            ctx.request_repaint();
        });
    }

    fn receive_reload(&mut self) {
        match self.reload_receiver.try_recv() {
            Ok(result) => {
                self.reloading = false;

                // Prefer live backend data over an older saved snapshot.
                let live = self
                    .shared
                    .topology
                    .read()
                    .map(|shared| shared.clone())
                    .unwrap_or(None);

                if let Some(topology) = live {
                    self.topology = Some((*topology).clone());
                    self.status_message = "Live topology updated".to_string();
                } else {
                    match result {
                        Ok(topology) => {
                            self.topology = Some(topology);
                            self.status_message = "Topology loaded successfully".to_string();
                        }
                        Err(error) => {
                            if self.topology.is_some()
                                || std::path::Path::new(&self.topology_path).exists()
                            {
                                self.status_message = error;
                            } else {
                                self.status_message = "Waiting for discovery...".to_string();
                            }
                        }
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.reloading = false;
            }
        }
    }

    // --------------------------------------------------
    // SYNC WITH BACKEND
    // --------------------------------------------------

    fn sync_topology(&mut self) {
        let revision = self.shared.notifications.revision();

        if self.revision == Some(revision) {
            return;
        }

        let latest = match self.shared.topology.read() {
            Ok(shared) => shared.clone(),
            Err(_) => {
                self.status_message = "Cannot read shared topology state".to_string();
                return;
            }
        };

        match self.shared.progress.read() {
            Ok(progress) => {
                self.discovery_progress = progress.clone();
            }
            Err(_) => {
                self.status_message = "Cannot read discovery progress".to_string();
                return;
            }
        }

        if let Some(topology) = latest {
            self.topology = Some((*topology).clone());
            self.status_message = match &self.discovery_progress {
                Some(progress) => format!(
                    "{} ({}/{})",
                    progress.message, progress.scanned_devices, progress.known_devices
                ),
                None => "Live topology updated".to_string(),
            };
        }

        self.dashboard = self
            .shared
            .dashboard
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();

        self.revision = Some(revision);
    }

    pub(super) fn request_discovery(&mut self) {
        self.shared.update_dashboard(|data| data.discovering = true);
        self.shared.controls.discover_now.notify_one();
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

                for page in Page::ALL {
                    let label = if page == Page::Events {
                        format!("Events ({})", self.dashboard.events.len())
                    } else {
                        page.title().to_string()
                    };
                    ui.selectable_value(&mut self.page, page, label);
                }

                ui.separator();

                if ui.button("Refresh").clicked() {
                    self.reload_topology(ctx);
                    self.sync_topology();
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.separator();

                    ui.label("CiscoPilot v0.2.0");

                    ui.label("Rust Network Automation");
                });
            });
    }

    // --------------------------------------------------
    // DEVICE DETAILS
    // --------------------------------------------------

    fn render_device_details(&self, ui: &mut egui::Ui) {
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

        let Some(node) = topology.nodes.iter().find(|node| &node.name == selected) else {
            ui.label("Device not found.");
            return;
        };

        ui.heading(&node.name);

        ui.separator();

        ui.label(format!("Hostname: {}", node.name));

        ui.label(format!("Management IP: {}", node.ip_address));

        ui.label(format!("Discovery depth: {}", node.depth));

        ui.horizontal(|ui| {
            ui.label("Status:");
            status_label(
                ui,
                self.dashboard
                    .device_status(&node.name, self.topology.as_ref()),
            );
        });

        ui.separator();

        ui.label("CDP Connections");

        let mut connection_count = 0;

        for link in &topology.links {
            let endpoints = if link.local_device == node.name {
                Some((
                    &link.local_interface,
                    &link.remote_device,
                    &link.remote_interface,
                ))
            } else if link.remote_device == node.name {
                Some((
                    &link.remote_interface,
                    &link.local_device,
                    &link.local_interface,
                ))
            } else {
                None
            };

            if let Some((local, remote_device, remote_interface)) = endpoints {
                connection_count += 1;

                ui.group(|ui| {
                    ui.label(format!("Remote: {}", remote_device));
                    ui.label(format!("Local interface: {}", local));
                    ui.label(format!("Remote interface: {}", remote_interface));
                    ui.label(format!("Protocol: {}", link.protocol));
                });
            }
        }

        if connection_count == 0 {
            ui.label("No connections found.");
        }
    }

    // --------------------------------------------------
    // HEADER
    // --------------------------------------------------

    fn render_header(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(self.page.title());

                ui.separator();

                ui.label(&self.status_message);

                if ui.button("Refresh").clicked() {
                    self.reload_topology(ctx);
                    self.sync_topology();
                }
            });
        });
    }

    // --------------------------------------------------
    // STATISTICS
    // --------------------------------------------------

    fn render_statistics(ui: &mut egui::Ui, topology: &NetworkTopology) {
        let online = topology.nodes.iter().filter(|node| node.reachable).count();

        let offline = topology.nodes.len() - online;

        ui.horizontal(|ui| {
            ui.group(|ui| {
                ui.label("TOTAL DEVICES");

                ui.heading(topology.nodes.len().to_string());
            });

            ui.group(|ui| {
                ui.label("ONLINE");

                ui.colored_label(egui::Color32::GREEN, online.to_string());
            });

            ui.group(|ui| {
                ui.label("OFFLINE");

                ui.colored_label(egui::Color32::RED, offline.to_string());
            });

            ui.group(|ui| {
                ui.label("CONNECTIONS");

                ui.heading(topology.links.len().to_string());
            });

            ui.group(|ui| {
                ui.label("UNKNOWN");

                ui.heading(topology.unknown_neighbors.len().to_string());
            });
        });
    }
}

impl CiscoPilotApp {
    fn render_topology(&mut self, ui: &mut egui::Ui) {
        if let Some(progress) = &self.discovery_progress {
            if !progress.finished {
                let fraction = if progress.known_devices > 0 {
                    (progress.scanned_devices as f32 / progress.known_devices as f32)
                        .clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ui.add(egui::ProgressBar::new(fraction).text(format!(
                    "Discovering devices: {}/{}",
                    progress.scanned_devices, progress.known_devices
                )));
                ui.separator();
            }
        }

        let current_topology = self.topology.as_ref().map(|topology| {
            let mut topology = topology.clone();
            for node in &mut topology.nodes {
                if let Some(online) = self
                    .dashboard
                    .monitors
                    .get(&node.name)
                    .and_then(|monitor| monitor.online)
                {
                    node.reachable = online;
                }
            }
            topology
        });

        if let Some(topology) = &current_topology {
            Self::render_statistics(ui, topology);
            ui.separator();

            let mut rediscover = false;
            ui.horizontal(|ui| {
                ui.heading("Network Map");
                if ui
                    .add_enabled(
                        !self.dashboard.discovering,
                        egui::Button::new("Rediscover Network"),
                    )
                    .clicked()
                {
                    rediscover = true;
                }
            });
            ui.label(format!("Last discovery: {}", topology.generated_at));
            ui.separator();

            crate::gui::topology_view::draw_topology(ui, topology, &mut self.selected_device);
            if rediscover {
                self.request_discovery();
            }
        } else {
            ui.centered_and_justified(|ui| {
                ui.heading("No topology data available");
                ui.label(&self.status_message);
                ui.label("Waiting for backend discovery...");
            });
        }
    }
}

// --------------------------------------------------
// EFRAME UPDATE
// --------------------------------------------------

impl eframe::App for CiscoPilotApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Synchronize backend data.
        self.receive_reload();
        self.sync_topology();

        // Sidebar.
        self.render_sidebar(ctx);

        // Header.
        self.render_header(ctx);

        // Device details panel for topology and device inventory.
        if matches!(self.page, Page::Topology | Page::Devices) {
            egui::SidePanel::right("device_details")
                .resizable(true)
                .default_width(250.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        self.render_device_details(ui);
                        if let Some(selected) = self.selected_device.clone() {
                            ui.separator();
                            if ui.button("View Interfaces").clicked() {
                                self.open_device_interfaces(&selected);
                            }
                            if ui.button("View Monitoring").clicked() {
                                self.open_device_monitoring(&selected);
                            }
                        }
                    });
                });
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(error) = &self.dashboard.error {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
            }
            if let Some(error) = &self.dashboard.discovery_error {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
                    format!("Discovery error: {}", error),
                );
            }

            match self.page {
                Page::Topology => self.render_topology(ui),
                Page::Devices => self.render_devices(ui),
                Page::Interfaces => self.render_interfaces(ui),
                Page::Monitoring => self.render_monitoring(ui),
                Page::Events => self.render_events(ui),
            }
        });

        // Keep the GUI responsive and periodically sync.
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::state::{CommandInfo, DeviceInfo, DeviceMonitor};

    struct Harness {
        ctx: egui::Context,
        app: CiscoPilotApp,
        frame: eframe::Frame,
    }

    impl Harness {
        fn new() -> Self {
            let (reload_sender, reload_receiver) = mpsc::channel();
            let shared = SharedUi::default();
            let interfaces = crate::parser::interfaces::parse_interfaces(
                "Interface IP-Address OK? Method Status Protocol\n\
                 GigabitEthernet0/0 10.0.0.1 YES NVRAM up up\n\
                 GigabitEthernet0/1 unassigned YES NVRAM down down\n",
            );
            shared.update_dashboard(|data| {
                data.devices.push(DeviceInfo {
                    name: "R1".into(),
                    host: "10.0.0.1".into(),
                    username: "admin".into(),
                    port: 22,
                    device_type: "cisco_ios".into(),
                });
                data.commands.push(CommandInfo {
                    name: "Interfaces".into(),
                    command: "show ip interface brief".into(),
                });
                data.monitors.insert(
                    "R1".into(),
                    DeviceMonitor {
                        online: Some(true),
                        health: Some(Arc::new(crate::analyzer::health::analyze_interfaces(
                            &interfaces,
                        ))),
                        output: Arc::new("test router output".into()),
                        ..Default::default()
                    },
                );
                data.events = Arc::new(vec![crate::monitor::events::MonitorEvent {
                    timestamp: "2026-12-26T10:00:00+00:00".into(),
                    device_name: "R1".into(),
                    interface_name: "GigabitEthernet0/1".into(),
                    event_type: "INTERFACE_DOWN".into(),
                    previous_state: "up / up".into(),
                    current_state: "down / down".into(),
                }]);
            });

            let app = CiscoPilotApp {
                topology: Some(NetworkTopology {
                    root_device: "R1".into(),
                    generated_at: "2026-12-26T10:00:00+00:00".into(),
                    nodes: vec![crate::topology::models::TopologyNode {
                        name: "R1".into(),
                        ip_address: "10.0.0.1".into(),
                        depth: 0,
                        reachable: true,
                    }],
                    links: vec![],
                    unknown_neighbors: vec![],
                    dhcp_clients: vec![],
                }),
                selected_device: None,
                status_message: String::new(),
                topology_path: String::new(),
                shared,
                revision: None,
                reload_sender,
                reload_receiver,
                reloading: false,
                discovery_progress: None,
                page: Page::Topology,
                pages: PageState::default(),
                dashboard: Arc::new(DashboardData::default()),
            };

            Self {
                ctx: egui::Context::default(),
                app,
                frame: eframe::Frame::_new_kittest(),
            }
        }

        fn render(&mut self, events: Vec<egui::Event>) -> Vec<(String, egui::Pos2)> {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let frame = &mut self.frame;
            let output = self
                .ctx
                .run(input, |ctx| eframe::App::update(app, ctx, frame));

            fn collect(shape: &egui::Shape, texts: &mut Vec<(String, egui::Pos2)>) {
                match shape {
                    egui::Shape::Text(text) => texts.push((
                        text.galley.text().to_string(),
                        text.pos + text.galley.rect.center().to_vec2(),
                    )),
                    egui::Shape::Vec(shapes) => {
                        for shape in shapes {
                            collect(shape, texts);
                        }
                    }
                    _ => {}
                }
            }

            let mut texts = Vec::new();
            for shape in &output.shapes {
                collect(&shape.shape, &mut texts);
            }
            texts
        }

        fn click(&mut self, label: &str) {
            self.render(vec![]);
            let texts = self.render(vec![]);
            // Prefer the last match when a summary and a filter share a label.
            let position = texts
                .iter()
                .rev()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("Cannot find {:?} in {:?}", label, texts))
                .1;

            self.render(vec![egui::Event::PointerMoved(position)]);
            for pressed in [true, false] {
                self.render(vec![egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
        }

        fn assert_text(&mut self, expected: &str) {
            let texts = self.render(vec![]);
            assert!(
                texts.iter().any(|(text, _)| text.contains(expected)),
                "Cannot find {:?} in {:?}",
                expected,
                texts
            );
        }
    }

    #[test]
    fn navigation_tabs_show_their_features() {
        let mut h = Harness::new();
        h.assert_text("Network Map");

        h.click("Devices");
        assert_eq!(h.app.page, Page::Devices);
        h.assert_text("Device Inventory");

        h.click("Interfaces");
        assert_eq!(h.app.page, Page::Interfaces);
        h.assert_text("GigabitEthernet0/1");
        h.click("Up");
        let texts = h.render(vec![]);
        assert!(!texts.iter().any(|(text, _)| text == "GigabitEthernet0/1"));
        assert!(texts.iter().any(|(text, _)| text == "GigabitEthernet0/0"));

        h.click("Monitoring");
        assert_eq!(h.app.page, Page::Monitoring);
        h.assert_text("test router output");
        h.click("Pause Automatic Monitoring");
        assert!(
            h.app
                .shared
                .controls
                .paused
                .load(std::sync::atomic::Ordering::Relaxed)
        );
        h.click("Resume Automatic Monitoring");
        assert!(
            !h.app
                .shared
                .controls
                .paused
                .load(std::sync::atomic::Ordering::Relaxed)
        );

        h.click("Events (1)");
        assert_eq!(h.app.page, Page::Events);
        h.assert_text("INTERFACE_DOWN");

        h.click("Network Topology");
        assert_eq!(h.app.page, Page::Topology);
        h.assert_text("Network Map");
    }

    #[test]
    fn navigation_tabs_render_empty_data() {
        let mut h = Harness::new();
        h.app.topology = None;
        h.app
            .shared
            .update_dashboard(|data| *data = DashboardData::default());
        for page in Page::ALL {
            h.app.page = page;
            h.render(vec![]);
        }
    }
}
