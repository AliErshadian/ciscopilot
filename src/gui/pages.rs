use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;

use eframe::egui::{self, RichText};

use crate::gui::app::CiscoPilotApp;
use crate::gui::theme;
use crate::monitor::events::MonitorEvent;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    Overview,
    #[default]
    Topology,
    Devices,
    Interfaces,
    Monitoring,
    Events,
    Console,
    Backups,
    Dhcp,
    Settings,
}

impl Page {
    pub const ALL: [Page; 10] = [
        Page::Overview,
        Page::Topology,
        Page::Devices,
        Page::Interfaces,
        Page::Monitoring,
        Page::Events,
        Page::Console,
        Page::Backups,
        Page::Dhcp,
        Page::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Topology => "Network Topology",
            Page::Devices => "Devices",
            Page::Interfaces => "Interfaces",
            Page::Monitoring => "Monitoring",
            Page::Events => "Events",
            Page::Console => "Command Console",
            Page::Backups => "Configuration Backups",
            Page::Dhcp => "DHCP Clients",
            Page::Settings => "Settings",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Page::Overview => "A live summary of your network health and activity.",
            Page::Topology => "Explore connections between routers and connected clients.",
            Page::Devices => "Manage your network inventory and SSH connection details.",
            Page::Interfaces => "Inspect interface addresses and operational status.",
            Page::Monitoring => "Track device health and review collected command output.",
            Page::Events => "Review changes detected across your network.",
            Page::Console => "Run diagnostic commands on multiple devices in parallel.",
            Page::Backups => "Save, inspect, and compare device running configurations.",
            Page::Dhcp => "View DHCP leases collected from your routers.",
            Page::Settings => "Customize monitoring, commands, appearance, and reports.",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum DeviceFilter {
    #[default]
    All,
    Online,
    Offline,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum InterfaceFilter {
    #[default]
    All,
    Up,
    Down,
    NoIp,
}

#[derive(Default)]
pub struct PageState {
    device_search: String,
    device_filter: DeviceFilter,
    interface_search: String,
    interface_device: Option<String>,
    interface_filter: InterfaceFilter,
    monitoring_device: Option<String>,
    monitoring_command: Option<String>,
    event_search: String,
    event_device: Option<String>,
    event_type: Option<String>,
    event_oldest_first: bool,
    export_sender: Option<mpsc::Sender<Result<String, String>>>,
    export_receiver: Option<mpsc::Receiver<Result<String, String>>>,
    export_message: Option<String>,
}

pub fn status_label(ui: &mut egui::Ui, status: Option<bool>) {
    let theme_colors = crate::gui::theme::colors(ui);
    match status {
        Some(true) => ui.colored_label(theme_colors.green, "ONLINE"),
        Some(false) => ui.colored_label(theme_colors.red, "OFFLINE"),
        None => ui.colored_label(theme_colors.muted, "PENDING"),
    };
}

fn health_label(ui: &mut egui::Ui, health: &str) {
    let theme_colors = crate::gui::theme::colors(ui);
    let color = match health {
        "HEALTHY" => theme_colors.green,
        "WARNING" => theme_colors.yellow,
        "CRITICAL" => theme_colors.red,
        _ => theme_colors.muted,
    };
    ui.colored_label(color, health);
}

fn display_time(value: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|_| value.to_string())
}

fn matches_search(search: &str, fields: &[&str]) -> bool {
    let search = search.trim().to_lowercase();
    search.is_empty()
        || fields
            .iter()
            .any(|field| field.to_lowercase().contains(&search))
}

fn search_box(ui: &mut egui::Ui, value: &mut String, hint: &str) {
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(230.0),
    );
}

fn device_filter(ui: &mut egui::Ui, id: &str, selected: &mut Option<String>, devices: &[String]) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected.as_deref().unwrap_or("All devices"))
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, "All devices");
            for device in devices {
                ui.selectable_value(selected, Some(device.clone()), device);
            }
        });
}

fn summary(ui: &mut egui::Ui, title: &str, value: impl ToString) {
    let p = crate::gui::theme::colors(ui);
    egui::Frame::new()
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .corner_radius(9)
        .inner_margin(egui::Margin::symmetric(16, 10))
        .show(ui, |ui| {
            ui.set_min_width(105.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(12.0).color(p.muted));
                ui.label(RichText::new(value.to_string()).size(23.0).strong());
            });
        });
}

