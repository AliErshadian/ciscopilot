use eframe::egui;
use std::fs;

use std::sync::Arc;
use std::sync::mpsc;

use crate::gui::pages::{Page, PageState, status_label};
use crate::gui::state::{DashboardData, SharedUi};
use crate::gui::theme;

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
    pub(super) advanced: crate::gui::advanced::AdvancedState,
    topology_view: crate::gui::topology_view::TopologyView,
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
            page: Page::Overview,
            pages: PageState::default(),
            dashboard: Arc::new(DashboardData::default()),
            advanced: Default::default(),
            topology_view: Default::default(),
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

    fn remove_unmanaged_topology_data(&mut self) {
        if !self.shared.management.snapshot().ready {
            return;
        }
        let names: std::collections::HashSet<&str> = self
            .dashboard
            .devices
            .iter()
            .map(|device| device.name.as_str())
            .collect();
        if let Some(topology) = &mut self.topology {
            topology
                .nodes
                .retain(|node| names.contains(node.name.as_str()));
            topology.links.retain(|link| {
                names.contains(link.local_device.as_str())
                    && names.contains(link.remote_device.as_str())
            });
            topology
                .dhcp_clients
                .retain(|client| names.contains(client.dhcp_server.as_str()));
        }
        if self
            .selected_device
            .as_ref()
            .is_some_and(|name| !names.contains(name.as_str()))
        {
            // A newly saved device may not have appeared in the inventory yet.
            if !self.shared.management.snapshot().busy {
                self.selected_device = None;
            }
        }
    }

    pub(super) fn request_discovery(&mut self) {
        self.shared.update_dashboard(|data| data.discovering = true);
        self.shared.controls.discover_now.notify_one();
    }

    pub(super) fn toggle_monitoring(&mut self) {
        use std::sync::atomic::Ordering;
        let paused = self.shared.controls.paused.load(Ordering::Relaxed);
        self.shared
            .controls
            .paused
            .store(!paused, Ordering::Relaxed);
        if paused {
            self.shared.controls.monitor_now.notify_one();
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        let p = theme::palette(!self.advanced.light_theme);
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(218.0)
            .frame(
                egui::Frame::new()
                    .fill(p.sidebar)
                    .inner_margin(egui::Margin::symmetric(14, 18)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(rect, 9.0, egui::Color32::from_rgb(35, 111, 218));
                    let center = rect.center();
                    let points = [
                        center + egui::vec2(0.0, -9.0),
                        center + egui::vec2(-10.0, 8.0),
                        center + egui::vec2(10.0, 8.0),
                    ];
                    let stroke = egui::Stroke::new(1.7_f32, egui::Color32::WHITE);
                    ui.painter().line_segment([points[0], points[1]], stroke);
                    ui.painter().line_segment([points[0], points[2]], stroke);
                    ui.painter().line_segment([points[1], points[2]], stroke);
                    for point in points {
                        ui.painter().circle_filled(point, 3.2, egui::Color32::WHITE);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(egui::RichText::new("CiscoPilot").size(20.0).strong());
                        ui.label(
                            egui::RichText::new("Network Automation")
                                .size(11.0)
                                .color(p.muted),
                        );
                    });
                });
                ui.add_space(12.0);

                egui::ScrollArea::vertical()
                    .id_salt("sidebar_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for (index, page) in Page::ALL.into_iter().enumerate() {
                            let group = match page {
                                Page::Overview => Some("NETWORK"),
                                Page::Console => Some("TOOLS"),
                                Page::Settings => Some("PREFERENCES"),
                                _ => None,
                            };
                            if let Some(group) = group {
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(group)
                                        .size(10.5)
                                        .strong()
                                        .color(p.muted),
                                );
                                ui.add_space(2.0);
                            }

                            let active = self.page == page;
                            let label = if page == Page::Events {
                                format!("Events ({})", self.dashboard.events.len())
                            } else {
                                page.title().to_string()
                            };
                            let (rect, response) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 33.0),
                                egui::Sense::click(),
                            );
                            if active || response.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    7.0,
                                    if active {
                                        ui.visuals().selection.bg_fill
                                    } else {
                                        p.raised
                                    },
                                );
                            }
                            if active {
                                ui.painter().rect_filled(
                                    egui::Rect::from_min_size(
                                        rect.left_top() + egui::vec2(0.0, 8.0),
                                        egui::vec2(3.0, rect.height() - 16.0),
                                    ),
                                    2.0,
                                    p.accent,
                                );
                            }
                            ui.painter().text(
                                rect.left_center() + egui::vec2(14.0, 0.0),
                                egui::Align2::LEFT_CENTER,
                                label,
                                egui::FontId::proportional(14.0),
                                if active { p.accent } else { p.text },
                            );
                            let response = response.on_hover_text(format!(
                                "{}\nCtrl+{}",
                                page.description(),
                                (index + 1) % 10
                            ));
                            if response.clicked() {
                                self.page = page;
                            }
                        }

                        ui.add_space(16.0);
                        ui.separator();
                        let paused = self
                            .shared
                            .controls
                            .paused
                            .load(std::sync::atomic::Ordering::Relaxed);
                        ui.colored_label(
                            if paused { p.yellow } else { p.green },
                            if paused {
                                "Monitoring paused"
                            } else {
                                "Monitoring active"
                            },
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "{} managed devices",
                                self.dashboard.devices.len()
                            ))
                            .small()
                            .color(p.muted),
                        );
                        ui.label(
                            egui::RichText::new(concat!("CiscoPilot v", env!("CARGO_PKG_VERSION")))
                                .small()
                                .color(p.muted),
                        );
                    });
            });
    }

    fn render_device_details(&mut self, ui: &mut egui::Ui) {
        let p = theme::colors(ui);
        ui.horizontal(|ui| {
            theme::section(ui, "Device Details");
            if self.selected_device.is_some() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Close").clicked() {
                        self.selected_device = None;
                    }
                });
            }
        });
        ui.separator();

        let Some(selected) = self.selected_device.clone() else {
            ui.add_space(12.0);
            ui.label(egui::RichText::new("Select a device to view its details.").color(p.muted));
            return;
        };

        let info = self
            .dashboard
            .devices
            .iter()
            .find(|d| d.name == selected)
            .cloned();
        let node = self
            .topology
            .as_ref()
            .and_then(|t| t.nodes.iter().find(|n| n.name == selected))
            .cloned();

        if info.is_none() && node.is_none() {
            ui.label("Device not found.");
            return;
        }

        ui.add_space(4.0);
        ui.heading(&selected);
        status_label(
            ui,
            self.dashboard
                .device_status(&selected, self.topology.as_ref()),
        );
        ui.add_space(6.0);

        let host = info
            .as_ref()
            .map(|d| d.host.clone())
            .or_else(|| node.as_ref().map(|n| n.ip_address.clone()))
            .unwrap_or_default();
        ui.label(
            egui::RichText::new("Management address")
                .small()
                .color(p.muted),
        );
        ui.monospace(&host);

        if let Some(info) = &info {
            ui.label(format!("SSH port: {}", info.port));
            ui.label(format!("SSH user: {}", info.username));
            ui.label(format!("Device type: {}", info.device_type));
        }
        if let Some(node) = &node {
            ui.label(format!("Discovery depth: {}", node.depth));
        }

        if let Some(monitor) = self.dashboard.monitors.get(&selected) {
            if let Some(health) = &monitor.health {
                ui.add_space(6.0);
                ui.label(format!(
                    "Interfaces: {} up / {} total",
                    health.up, health.total
                ));
                ui.add(egui::ProgressBar::new(if health.total == 0 {
                    0.0
                } else {
                    health.up as f32 / health.total as f32
                }));
            }
            if let Some(error) = &monitor.error {
                ui.colored_label(p.red, error);
            }
        }

        ui.add_space(6.0);
        ui.separator();
        let width = ui.available_width();
        if ui
            .add_sized([width, 32.0], egui::Button::new("View Interfaces"))
            .clicked()
        {
            self.open_device_interfaces(&selected);
        }
        if ui
            .add_sized([width, 32.0], egui::Button::new("View Monitoring"))
            .clicked()
        {
            self.open_device_monitoring(&selected);
        }

        if info.is_some() {
            if ui
                .add_sized([width, 32.0], egui::Button::new("Run Diagnostics"))
                .clicked()
            {
                self.open_device_console(&selected);
            }
            if ui
                .add_sized([width, 32.0], egui::Button::new("View Backups"))
                .clicked()
            {
                self.open_device_backups(&selected);
            }
            let state = self.shared.management.snapshot();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(state.ready && !state.busy, theme::primary("Edit Device"))
                    .clicked()
                {
                    self.open_device_editor(Some(&selected));
                }
                if ui
                    .add_enabled(
                        state.ready && !state.busy,
                        egui::Button::new(egui::RichText::new("Remove").color(p.red)),
                    )
                    .clicked()
                {
                    self.request_delete_device(&selected);
                }
            });
        }

        ui.add_space(6.0);
        ui.separator();
        theme::section(ui, "Connections");
        let mut connection_count = 0;
        if let Some(topology) = &self.topology {
            for link in &topology.links {
                let endpoints = if link.local_device == selected {
                    Some((
                        &link.local_interface,
                        &link.remote_device,
                        &link.remote_interface,
                    ))
                } else if link.remote_device == selected {
                    Some((
                        &link.remote_interface,
                        &link.local_device,
                        &link.local_interface,
                    ))
                } else {
                    None
                };
                if let Some((local, remote, remote_interface)) = endpoints {
                    connection_count += 1;
                    theme::card(ui, |ui| {
                        ui.strong(remote);
                        ui.label(
                            egui::RichText::new(format!("{} ↔ {}", local, remote_interface))
                                .small(),
                        );
                        ui.label(egui::RichText::new(&link.protocol).small().color(p.muted));
                    });
                }
            }
        }
        if connection_count == 0 {
            ui.label(egui::RichText::new("No connections found.").color(p.muted));
        }
    }

    fn render_header(&mut self, ctx: &egui::Context) {
        let p = theme::palette(!self.advanced.light_theme);
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(p.sidebar)
                    .inner_margin(egui::Margin::symmetric(22, 14)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.heading(self.page.title());
                        ui.label(egui::RichText::new(self.page.description()).color(p.muted));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                !self.dashboard.discovering,
                                theme::primary("Discover Network"),
                            )
                            .clicked()
                        {
                            self.request_discovery();
                        }
                        if ui
                            .add_enabled(
                                !self.dashboard.running && !self.dashboard.commands.is_empty(),
                                egui::Button::new("Monitor Now"),
                            )
                            .clicked()
                        {
                            self.shared.controls.monitor_now.notify_one();
                        }
                        let state = self.shared.management.snapshot();
                        if ui
                            .add_enabled(
                                !state.busy,
                                egui::Button::new(if self.advanced.light_theme {
                                    "Dark mode"
                                } else {
                                    "Light mode"
                                }),
                            )
                            .clicked()
                        {
                            self.toggle_theme();
                        }
                    });
                });
            });
    }

    fn render_footer(&mut self, ctx: &egui::Context) {
        let p = theme::palette(!self.advanced.light_theme);
        egui::TopBottomPanel::bottom("footer")
            .frame(
                egui::Frame::new()
                    .fill(p.sidebar)
                    .inner_margin(egui::Margin::symmetric(18, 7)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if self.dashboard.discovering || self.dashboard.running {
                        ui.spinner();
                    }
                    ui.label(
                        egui::RichText::new(&self.status_message)
                            .small()
                            .color(p.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let last = self
                            .dashboard
                            .last_cycle
                            .as_deref()
                            .map(theme::time)
                            .unwrap_or_else(|| "Pending".into());
                        ui.label(
                            egui::RichText::new(format!("Last monitoring cycle: {}", last))
                                .small()
                                .color(p.muted),
                        );
                    });
                });
            });
    }
}