fn header_row(ui: &mut egui::Ui, columns: &[&str]) {
    for column in columns {
        ui.strong(*column);
    }
    ui.end_row();
}

/// Extract one command's section from the saved monitoring report.
fn command_output<'a>(report: &'a str, command: &str) -> Option<&'a str> {
    let marker = format!("\n$ {}\n{}\n", command, "-".repeat(70));
    let start = report.find(&marker)? + marker.len();
    let rest = &report[start..];

    let separator = format!("\n{}\n", "-".repeat(70));
    let mut search_from = 0;
    while let Some(relative) = rest[search_from..].find("\n$ ") {
        let index = search_from + relative;
        let after = &rest[index + 1..];
        if let Some(newline) = after.find('\n') {
            if after[newline..].starts_with(&separator) {
                return Some(&rest[..index]);
            }
        }
        search_from = index + 3;
    }
    Some(rest)
}

fn csv_field(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn events_csv(events: &[MonitorEvent]) -> String {
    let mut csv = String::from("timestamp,device,interface,event,previous_state,current_state\n");
    for event in events {
        let fields = [
            &event.timestamp,
            &event.device_name,
            &event.interface_name,
            &event.event_type,
            &event.previous_state,
            &event.current_state,
        ];
        csv.push_str(
            &fields
                .iter()
                .map(|field| csv_field(field))
                .collect::<Vec<_>>()
                .join(","),
        );
        csv.push('\n');
    }
    csv
}

impl CiscoPilotApp {
    fn device_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .dashboard
            .devices
            .iter()
            .map(|device| device.name.clone())
            .collect();

        if !self.shared.management.snapshot().ready {
            if let Some(topology) = &self.topology {
                for node in &topology.nodes {
                    if !names.contains(&node.name) {
                        names.push(node.name.clone());
                    }
                }
            }
        }
        names
    }

    pub(super) fn open_device_interfaces(&mut self, device: &str) {
        self.pages.interface_device = Some(device.to_string());
        self.pages.interface_search.clear();
        self.pages.interface_filter = InterfaceFilter::All;
        self.selected_device = Some(device.to_string());
        self.page = Page::Interfaces;
    }

    pub(super) fn open_device_monitoring(&mut self, device: &str) {
        self.pages.monitoring_device = Some(device.to_string());
        self.pages.monitoring_command = None;
        self.selected_device = Some(device.to_string());
        self.page = Page::Monitoring;
    }

    pub(super) fn render_devices(&mut self, ui: &mut egui::Ui) {
        let theme_colors = crate::gui::theme::colors(ui);
        let data = Arc::clone(&self.dashboard);
        ui.horizontal(|ui| {
            theme::section(ui, "Device Inventory");
            if ui
                .add_enabled(
                    self.shared.management.snapshot().ready,
                    crate::gui::theme::primary("Add Device"),
                )
                .clicked()
            {
                self.open_device_editor(None);
            }
            if ui
                .add_enabled(!data.discovering, egui::Button::new("Rediscover Network"))
                .clicked()
            {
                self.request_discovery();
            }
        });
        ui.label("Select a device to view its details, edit its connection, or remove it.");
        ui.add_space(6.0);

        let names = self.device_names();
        let online = names
            .iter()
            .filter(|name| data.device_status(name, self.topology.as_ref()) == Some(true))
            .count();
        let offline = names
            .iter()
            .filter(|name| data.device_status(name, self.topology.as_ref()) == Some(false))
            .count();

        ui.horizontal_wrapped(|ui| {
            summary(ui, "Total devices", names.len());
            summary(ui, "Online", online);
            summary(ui, "Offline", offline);
            summary(ui, "Pending", names.len() - online - offline);
        });
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            search_box(
                ui,
                &mut self.pages.device_search,
                "Search name, IP address, or type",
            );
            ui.selectable_value(&mut self.pages.device_filter, DeviceFilter::All, "All");
            ui.selectable_value(
                &mut self.pages.device_filter,
                DeviceFilter::Online,
                "Online",
            );
            ui.selectable_value(
                &mut self.pages.device_filter,
                DeviceFilter::Offline,
                "Offline",
            );
        });
        ui.separator();

        let mut action: Option<(Page, String)> = None;
        let mut edit: Option<String> = None;
        let mut shown = 0;

        egui::ScrollArea::both()
            .id_salt("devices_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("devices_grid")
                    .striped(true)
                    .spacing([18.0, 10.0])
                    .show(ui, |ui| {
                        header_row(
                            ui,
                            &[
                                "Device",
                                "Address",
                                "Type",
                                "Status",
                                "Health",
                                "Interfaces",
                                "Actions",
                            ],
                        );

                        for name in &names {
                            let info = data.devices.iter().find(|d| &d.name == name);
                            let node = self
                                .topology
                                .as_ref()
                                .and_then(|t| t.nodes.iter().find(|n| &n.name == name));
                            let host = info
                                .map(|d| d.host.as_str())
                                .or_else(|| node.map(|n| n.ip_address.as_str()))
                                .unwrap_or("");
                            let kind = info.map(|d| d.device_type.as_str()).unwrap_or("");
                            let status = data.device_status(name, self.topology.as_ref());

                            if !matches_search(&self.pages.device_search, &[name, host, kind]) {
                                continue;
                            }
                            match self.pages.device_filter {
                                DeviceFilter::Online if status != Some(true) => continue,
                                DeviceFilter::Offline if status != Some(false) => continue,
                                _ => {}
                            }

                            shown += 1;
                            if ui
                                .selectable_label(
                                    self.selected_device.as_deref() == Some(name.as_str()),
                                    name,
                                )
                                .clicked()
                            {
                                self.selected_device = Some(name.clone());
                            }

                            match info {
                                Some(info) => ui.label(format!("{}:{}", info.host, info.port)),
                                None => ui.label(host),
                            };
                            ui.label(kind);
                            status_label(ui, status);

                            let monitor = data.monitors.get(name);
                            let health = monitor.and_then(|m| m.health.as_ref());
                            match health {
                                Some(health) => health_label(ui, &health.health_status),
                                None => {
                                    ui.label("—");
                                }
                            }
                            match health {
                                Some(health) => {
                                    ui.label(format!("{} up / {} total", health.up, health.total))
                                }
                                None => ui.label("—"),
                            };

                            ui.horizontal(|ui| {
                                if ui.small_button("Interfaces").clicked() {
                                    action = Some((Page::Interfaces, name.clone()));
                                }
                                if ui.small_button("Monitor").clicked() {
                                    action = Some((Page::Monitoring, name.clone()));
                                }
                                if ui
                                    .add_enabled(node.is_some(), egui::Button::new("Map").small())
                                    .clicked()
                                {
                                    action = Some((Page::Topology, name.clone()));
                                }
                                let management = self.shared.management.snapshot();
                                if ui
                                    .add_enabled(
                                        info.is_some() && management.ready && !management.busy,
                                        egui::Button::new("Edit").small(),
                                    )
                                    .clicked()
                                {
                                    edit = Some(name.clone());
                                }
                            });
                            ui.end_row();
                        }
                    });

                if shown == 0 {
                    ui.label(if names.is_empty() {
                        "No devices loaded."
                    } else {
                        "No devices match the current filters."
                    });
                }

                if let Some(selected) = &self.selected_device {
                    if let Some(info) = data.devices.iter().find(|d| &d.name == selected) {
                        ui.add_space(12.0);
                        ui.separator();
                        ui.heading(format!("{} details", info.name));
                        ui.label(format!("SSH user: {}", info.username));
                        ui.label(format!("Device type: {}", info.device_type));
                        ui.label(format!("Address: {}:{}", info.host, info.port));

                        if let Some(monitor) = data.monitors.get(selected) {
                            if let Some(error) = &monitor.error {
                                ui.colored_label(
                                    theme_colors.red,
                                    format!("Last error: {}", error),
                                );
                            }
                        }

                        if let Some(topology) = &self.topology {
                            let clients: Vec<_> = topology
                                .dhcp_clients
                                .iter()
                                .filter(|client| &client.dhcp_server == selected)
                                .collect();
                            ui.add_space(6.0);
                            ui.strong(format!("DHCP clients ({})", clients.len()));
                            if clients.is_empty() {
                                ui.label("No DHCP clients discovered.");
                            } else {
                                egui::Grid::new("device_dhcp")
                                    .striped(true)
                                    .spacing([18.0, 6.0])
                                    .show(ui, |ui| {
                                        header_row(
                                            ui,
                                            &["IP address", "MAC address", "Lease", "Type"],
                                        );
                                        for client in clients {
                                            ui.label(&client.ip_address);
                                            ui.label(&client.mac_address);
                                            ui.label(&client.lease_expiration);
                                            ui.label(&client.client_type);
                                            ui.end_row();
                                        }
                                    });
                            }
                        }
                    }
                }
            });

        if let Some(device) = edit {
            self.selected_device = Some(device.clone());
            self.open_device_editor(Some(&device));
        }

        if let Some((page, device)) = action {
            match page {
                Page::Interfaces => self.open_device_interfaces(&device),
                Page::Monitoring => self.open_device_monitoring(&device),
                _ => {
                    self.selected_device = Some(device);
                    self.page = page;
                }
            }
        }
    }

    pub(super) fn render_interfaces(&mut self, ui: &mut egui::Ui) {
        let theme_colors = crate::gui::theme::colors(ui);
        let data = Arc::clone(&self.dashboard);
        ui.add_space(6.0);

        let mut total = 0;
        let mut up = 0;
        let mut no_ip = 0;
        for (name, monitor) in &data.monitors {
            if self
                .pages
                .interface_device
                .as_ref()
                .is_some_and(|selected| selected != name)
            {
                continue;
            }
            if let Some(health) = &monitor.health {
                total += health.total;
                up += health.up;
                no_ip += health.no_ip;
            }
        }

        ui.horizontal_wrapped(|ui| {
            summary(ui, "Total interfaces", total);
            summary(ui, "Up", up);
            summary(ui, "Down", total - up);
            summary(ui, "No IP", no_ip);
        });
        ui.add_space(6.0);

        let names = self.device_names();
        ui.horizontal_wrapped(|ui| {
            search_box(
                ui,
                &mut self.pages.interface_search,
                "Search interface, device, or IP",
            );
            device_filter(
                ui,
                "interface_device",
                &mut self.pages.interface_device,
                &names,
            );
            ui.selectable_value(
                &mut self.pages.interface_filter,
                InterfaceFilter::All,
                "All",
            );
            ui.selectable_value(&mut self.pages.interface_filter, InterfaceFilter::Up, "Up");
            ui.selectable_value(
                &mut self.pages.interface_filter,
                InterfaceFilter::Down,
                "Down",
            );
            ui.selectable_value(
                &mut self.pages.interface_filter,
                InterfaceFilter::NoIp,
                "No IP",
            );
            if ui.button("Reset filters").clicked() {
                self.pages.interface_search.clear();
                self.pages.interface_device = None;
                self.pages.interface_filter = InterfaceFilter::All;
            }
        });
        ui.separator();

        let mut shown = 0;
        let mut open_device = None;
        egui::ScrollArea::both()
            .id_salt("interfaces_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("interfaces_grid")
                    .striped(true)
                    .spacing([24.0, 8.0])
                    .show(ui, |ui| {
                        header_row(
                            ui,
                            &[
                                "Device",
                                "Interface",
                                "IP address",
                                "Status",
                                "Protocol",
                                "Data",
                            ],
                        );

                        for (name, monitor) in &data.monitors {
                            if self
                                .pages
                                .interface_device
                                .as_ref()
                                .is_some_and(|selected| selected != name)
                            {
                                continue;
                            }
                            let Some(health) = &monitor.health else {
                                continue;
                            };

                            for interface in &health.interfaces {
                                let is_up = interface.status.eq_ignore_ascii_case("up")
                                    && interface.protocol.eq_ignore_ascii_case("up");
                                match self.pages.interface_filter {
                                    InterfaceFilter::Up if !is_up => continue,
                                    InterfaceFilter::Down if is_up => continue,
                                    InterfaceFilter::NoIp
                                        if !interface.ip_address.eq_ignore_ascii_case("unassigned") =>
                                    {
                                        continue;
                                    }
                                    _ => {}
                                }
                                if !matches_search(
                                    &self.pages.interface_search,
                                    &[
                                        name,
                                        &interface.name,
                                        &interface.ip_address,
                                        &interface.status,
                                        &interface.protocol,
                                    ],
                                ) {
                                    continue;
                                }

                                shown += 1;
                                if ui.link(name).clicked() {
                                    open_device = Some(name.clone());
                                }
                                ui.label(&interface.name);
                                ui.label(&interface.ip_address);
                                ui.colored_label(
                                    if interface.status.eq_ignore_ascii_case("up") {
                                        theme_colors.green
                                    } else {
                                        theme_colors.red
                                    },
                                    &interface.status,
                                );
                                ui.colored_label(
                                    if interface.protocol.eq_ignore_ascii_case("up") {
                                        theme_colors.green
                                    } else {
                                        theme_colors.red
                                    },
                                    &interface.protocol,
                                );
                                if monitor.online == Some(false) {
                                    ui.colored_label(theme_colors.yellow, "Last known (offline)");
                                } else if monitor.saved {
                                    ui.label("Saved");
                                } else {
                                    ui.label("Live");
                                }
                                ui.end_row();
                            }
                        }
                    });

                if shown == 0 {
                    ui.label(if total == 0 {
                        "No interface data available. Enable \"show ip interface brief\" in Settings and run monitoring."
                    } else {
                        "No interfaces match the current filters."
                    });
                }
            });

        if let Some(device) = open_device {
            self.selected_device = Some(device);
            self.page = Page::Devices;
            self.pages.device_search.clear();
            self.pages.device_filter = DeviceFilter::All;
        }
    }

    pub(super) fn render_monitoring(&mut self, ui: &mut egui::Ui) {
        let theme_colors = crate::gui::theme::colors(ui);
        let data = Arc::clone(&self.dashboard);
        let paused = self.shared.controls.paused.load(Ordering::Relaxed);

        ui.horizontal_wrapped(|ui| {
            if data.running {
                ui.spinner();
                ui.label("Collecting data from devices...");
            } else if paused {
                ui.colored_label(theme_colors.yellow, "Automatic monitoring paused");
            } else {
                ui.colored_label(theme_colors.green, "Automatic monitoring active");
            }

            if ui
                .add_enabled(
                    !data.running && !data.commands.is_empty(),
                    egui::Button::new("Run Now"),
                )
                .clicked()
            {
                self.shared.controls.monitor_now.notify_one();
            }

            if ui
                .button(if paused {
                    "Resume Automatic Monitoring"
                } else {
                    "Pause Automatic Monitoring"
                })
                .clicked()
            {
                self.shared
                    .controls
                    .paused
                    .store(!paused, Ordering::Relaxed);
                if paused {
                    self.shared.controls.monitor_now.notify_one();
                }
            }
        });

        ui.label(format!(
            "Interval: {} seconds | Completed cycles: {} | Last cycle: {}{}",
            if data.interval_seconds == 0 {
                30
            } else {
                data.interval_seconds
            },
            data.cycles,
            data.last_cycle
                .as_deref()
                .map(display_time)
                .unwrap_or_else(|| "Not yet completed".to_string()),
            if data.cycles > 0 {
                format!(" | Duration: {:.2} s", data.duration_ms as f64 / 1000.0)
            } else {
                String::new()
            }
        ));

        ui.collapsing(
            format!("Enabled commands ({})", data.commands.len()),
            |ui| {
                if data.commands.is_empty() {
                    ui.label("No enabled commands. Enable commands in Settings.");
                }
                for command in &data.commands {
                    ui.label(format!("{}: {}", command.name, command.command));
                }
                if ui.button("Configure monitoring commands").clicked() {
                    self.page = Page::Settings;
                }
            },
        );
        ui.separator();

        let names = self.device_names();
        if self
            .pages
            .monitoring_device
            .as_ref()
            .is_none_or(|selected| !names.contains(selected))
        {
            self.pages.monitoring_device = self
                .selected_device
                .clone()
                .filter(|selected| names.contains(selected))
                .or_else(|| names.first().cloned());
        }

        let mut select = None;
        egui::ScrollArea::both()
            .id_salt("monitoring_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("monitoring_grid")
                    .striped(true)
                    .spacing([24.0, 8.0])
                    .show(ui, |ui| {
                        header_row(
                            ui,
                            &["Device", "Status", "Health", "Up", "Down", "Last checked"],
                        );
                        for name in &names {
                            let monitor = data.monitors.get(name);
                            if ui
                                .selectable_label(
                                    self.pages.monitoring_device.as_ref() == Some(name),
                                    name,
                                )
                                .clicked()
                            {
                                select = Some(name.clone());
                            }
                            status_label(ui, data.device_status(name, self.topology.as_ref()));
                            let health = monitor.and_then(|m| m.health.as_ref());
                            if let Some(health) = health {
                                health_label(ui, &health.health_status);
                                ui.label(health.up.to_string());
                                ui.label(health.down.to_string());
                            } else {
                                ui.label("—");
                                ui.label("—");
                                ui.label("—");
                            }
                            let checked = monitor
                                .and_then(|m| m.checked_at.as_deref())
                                .map(display_time)
                                .unwrap_or_else(|| "—".to_string());
                            if monitor.is_some_and(|m| m.saved && m.checked_at.is_some()) {
                                ui.label(format!("{} (saved)", checked));
                            } else {
                                ui.label(checked);
                            }
                            ui.end_row();
                        }
                    });

                ui.add_space(10.0);
                ui.separator();

                let Some(selected) = self.pages.monitoring_device.clone() else {
                    ui.label("No devices loaded.");
                    return;
                };
                ui.heading(format!("{} report", selected));

                let Some(monitor) = data.monitors.get(&selected) else {
                    ui.label("Waiting for monitoring data...");
                    return;
                };

                if let Some(error) = &monitor.error {
                    ui.colored_label(theme_colors.red, format!("Monitoring error: {}", error));
                    if !monitor.output.is_empty() {
                        ui.label(format!(
                            "Showing the last successful output{}.",
                            monitor
                                .last_success
                                .as_deref()
                                .map(|time| format!(" from {}", display_time(time)))
                                .unwrap_or_default()
                        ));
                    }
                }

                if let Some(health) = &monitor.health {
                    ui.collapsing(format!("Health issues ({})", health.issues.len()), |ui| {
                        if health.issues.is_empty() {
                            ui.label("No health issues detected.");
                        }
                        for issue in &health.issues {
                            ui.label(format!("• {}", issue));
                        }
                    });
                }

                if monitor.output.is_empty() {
                    ui.label("No command output available.");
                    return;
                }

                let mut output = monitor.output.as_str();
                ui.horizontal(|ui| {
                    ui.label("Output:");
                    egui::ComboBox::from_id_salt("monitoring_command")
                        .selected_text(
                            self.pages
                                .monitoring_command
                                .as_deref()
                                .unwrap_or("Full report"),
                        )
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.pages.monitoring_command,
                                None,
                                "Full report",
                            );
                            for command in &data.commands {
                                ui.selectable_value(
                                    &mut self.pages.monitoring_command,
                                    Some(command.command.clone()),
                                    &command.command,
                                );
                            }
                        });

                    if let Some(command) = &self.pages.monitoring_command {
                        output = command_output(&monitor.output, command)
                            .unwrap_or("No output available for this command.");
                    }

                    if ui.button("Copy output").clicked() {
                        ui.ctx().copy_text(output.to_string());
                    }
                });

                ui.add_space(4.0);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(output.replace('\r', "")).monospace())
                            .extend(),
                    );
                });
            });

        if let Some(device) = select {
            self.selected_device = Some(device.clone());
            self.pages.monitoring_device = Some(device);
        }
    }

    pub(super) fn render_events(&mut self, ui: &mut egui::Ui) {
        let theme_colors = crate::gui::theme::colors(ui);
        let data = Arc::clone(&self.dashboard);
        ui.add_space(6.0);

        let count = |kind: &str| {
            data.events
                .iter()
                .filter(|event| event.event_type == kind)
                .count()
        };
        ui.horizontal_wrapped(|ui| {
            summary(ui, "Total events", data.events.len());
            summary(ui, "Interface up", count("INTERFACE_UP"));
            summary(ui, "Interface down", count("INTERFACE_DOWN"));
            summary(ui, "IP changed", count("IP_CHANGED"));
        });
        ui.add_space(6.0);

        let mut names = self.device_names();
        for event in data.events.iter() {
            if !names.contains(&event.device_name) {
                names.push(event.device_name.clone());
            }
        }

        let mut types: Vec<String> = data
            .events
            .iter()
            .map(|event| event.event_type.clone())
            .collect();
        types.sort();
        types.dedup();

        ui.horizontal_wrapped(|ui| {
            search_box(ui, &mut self.pages.event_search, "Search events");
            device_filter(ui, "event_device", &mut self.pages.event_device, &names);
            egui::ComboBox::from_id_salt("event_type")
                .selected_text(
                    self.pages
                        .event_type
                        .as_deref()
                        .unwrap_or("All event types"),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.pages.event_type, None, "All event types");
                    for kind in &types {
                        ui.selectable_value(&mut self.pages.event_type, Some(kind.clone()), kind);
                    }
                });
            ui.checkbox(&mut self.pages.event_oldest_first, "Oldest first");
            if ui.button("Reset filters").clicked() {
                self.pages.event_search.clear();
                self.pages.event_device = None;
                self.pages.event_type = None;
            }
        });

        let mut events: Vec<&MonitorEvent> = data
            .events
            .iter()
            .filter(|event| {
                self.pages
                    .event_device
                    .as_ref()
                    .is_none_or(|device| device == &event.device_name)
                    && self
                        .pages
                        .event_type
                        .as_ref()
                        .is_none_or(|kind| kind == &event.event_type)
                    && matches_search(
                        &self.pages.event_search,
                        &[
                            &event.device_name,
                            &event.interface_name,
                            &event.event_type,
                            &event.previous_state,
                            &event.current_state,
                            &event.timestamp,
                        ],
                    )
            })
            .collect();

        if !self.pages.event_oldest_first {
            events.reverse();
        }

        if let Some(receiver) = &self.pages.export_receiver {
            match receiver.try_recv() {
                Ok(result) => {
                    self.pages.export_message = Some(match result {
                        Ok(path) => format!("Events exported to {}", path),
                        Err(error) => format!("Export failed: {}", error),
                    });
                    self.pages.export_receiver = None;
                    self.pages.export_sender = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pages.export_message = Some("Export failed.".to_string());
                    self.pages.export_receiver = None;
                    self.pages.export_sender = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        ui.horizontal(|ui| {
            ui.label(format!(
                "Showing {} of {} events",
                events.len(),
                data.events.len()
            ));
            let exporting = self.pages.export_receiver.is_some();
            if ui
                .add_enabled(
                    !events.is_empty() && !exporting,
                    egui::Button::new("Export CSV"),
                )
                .clicked()
            {
                let csv = events_csv(&events.iter().map(|e| (*e).clone()).collect::<Vec<_>>());
                let (sender, receiver) = mpsc::channel();
                let thread_sender = sender.clone();
                let ctx = ui.ctx().clone();
                self.pages.export_sender = Some(sender);
                self.pages.export_receiver = Some(receiver);
                self.pages.export_message = Some("Exporting events...".to_string());

                std::thread::spawn(move || {
                    let path = format!(
                        "logs/monitor/events_{}.csv",
                        chrono::Local::now().format("%Y%m%d_%H%M%S")
                    );
                    let result = crate::storage::write_atomic(&path, csv)
                        .map(|_| path)
                        .map_err(|error| format!("{:#}", error));
                    let _ = thread_sender.send(result);
                    ctx.request_repaint();
                });
            }
        });

        if let Some(message) = &self.pages.export_message {
            ui.label(message);
        }
        ui.separator();

        let mut open_device = None;
        egui::ScrollArea::both()
            .id_salt("events_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if events.is_empty() {
                    ui.label(if data.events.is_empty() {
                        "No events recorded yet. Events appear when monitoring detects a change."
                    } else {
                        "No events match the current filters."
                    });
                    return;
                }

                egui::Grid::new("events_grid")
                    .striped(true)
                    .spacing([20.0, 8.0])
                    .show(ui, |ui| {
                        header_row(
                            ui,
                            &[
                                "Time",
                                "Device",
                                "Interface",
                                "Event",
                                "Previous state",
                                "Current state",
                            ],
                        );
                        for event in events {
                            ui.label(display_time(&event.timestamp));
                            if ui.link(&event.device_name).clicked() {
                                open_device = Some(event.device_name.clone());
                            }
                            ui.label(&event.interface_name);
                            let color = match event.event_type.as_str() {
                                "INTERFACE_UP" => theme_colors.green,
                                "INTERFACE_DOWN" => theme_colors.red,
                                _ => theme_colors.accent,
                            };
                            ui.colored_label(color, &event.event_type);
                            ui.label(&event.previous_state);
                            ui.label(&event.current_state);
                            ui.end_row();
                        }
                    });
            });

        if let Some(device) = open_device {
            self.selected_device = Some(device);
            self.pages.device_search.clear();
            self.pages.device_filter = DeviceFilter::All;
            self.page = Page::Devices;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_individual_command_output() {
        let separator = "-".repeat(70);
        let report = format!(
            "Device: R1\n\n$ show version\n{separator}\nversion output\n\n$ show route\n{separator}\nroute output\n"
        );
        assert_eq!(
            command_output(&report, "show version").unwrap().trim(),
            "version output"
        );
        assert_eq!(
            command_output(&report, "show route").unwrap().trim(),
            "route output"
        );
        assert!(command_output(&report, "missing").is_none());
    }
}