impl CiscoPilotApp {
    fn render_topology(&mut self, ui: &mut egui::Ui) {
        let p = theme::colors(ui);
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
            }
        }

        let current_topology = self.topology.as_ref().map(|topology| {
            let mut topology = topology.clone();
            if self.shared.management.snapshot().ready {
                let names: std::collections::HashSet<&str> = self
                    .dashboard
                    .devices
                    .iter()
                    .map(|d| d.name.as_str())
                    .collect();
                topology.nodes.retain(|n| names.contains(n.name.as_str()));
                topology.links.retain(|l| {
                    names.contains(l.local_device.as_str())
                        && names.contains(l.remote_device.as_str())
                });
                topology
                    .dhcp_clients
                    .retain(|c| names.contains(c.dhcp_server.as_str()));
            }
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
            let online = topology.nodes.iter().filter(|n| n.reachable).count();
            ui.columns(4, |columns| {
                theme::metric(
                    &mut columns[0],
                    "DISCOVERED DEVICES",
                    topology.nodes.len(),
                    &format!("Root: {}", topology.root_device),
                    p.accent,
                );
                theme::metric(
                    &mut columns[1],
                    "ONLINE / OFFLINE",
                    format!("{} / {}", online, topology.nodes.len() - online),
                    "Current device availability",
                    p.green,
                );
                theme::metric(
                    &mut columns[2],
                    "CONNECTIONS",
                    topology.links.len(),
                    "Links between network devices",
                    p.text,
                );
                theme::metric(
                    &mut columns[3],
                    "UNMANAGED NEIGHBORS",
                    topology.unknown_neighbors.len(),
                    "Neighbors outside the inventory",
                    p.text,
                );
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                theme::section(ui, "Network Map");
                ui.label(
                    egui::RichText::new(format!(
                        "Last discovery: {}",
                        theme::time(&topology.generated_at)
                    ))
                    .small()
                    .color(p.muted),
                );
                if ui.small_button("Reload saved map").clicked() {
                    self.reload_topology(ui.ctx());
                }
            });
            crate::gui::topology_view::draw_topology(
                ui,
                topology,
                &mut self.selected_device,
                &mut self.topology_view,
            );
        } else {
            ui.vertical_centered(|ui| {
                ui.add_space(80.0);
                ui.spinner();
                ui.heading("Waiting for topology data");
                ui.label(&self.status_message);
                if ui.button("Manage Devices").clicked() {
                    self.page = Page::Devices;
                }
            });
        }
    }
}

impl eframe::App for CiscoPilotApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive_reload();
        self.sync_topology();
        self.sync_advanced(ctx);
        self.remove_unmanaged_topology_data();

        let keys = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
            egui::Key::Num0,
        ];
        for (index, key) in keys.into_iter().enumerate() {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key)) {
                self.page = Page::ALL[index];
            }
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5))
            && !self.dashboard.discovering
        {
            self.request_discovery();
        }

        let p = theme::palette(!self.advanced.light_theme);
        self.render_sidebar(ctx);
        self.render_header(ctx);
        self.render_footer(ctx);

        if matches!(self.page, Page::Topology | Page::Devices)
            && (self.selected_device.is_some() || self.page == Page::Topology)
        {
            egui::SidePanel::right("device_details")
                .resizable(true)
                .default_width(265.0)
                .min_width(230.0)
                .max_width(400.0)
                .frame(egui::Frame::new().fill(p.sidebar).inner_margin(16))
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("device_details_scroll")
                        .show(ui, |ui| self.render_device_details(ui));
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.background).inner_margin(20))
            .show(ctx, |ui| {
                for error in [
                    self.dashboard.error.clone(),
                    self.dashboard
                        .discovery_error
                        .as_ref()
                        .map(|e| format!("Discovery error: {}", e)),
                ]
                .into_iter()
                .flatten()
                {
                    ui.colored_label(p.red, error);
                }

                if let Some(notice) = self.shared.management.snapshot().notice.clone() {
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            if notice.error { p.red } else { p.green },
                        ))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    if notice.error { p.red } else { p.green },
                                    &notice.text,
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Dismiss").clicked() {
                                            self.shared.management.dismiss_notice(&self.shared);
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(4.0);
                }

                match self.page {
                    Page::Overview => self.render_overview(ui),
                    Page::Topology => self.render_topology(ui),
                    Page::Devices => theme::card(ui, |ui| self.render_devices(ui)),
                    Page::Interfaces => theme::card(ui, |ui| self.render_interfaces(ui)),
                    Page::Monitoring => theme::card(ui, |ui| self.render_monitoring(ui)),
                    Page::Events => theme::card(ui, |ui| self.render_events(ui)),
                    Page::Console => self.render_console(ui),
                    Page::Backups => self.render_backups(ui),
                    Page::Dhcp => self.render_dhcp(ui),
                    Page::Settings => self.render_settings(ui),
                }
            });

        self.render_dialogs(ctx);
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
                advanced: Default::default(),
                topology_view: Default::default(),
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

    fn managed_harness() -> Harness {
        let mut h = Harness::new();
        h.app.shared.management.initialize(
            &h.app.shared,
            crate::management::Inventory {
                devices: vec![crate::config::devices::Device {
                    name: "R1".into(),
                    host: "10.0.0.1".into(),
                    username: "admin".into(),
                    password: "test-password".into(),
                    port: 22,
                    device_type: "cisco_ios".into(),
                }],
                commands: vec![crate::config::commands::Command {
                    name: "Interfaces".into(),
                    command: "show ip interface brief".into(),
                    enabled: true,
                }],
                settings: crate::management::Settings {
                    root_device: "R1".into(),
                    ..Default::default()
                },
            },
        );
        h.app.page = Page::Overview;
        h
    }

    #[test]
    fn new_pages_run_diagnostics_and_backups() {
        use crate::management::Request;
        let mut h = managed_harness();
        h.assert_text("Device availability history");

        h.click("Command Console");
        assert_eq!(h.app.page, Page::Console);
        h.click("Select all");
        h.click("Routes");
        h.click("Run Command");
        let requests = h.app.shared.management.take_requests();
        assert!(matches!(
            requests.as_slice(),
            [Request::Run { devices, command, backup: false }]
                if devices == &vec!["R1".to_string()] && command == "show ip route"
        ));

        h.click("Configuration Backups");
        assert_eq!(h.app.page, Page::Backups);
        h.click("Back Up All Devices");
        let requests = h.app.shared.management.take_requests();
        assert!(matches!(
            requests.as_slice(),
            [Request::Run { command, backup: true, .. }] if command == "show running-config"
        ));

        h.app.shared.management.test_update(|state| {
            for (index, content) in ["hostname R1\nold-setting\n", "hostname R1\nnew-setting\n"]
                .iter()
                .enumerate()
            {
                let path = format!("backup-{}", index);
                let timestamp = format!("2026-12-26T10:0{}:00+00:00", index);
                state.backups.insert(
                    0,
                    crate::management::BackupInfo {
                        path: path.clone(),
                        device: "R1".into(),
                        timestamp: timestamp.clone(),
                    },
                );
                state.opened_backups.insert(
                    path,
                    Arc::new(crate::management::BackupContent {
                        device: "R1".into(),
                        host: "10.0.0.1".into(),
                        timestamp,
                        content: (*content).into(),
                    }),
                );
            }
        });
        // The newest backup is the first row and the only enabled comparison.
        h.render(vec![]);
        let texts = h.render(vec![]);
        let position = texts
            .iter()
            .find(|(text, _)| text == "Compare with previous")
            .unwrap()
            .1;
        h.render(vec![egui::Event::PointerMoved(position)]);
        for pressed in [true, false] {
            h.render(vec![egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        h.assert_text("+ new-setting");
        h.assert_text("- old-setting");

        h.app.topology.as_mut().unwrap().dhcp_clients.push(
            crate::topology::models::DhcpClientNode {
                ip_address: "192.168.1.10".into(),
                mac_address: "0100.1111.2222".into(),
                lease_expiration: "Infinite".into(),
                client_type: "Automatic".into(),
                dhcp_server: "R1".into(),
            },
        );
        h.click("DHCP Clients");
        assert_eq!(h.app.page, Page::Dhcp);
        h.assert_text("192.168.1.10");

        h.click("Settings");
        assert_eq!(h.app.page, Page::Settings);
        h.click("1 min");
        h.click("Save Preferences");
        let requests = h.app.shared.management.take_requests();
        assert!(matches!(
            requests.as_slice(),
            [Request::SaveSettings(settings)] if settings.interval_seconds == 60
        ));
        h.click("Light mode");
        h.render(vec![]);
        assert!(!h.ctx.style().visuals.dark_mode);
    }

    #[test]
    fn inventory_dialog_validates_and_saves_devices() {
        use crate::management::Request;
        let mut h = managed_harness();
        h.click("Devices");
        h.click("Add Device");
        h.assert_text("IP address / host");
        h.click("Save Device");
        h.assert_text("Device name is required.");
        assert!(h.app.shared.management.take_requests().is_empty());
        h.click("Cancel");

        h.click("Edit");
        h.assert_text("Edit Device");
        h.click("Save Device");
        let requests = h.app.shared.management.take_requests();
        assert!(matches!(
            requests.as_slice(),
            [Request::SaveDevice { original: Some(name), device }]
                if name == "R1" && device.password == "test-password"
        ));
    }

    #[test]
    fn all_pages_render_in_both_themes_at_minimum_size() {
        let mut h = managed_harness();
        for light in [false, true] {
            h.app.advanced.light_theme = light;
            for page in Page::ALL {
                h.app.page = page;
                h.app.selected_device = Some("R1".into());
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 650.0),
                    )),
                    ..Default::default()
                };
                let app = &mut h.app;
                let frame = &mut h.frame;
                let _ = h.ctx.run(input, |ctx| eframe::App::update(app, ctx, frame));
            }
        }
    }
}
