use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use eframe::egui::{self, RichText};

use crate::config::commands::Command;
use crate::config::devices::Device;
use crate::gui::app::CiscoPilotApp;
use crate::gui::pages::{Page, status_label};
use crate::gui::theme::{self, card, metric, primary, section, time};
use crate::management::{BackupInfo, DiffLine, Job, Request, Settings};

struct DeviceEditor {
    original: Option<String>,
    device: Device,
    error: Option<String>,
    pending: Option<u64>,
}

#[derive(Default)]
pub struct AdvancedState {
    editor: Option<DeviceEditor>,
    delete_device: Option<String>,

    console_devices: BTreeSet<String>,
    console_command: String,
    console_job: Option<u64>,
    console_filter: String,

    backup_devices: BTreeSet<String>,
    backup_filter: Option<String>,
    backup_selected: Option<String>,
    backup_compare: Option<String>,
    backup_search: String,
    backup_changes_only: bool,
    requested_backups: HashSet<String>,
    diff_cache: Option<(String, String, Arc<Vec<DiffLine>>)>,

    dhcp_search: String,
    dhcp_server: Option<String>,

    settings_draft: Option<Settings>,
    commands_draft: Option<Vec<Command>>,
    settings_pending: Option<u64>,
    commands_pending: Option<u64>,
    revision: u64,
    pub light_theme: bool,
}

fn code_view(ui: &mut egui::Ui, id: impl std::hash::Hash, content: &str) {
    let p = theme::colors(ui);
    egui::Frame::new()
        .fill(p.background)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .corner_radius(8)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
                let mut text = content;
                let rows = text.lines().count().clamp(1, 12);
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .font(egui::TextStyle::Monospace)
                        .frame(false)
                        .desired_rows(rows)
                        .desired_width(f32::INFINITY),
                );
            });
        });
}

fn target_picker(
    ui: &mut egui::Ui,
    devices: &[crate::gui::state::DeviceInfo],
    selected: &mut BTreeSet<String>,
) {
    selected.retain(|name| devices.iter().any(|d| &d.name == name));
    ui.horizontal_wrapped(|ui| {
        ui.strong(format!("Target devices ({})", selected.len()));
        if ui.small_button("Select all").clicked() {
            *selected = devices.iter().map(|d| d.name.clone()).collect();
        }
        if ui.small_button("Clear selection").clicked() {
            selected.clear();
        }
    });
    ui.horizontal_wrapped(|ui| {
        for device in devices {
            let mut checked = selected.contains(&device.name);
            if ui
                .checkbox(&mut checked, &device.name)
                .on_hover_text(&device.host)
                .changed()
            {
                if checked {
                    selected.insert(device.name.clone());
                } else {
                    selected.remove(&device.name);
                }
            }
        }
        if devices.is_empty() {
            ui.label("Add a device to the inventory first.");
        }
    });
}

fn job_progress(ui: &mut egui::Ui, job: &Job) {
    let completed = job.results.iter().filter(|r| r.output.is_some()).count();
    let total = job.results.len();
    ui.add(
        egui::ProgressBar::new(if total == 0 {
            0.0
        } else {
            completed as f32 / total as f32
        })
        .text(format!("{} of {} devices completed", completed, total)),
    );
}

fn backup_label(backup: &BackupInfo) -> String {
    format!("{}  |  {}", backup.device, time(&backup.timestamp))
}

impl CiscoPilotApp {
    fn send_request(&self, request: Request) -> bool {
        self.shared.management.send(&self.shared, request)
    }

    pub(super) fn sync_advanced(&mut self, ctx: &egui::Context) {
        let state = self.shared.management.snapshot();
        if state.ready && self.advanced.revision != state.saved_revision + 1 {
            self.advanced.revision = state.saved_revision + 1;
            self.advanced.light_theme = state.settings.light_theme;
            if self
                .advanced
                .editor
                .as_ref()
                .and_then(|e| e.pending)
                .is_some_and(|revision| state.saved_revision > revision)
            {
                self.advanced.editor = None;
            }
            if self
                .advanced
                .settings_pending
                .is_some_and(|revision| state.saved_revision > revision)
            {
                self.advanced.settings_draft = None;
                self.advanced.settings_pending = None;
            }
            if self
                .advanced
                .commands_pending
                .is_some_and(|revision| state.saved_revision > revision)
            {
                self.advanced.commands_draft = None;
                self.advanced.commands_pending = None;
            }
        }

        if !state.busy {
            if let Some(editor) = &mut self.advanced.editor {
                if editor.pending.take().is_some() {
                    editor.error = state
                        .notice
                        .as_ref()
                        .filter(|n| n.error)
                        .map(|n| n.text.clone());
                }
            }
            self.advanced.settings_pending = None;
            self.advanced.commands_pending = None;
        }

        let applied = ctx.data(|data| data.get_temp::<bool>(egui::Id::new("applied_theme")));
        if applied != Some(self.advanced.light_theme) {
            theme::apply(ctx, self.advanced.light_theme);
            ctx.data_mut(|data| {
                data.insert_temp(egui::Id::new("applied_theme"), self.advanced.light_theme)
            });
        }
    }

    pub(super) fn toggle_theme(&mut self) {
        self.advanced.light_theme = !self.advanced.light_theme;
        let state = self.shared.management.snapshot();
        if let Some(draft) = &mut self.advanced.settings_draft {
            draft.light_theme = self.advanced.light_theme;
        }
        if state.ready {
            let mut settings = state.settings.clone();
            settings.light_theme = self.advanced.light_theme;
            self.send_request(Request::SaveSettings(settings));
        }
    }

    pub(super) fn open_device_editor(&mut self, original: Option<&str>) {
        let inventory = self.shared.management.inventory();
        let device = match original {
            Some(name) => {
                let Some(mut device) = inventory.devices.into_iter().find(|d| d.name == name)
                else {
                    return;
                };
                device.password.clear();
                device
            }
            None => Device {
                name: String::new(),
                host: String::new(),
                username: "admin".into(),
                password: String::new(),
                port: 22,
                device_type: "cisco_ios".into(),
            },
        };
        self.advanced.editor = Some(DeviceEditor {
            original: original.map(str::to_string),
            device,
            error: None,
            pending: None,
        });
    }

    pub(super) fn open_device_console(&mut self, name: &str) {
        self.advanced.console_devices = BTreeSet::from([name.to_string()]);
        self.page = Page::Console;
    }

    pub(super) fn open_device_backups(&mut self, name: &str) {
        self.advanced.backup_devices = BTreeSet::from([name.to_string()]);
        self.advanced.backup_filter = Some(name.to_string());
        self.advanced.backup_selected = None;
        self.advanced.backup_compare = None;
        self.page = Page::Backups;
    }

    pub(super) fn request_delete_device(&mut self, name: &str) {
        self.advanced.delete_device = Some(name.to_string());
    }

    pub(super) fn render_dialogs(&mut self, ctx: &egui::Context) {
        let state = self.shared.management.snapshot();

        if let Some(editor) = &mut self.advanced.editor {
            let mut save = false;
            let mut cancel = false;
            let modal = egui::Modal::new(egui::Id::new("device_editor")).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading(if editor.original.is_some() {
                    "Edit Device"
                } else {
                    "Add Device"
                });
                ui.label("Enter the SSH connection details for this Cisco IOS device.");
                ui.add_space(8.0);

                ui.add_enabled_ui(editor.pending.is_none(), |ui| {
                    egui::Grid::new("device_editor_fields")
                        .num_columns(2)
                        .spacing([16.0, 12.0])
                        .show(ui, |ui| {
                            ui.label("Device name");
                            ui.add(
                                egui::TextEdit::singleline(&mut editor.device.name)
                                    .hint_text("Core-Router")
                                    .desired_width(280.0),
                            );
                            ui.end_row();

                            ui.label("IP address / host");
                            ui.add(
                                egui::TextEdit::singleline(&mut editor.device.host)
                                    .hint_text("192.168.1.1")
                                    .desired_width(280.0),
                            );
                            ui.end_row();

                            ui.label("SSH port");
                            ui.add(egui::DragValue::new(&mut editor.device.port).range(1..=65535));
                            ui.end_row();

                            ui.label("Username");
                            ui.add(
                                egui::TextEdit::singleline(&mut editor.device.username)
                                    .desired_width(280.0),
                            );
                            ui.end_row();

                            ui.label("Password");
                            ui.add(
                                egui::TextEdit::singleline(&mut editor.device.password)
                                    .password(true)
                                    .hint_text(if editor.original.is_some() {
                                        "Leave blank to keep current password"
                                    } else {
                                        "SSH password"
                                    })
                                    .desired_width(280.0),
                            );
                            ui.end_row();

                            ui.label("Device type");
                            ui.label("Cisco IOS");
                            ui.end_row();
                        });
                });

                if let Some(error) = &editor.error {
                    ui.colored_label(theme::colors(ui).red, error);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            editor.pending.is_none() && !state.busy,
                            primary("Save Device"),
                        )
                        .clicked()
                    {
                        save = true;
                    }
                    if ui
                        .add_enabled(editor.pending.is_none(), egui::Button::new("Cancel"))
                        .clicked()
                    {
                        cancel = true;
                    }
                    if editor.pending.is_some() {
                        ui.spinner();
                    }
                });
            });

            if save {
                let inventory = self.shared.management.inventory();
                let mut device = editor.device.clone();
                device.name = device.name.trim().to_string();
                device.host = device.host.trim().to_string();
                device.username = device.username.trim().to_string();
                if device.password.is_empty() {
                    if let Some(existing) = editor
                        .original
                        .as_ref()
                        .and_then(|name| inventory.devices.iter().find(|d| &d.name == name))
                    {
                        device.password = existing.password.clone();
                    }
                }
                match crate::management::validate_device(
                    &device,
                    editor.original.as_deref(),
                    &inventory.devices,
                ) {
                    Ok(()) => {
                        editor.error = None;
                        let revision = state.saved_revision;
                        self.selected_device = Some(device.name.clone());
                        if self.shared.management.send(
                            &self.shared,
                            Request::SaveDevice {
                                original: editor.original.clone(),
                                device,
                            },
                        ) {
                            editor.pending = Some(revision);
                        }
                    }
                    Err(error) => editor.error = Some(error.to_string()),
                }
            }
            if cancel || (modal.should_close() && editor.pending.is_none()) {
                self.advanced.editor = None;
            }
        }

        if let Some(name) = self.advanced.delete_device.clone() {
            let mut close = false;
            let mut delete = false;
            let modal = egui::Modal::new(egui::Id::new("delete_device")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading("Remove Device");
                ui.label(format!("Remove {} from the network inventory?", name));
                ui.label("Existing configuration backups will be retained.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !state.busy,
                            egui::Button::new(
                                RichText::new("Remove Device").color(theme::colors(ui).red),
                            ),
                        )
                        .clicked()
                    {
                        delete = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
            if delete {
                self.send_request(Request::DeleteDevice(name.clone()));
                if self.selected_device.as_deref() == Some(name.as_str()) {
                    self.selected_device = None;
                }
                close = true;
            }
            if close || modal.should_close() {
                self.advanced.delete_device = None;
            }
        }
    }

    pub(super) fn render_overview(&mut self, ui: &mut egui::Ui) {
        let data = self.dashboard.clone();
        let state = self.shared.management.snapshot();
        let p = theme::colors(ui);

        let online = data
            .devices
            .iter()
            .filter(|d| data.device_status(&d.name, self.topology.as_ref()) == Some(true))
            .count();
        let offline = data
            .devices
            .iter()
            .filter(|d| data.device_status(&d.name, self.topology.as_ref()) == Some(false))
            .count();
        let total = data.devices.len();
        let interfaces: usize = data
            .monitors
            .values()
            .filter_map(|m| m.health.as_ref())
            .map(|h| h.total)
            .sum();
        let up: usize = data
            .monitors
            .values()
            .filter_map(|m| m.health.as_ref())
            .map(|h| h.up)
            .sum();
        let clients = self
            .topology
            .as_ref()
            .map(|t| t.dhcp_clients.len())
            .unwrap_or(0);
        let links = self.topology.as_ref().map(|t| t.links.len()).unwrap_or(0);

        egui::ScrollArea::vertical()
            .id_salt("overview_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.columns(4, |columns| {
                    metric(
                        &mut columns[0],
                        "MANAGED DEVICES",
                        total,
                        &format!("{} discovered connections", links),
                        p.accent,
                    );
                    metric(
                        &mut columns[1],
                        "ONLINE DEVICES",
                        online,
                        &format!(
                            "{} offline  •  {} pending",
                            offline,
                            total - online - offline
                        ),
                        p.green,
                    );
                    metric(
                        &mut columns[2],
                        "ACTIVE INTERFACES",
                        format!("{} / {}", up, interfaces),
                        &format!("{} interfaces down", interfaces.saturating_sub(up)),
                        p.text,
                    );
                    metric(
                        &mut columns[3],
                        "DHCP CLIENTS",
                        clients,
                        &format!("{} saved configuration backups", state.backups.len()),
                        p.text,
                    );
                });
                ui.add_space(8.0);

                card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Quick actions").strong());
                        if ui
                            .add_enabled(state.ready && !state.busy, primary("Add Device"))
                            .clicked()
                        {
                            self.open_device_editor(None);
                        }
                        if ui.button("Open Network Map").clicked() {
                            self.page = Page::Topology;
                        }
                        if ui.button("Run Diagnostics").clicked() {
                            self.page = Page::Console;
                        }
                        if ui.button("Manage Backups").clicked() {
                            self.page = Page::Backups;
                        }
                        if ui
                            .add_enabled(state.ready, egui::Button::new("Export HTML Report"))
                            .clicked()
                        {
                            self.send_request(Request::ExportReport { html: true });
                        }
                        if ui
                            .add_enabled(state.ready, egui::Button::new("Export JSON Report"))
                            .clicked()
                        {
                            self.send_request(Request::ExportReport { html: false });
                        }
                    });
                });
                ui.add_space(8.0);

                ui.columns(2, |columns| {
                    card(&mut columns[0], |ui| {
                        section(ui, "Device availability history");
                        ui.horizontal(|ui| {
                            ui.colored_label(p.green, "Online");
                            ui.colored_label(p.red, "Offline");
                            ui.label(
                                RichText::new(format!("{} recent cycles", data.history.len()))
                                    .color(p.muted),
                            );
                        });
                        let width = ui.available_width().max(100.0);
                        let (rect, response) =
                            ui.allocate_exact_size(egui::vec2(width, 175.0), egui::Sense::hover());
                        let painter = ui.painter_at(rect);
                        for i in 0..=4 {
                            let y = rect.top() + rect.height() * i as f32 / 4.0;
                            painter.line_segment(
                                [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
                                egui::Stroke::new(1.0_f32, p.border),
                            );
                        }
                        if data.history.is_empty() {
                            painter.text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "Waiting for the first monitoring cycle",
                                egui::FontId::proportional(13.0),
                                p.muted,
                            );
                        } else {
                            let count = data.history.len();
                            let max = data
                                .history
                                .iter()
                                .map(|h| h.online + h.offline)
                                .max()
                                .unwrap_or(1)
                                .max(1) as f32;
                            let slot = rect.width() / count.max(12) as f32;
                            let bar = (slot * 0.65).min(32.0);
                            for (index, cycle) in data.history.iter().enumerate() {
                                let x = rect.left() + slot * index as f32 + (slot - bar) / 2.0;
                                let online_height =
                                    cycle.online as f32 / max * (rect.height() - 8.0);
                                let offline_height =
                                    cycle.offline as f32 / max * (rect.height() - 8.0);
                                let bottom = rect.bottom();
                                painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        egui::pos2(x, bottom - online_height),
                                        egui::pos2(x + bar, bottom),
                                    ),
                                    2.0,
                                    p.green,
                                );
                                painter.rect_filled(
                                    egui::Rect::from_min_max(
                                        egui::pos2(x, bottom - online_height - offline_height),
                                        egui::pos2(x + bar, bottom - online_height),
                                    ),
                                    2.0,
                                    p.red,
                                );
                                if let Some(pointer) = response.hover_pos() {
                                    if pointer.x >= rect.left() + slot * index as f32
                                        && pointer.x < rect.left() + slot * (index + 1) as f32
                                    {
                                        response.clone().on_hover_text(format!(
                                            "{}\nOnline: {}\nOffline: {}\nDuration: {:.2} s",
                                            time(&cycle.timestamp),
                                            cycle.online,
                                            cycle.offline,
                                            cycle.duration_ms as f64 / 1000.0
                                        ));
                                    }
                                }
                            }
                            if let (Some(first), Some(last)) =
                                (data.history.first(), data.history.last())
                            {
                                ui.horizontal(|ui| {
                                    ui.small(time(&first.timestamp));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.small(time(&last.timestamp));
                                        },
                                    );
                                });
                            }
                        }
                    });

                    card(&mut columns[1], |ui| {
                        section(ui, "Requires attention");
                        let mut issues = 0;
                        for device in &data.devices {
                            let monitor = data.monitors.get(&device.name);
                            let status = data.device_status(&device.name, self.topology.as_ref());
                            let mut message = None;
                            if status == Some(false) {
                                message = Some((
                                    monitor
                                        .and_then(|m| m.error.clone())
                                        .unwrap_or_else(|| "Device is offline".into()),
                                    p.red,
                                ));
                            } else if let Some(health) = monitor.and_then(|m| m.health.as_ref()) {
                                if health.down > 0 {
                                    message = Some((
                                        format!(
                                            "{} of {} interfaces are down",
                                            health.down, health.total
                                        ),
                                        p.yellow,
                                    ));
                                }
                            }
                            if let Some((message, color)) = message {
                                issues += 1;
                                if issues <= 5 {
                                    ui.horizontal(|ui| {
                                        if ui.link(RichText::new(&device.name).strong()).clicked() {
                                            self.open_device_monitoring(&device.name);
                                        }
                                        ui.add(
                                            egui::Label::new(RichText::new(&message).color(color))
                                                .truncate(),
                                        )
                                        .on_hover_text(message);
                                    });
                                    ui.separator();
                                }
                            }
                        }
                        if issues == 0 {
                            ui.add_space(12.0);
                            if total == 0 {
                                ui.label("Add devices to begin monitoring your network.");
                            } else if online == 0 {
                                ui.label("Waiting for device monitoring data.");
                            } else {
                                ui.colored_label(
                                    p.green,
                                    "No device or interface issues detected.",
                                );
                            }
                        } else if issues > 5 {
                            ui.label(format!("{} more devices require attention.", issues - 5));
                        }
                        if let Some(topology) = &self.topology {
                            if !topology.unknown_neighbors.is_empty() {
                                ui.add_space(6.0);
                                ui.collapsing(
                                    format!(
                                        "Unmanaged neighbors ({})",
                                        topology.unknown_neighbors.len()
                                    ),
                                    |ui| {
                                        for neighbor in &topology.unknown_neighbors {
                                            ui.label(neighbor);
                                        }
                                    },
                                );
                            }
                        }
                    });
                });
                ui.add_space(8.0);

                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        section(ui, "Network devices");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Manage inventory").clicked() {
                                self.page = Page::Devices;
                            }
                        });
                    });
                    if data.devices.is_empty() {
                        ui.label("No devices in the inventory.");
                    } else {
                        egui::ScrollArea::horizontal()
                            .id_salt("overview_devices")
                            .show(ui, |ui| {
                                egui::Grid::new("overview_device_grid")
                                    .striped(true)
                                    .spacing([28.0, 12.0])
                                    .min_col_width(110.0)
                                    .show(ui, |ui| {
                                        for title in [
                                            "Device",
                                            "Address",
                                            "Status",
                                            "Interface availability",
                                            "Last checked",
                                        ] {
                                            ui.label(RichText::new(title).color(p.muted).strong());
                                        }
                                        ui.end_row();
                                        for device in data.devices.iter().take(10) {
                                            if ui.link(&device.name).clicked() {
                                                self.selected_device = Some(device.name.clone());
                                                self.page = Page::Devices;
                                            }
                                            ui.monospace(&device.host);
                                            status_label(
                                                ui,
                                                data.device_status(
                                                    &device.name,
                                                    self.topology.as_ref(),
                                                ),
                                            );
                                            let monitor = data.monitors.get(&device.name);
                                            if let Some(health) =
                                                monitor.and_then(|m| m.health.as_ref())
                                            {
                                                let fraction = if health.total > 0 {
                                                    health.up as f32 / health.total as f32
                                                } else {
                                                    0.0
                                                };
                                                ui.add(
                                                    egui::ProgressBar::new(fraction)
                                                        .desired_width(150.0)
                                                        .text(format!(
                                                            "{} / {} up",
                                                            health.up, health.total
                                                        )),
                                                );
                                            } else {
                                                ui.label("—");
                                            }
                                            ui.label(
                                                monitor
                                                    .and_then(|m| m.checked_at.as_deref())
                                                    .map(time)
                                                    .unwrap_or_else(|| "—".into()),
                                            );
                                            ui.end_row();
                                        }
                                    });
                            });
                    }
                });
                ui.add_space(8.0);

                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        section(ui, "Recent events");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("View all events").clicked() {
                                self.page = Page::Events;
                            }
                        });
                    });
                    if data.events.is_empty() {
                        ui.label("No network changes recorded yet.");
                    }
                    for event in data.events.iter().rev().take(6) {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(time(&event.timestamp)).color(p.muted));
                            ui.strong(&event.device_name);
                            let color = if event.event_type.contains("DOWN") {
                                p.red
                            } else if event.event_type.contains("UP") {
                                p.green
                            } else {
                                p.accent
                            };
                            ui.colored_label(color, &event.event_type);
                            ui.label(format!(
                                "{}: {} → {}",
                                event.interface_name, event.previous_state, event.current_state
                            ));
                        });
                    }
                });
            });
    }

    pub(super) fn render_console(&mut self, ui: &mut egui::Ui) {
        let state = self.shared.management.snapshot();
        let data = self.dashboard.clone();
        let p = theme::colors(ui);
        if self.advanced.console_command.is_empty() {
            self.advanced.console_command = "show ip interface brief".into();
        }
        let running = state.jobs.iter().any(|j| !j.backup && j.running());

        egui::ScrollArea::vertical()
            .id_salt("console_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, |ui| {
                    section(ui, "Parallel diagnostics");
                    target_picker(ui, &data.devices, &mut self.advanced.console_devices);
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        for (label, command) in [
                            ("Interfaces", "show ip interface brief"),
                            ("Routes", "show ip route"),
                            ("Neighbors", "show cdp neighbors detail"),
                            ("Version", "show version"),
                            ("DHCP", "show ip dhcp binding"),
                            ("ARP", "show ip arp"),
                            ("Logs", "show logging"),
                        ] {
                            if ui.small_button(label).clicked() {
                                self.advanced.console_command = command.into();
                            }
                        }
                    });
                    let validation =
                        crate::management::validate_command(&self.advanced.console_command);
                    let mut run = false;
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(">").monospace().color(p.accent));
                        let response = ui.add(
                            egui::TextEdit::singleline(&mut self.advanced.console_command)
                                .font(egui::TextStyle::Monospace)
                                .desired_width((ui.available_width() - 240.0).max(150.0))
                                .hint_text("show ip route"),
                        );
                        let enabled = state.ready
                            && !running
                            && !self.advanced.console_devices.is_empty()
                            && validation.is_ok();
                        if ui.add_enabled(enabled, primary("Run Command")).clicked() {
                            run = true;
                        }
                        if enabled
                            && response.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            run = true;
                        }
                        if running && ui.button("Cancel operations").clicked() {
                            self.send_request(Request::CancelJobs);
                        }
                    });
                    match validation {
                        Ok(()) => {
                            ui.label(
                                RichText::new(
                                    "Supported commands: show, ping, and traceroute. Output filters such as | include are supported.",
                                )
                                .small()
                                .color(p.muted),
                            );
                        }
                        Err(error) => {
                            ui.colored_label(p.red, error.to_string());
                        }
                    }
                    if run {
                        self.advanced.console_job = None;
                        self.send_request(Request::Run {
                            devices: self.advanced.console_devices.iter().cloned().collect(),
                            command: self.advanced.console_command.trim().to_string(),
                            backup: false,
                        });
                    }
                });
                ui.add_space(8.0);

                let jobs: Vec<&Job> = state.jobs.iter().filter(|j| !j.backup).collect();
                let job = self
                    .advanced
                    .console_job
                    .and_then(|id| jobs.iter().copied().find(|j| j.id == id))
                    .or_else(|| jobs.first().copied());

                let Some(job) = job else {
                    card(ui, |ui| {
                        section(ui, "Command results");
                        ui.label("Select target devices and run a command to see their output here.");
                    });
                    return;
                };

                card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Session");
                        egui::ComboBox::from_id_salt("console_history")
                            .width(320.0)
                            .selected_text(format!("{}  |  {}", job.command, time(&job.started)))
                            .show_ui(ui, |ui| {
                                for item in &jobs {
                                    ui.selectable_value(
                                        &mut self.advanced.console_job,
                                        Some(item.id),
                                        format!("{}  |  {}", item.command, time(&item.started)),
                                    );
                                }
                            });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.advanced.console_filter)
                                .hint_text("Filter output lines")
                                .desired_width(200.0),
                        );
                        if ui.button("Copy all results").clicked() {
                            let text = job
                                .results
                                .iter()
                                .map(|r| {
                                    let output = match &r.output {
                                        Some(Ok(output)) => output.clone(),
                                        Some(Err(error)) => format!("Error: {}", error),
                                        None => "Running...".into(),
                                    };
                                    format!("=== {} ===\n{}", r.device, output)
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                            ui.ctx().copy_text(text);
                        }
                    });
                    job_progress(ui, job);
                });
                ui.add_space(8.0);

                let filter = self.advanced.console_filter.trim().to_lowercase();
                for result in &job.results {
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            section(ui, &result.device);
                            match &result.output {
                                None => {
                                    ui.spinner();
                                    ui.label("Running...");
                                }
                                Some(Ok(output)) => {
                                    ui.colored_label(p.green, "Completed");
                                    ui.label(
                                        RichText::new(format!("{} ms", result.elapsed_ms))
                                            .color(p.muted),
                                    );
                                    if ui.small_button("Copy").clicked() {
                                        ui.ctx().copy_text(output.clone());
                                    }
                                }
                                Some(Err(_)) => {
                                    ui.colored_label(p.red, "Failed");
                                }
                            }
                        });
                        match &result.output {
                            Some(Ok(output)) => {
                                let filtered = if filter.is_empty() {
                                    output.clone()
                                } else {
                                    output
                                        .lines()
                                        .filter(|line| line.to_lowercase().contains(&filter))
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                };
                                if filtered.is_empty() {
                                    ui.label(if output.is_empty() {
                                        "The command returned no output."
                                    } else {
                                        "No output lines match the filter."
                                    });
                                } else {
                                    code_view(ui, ("console_output", job.id, &result.device), &filtered);
                                }
                            }
                            Some(Err(error)) => {
                                ui.colored_label(p.red, error);
                            }
                            None => {}
                        }
                    });
                    ui.add_space(8.0);
                }
            });
    }

    fn ensure_backup_open(&mut self, path: &str) {
        let state = self.shared.management.snapshot();
        if state.opened_backups.contains_key(path) {
            self.advanced.requested_backups.remove(path);
        } else if self.advanced.requested_backups.insert(path.to_string()) {
            self.send_request(Request::OpenBackup(path.to_string()));
        }
    }

    pub(super) fn render_backups(&mut self, ui: &mut egui::Ui) {
        let state = self.shared.management.snapshot();
        let data = self.dashboard.clone();
        let p = theme::colors(ui);
        let running = state.jobs.iter().any(|j| j.backup && j.running());

        egui::ScrollArea::vertical()
            .id_salt("backups_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, |ui| {
                    section(ui, "Create configuration backups");
                    target_picker(ui, &data.devices, &mut self.advanced.backup_devices);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(
                                state.ready && !running && !self.advanced.backup_devices.is_empty(),
                                primary("Back Up Selected"),
                            )
                            .clicked()
                        {
                            self.send_request(Request::Run {
                                devices: self.advanced.backup_devices.iter().cloned().collect(),
                                command: "show running-config".into(),
                                backup: true,
                            });
                        }
                        if ui
                            .add_enabled(
                                state.ready && !running && !data.devices.is_empty(),
                                egui::Button::new("Back Up All Devices"),
                            )
                            .clicked()
                        {
                            self.send_request(Request::Run {
                                devices: data.devices.iter().map(|d| d.name.clone()).collect(),
                                command: "show running-config".into(),
                                backup: true,
                            });
                        }
                        if running && ui.button("Cancel operations").clicked() {
                            self.send_request(Request::CancelJobs);
                        }
                        ui.label(
                            RichText::new("Backups are stored locally in logs/backups.")
                                .color(p.muted),
                        );
                    });
                    if let Some(job) = state.jobs.iter().find(|j| j.backup) {
                        ui.add_space(4.0);
                        job_progress(ui, job);
                        ui.horizontal_wrapped(|ui| {
                            for result in &job.results {
                                match &result.output {
                                    None => {
                                        ui.label(format!("{}: running", result.device));
                                    }
                                    Some(Ok(_)) => {
                                        ui.colored_label(
                                            p.green,
                                            format!("{}: saved", result.device),
                                        );
                                    }
                                    Some(Err(error)) => {
                                        ui.colored_label(
                                            p.red,
                                            format!("{}: {}", result.device, error),
                                        );
                                    }
                                }
                            }
                        });
                    }
                });
                ui.add_space(8.0);

                card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        section(ui, &format!("Saved backups ({})", state.backups.len()));
                        let mut names: Vec<String> =
                            state.backups.iter().map(|b| b.device.clone()).collect();
                        names.sort();
                        names.dedup();
                        egui::ComboBox::from_id_salt("backup_device_filter")
                            .selected_text(
                                self.advanced
                                    .backup_filter
                                    .as_deref()
                                    .unwrap_or("All devices"),
                            )
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.advanced.backup_filter,
                                    None,
                                    "All devices",
                                );
                                for name in names {
                                    ui.selectable_value(
                                        &mut self.advanced.backup_filter,
                                        Some(name.clone()),
                                        name,
                                    );
                                }
                            });
                    });

                    let backups: Vec<&BackupInfo> = state
                        .backups
                        .iter()
                        .filter(|b| {
                            self.advanced
                                .backup_filter
                                .as_ref()
                                .is_none_or(|name| &b.device == name)
                        })
                        .collect();

                    if backups.is_empty() {
                        ui.label("No configuration backups available for this selection.");
                        return;
                    }

                    egui::ScrollArea::vertical()
                        .id_salt("backup_list")
                        .max_height(210.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            egui::Grid::new("backup_grid")
                                .striped(true)
                                .spacing([30.0, 10.0])
                                .show(ui, |ui| {
                                    ui.strong("Device");
                                    ui.strong("Created");
                                    ui.strong("Actions");
                                    ui.end_row();
                                    for backup in backups {
                                        ui.label(&backup.device);
                                        ui.label(time(&backup.timestamp));
                                        ui.horizontal(|ui| {
                                            if ui
                                                .selectable_label(
                                                    self.advanced.backup_selected.as_ref()
                                                        == Some(&backup.path),
                                                    "View",
                                                )
                                                .clicked()
                                            {
                                                self.advanced.backup_selected =
                                                    Some(backup.path.clone());
                                                self.advanced.backup_compare = None;
                                                self.advanced
                                                    .requested_backups
                                                    .remove(&backup.path);
                                            }
                                            let previous = state.backups.iter().find(|other| {
                                                other.device == backup.device
                                                    && other.timestamp < backup.timestamp
                                            });
                                            if ui
                                                .add_enabled(
                                                    previous.is_some(),
                                                    egui::Button::new("Compare with previous")
                                                        .small(),
                                                )
                                                .clicked()
                                            {
                                                self.advanced.backup_selected =
                                                    Some(backup.path.clone());
                                                self.advanced.backup_compare =
                                                    previous.map(|b| b.path.clone());
                                                self.advanced
                                                    .requested_backups
                                                    .remove(&backup.path);
                                                if let Some(previous) = previous {
                                                    self.advanced
                                                        .requested_backups
                                                        .remove(&previous.path);
                                                }
                                            }
                                        });
                                        ui.end_row();
                                    }
                                });
                        });
                });

                let Some(selected) = self.advanced.backup_selected.clone() else {
                    return;
                };
                ui.add_space(8.0);
                self.ensure_backup_open(&selected);
                if let Some(compare) = self.advanced.backup_compare.clone() {
                    self.ensure_backup_open(&compare);
                }
                let state = self.shared.management.snapshot();

                card(ui, |ui| {
                    let Some(info) = state.backups.iter().find(|b| b.path == selected) else {
                        ui.label("Selected backup is unavailable.");
                        return;
                    };
                    section(ui, &format!("Configuration: {}", backup_label(info)));
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Compare with");
                        let previous = self
                            .advanced
                            .backup_compare
                            .as_ref()
                            .and_then(|path| state.backups.iter().find(|b| &b.path == path));
                        egui::ComboBox::from_id_salt("backup_compare")
                            .width(300.0)
                            .selected_text(
                                previous
                                    .map(backup_label)
                                    .unwrap_or_else(|| "View full configuration".into()),
                            )
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.advanced.backup_compare,
                                    None,
                                    "View full configuration",
                                );
                                for backup in &state.backups {
                                    if backup.path != selected {
                                        if ui
                                            .selectable_value(
                                                &mut self.advanced.backup_compare,
                                                Some(backup.path.clone()),
                                                backup_label(backup),
                                            )
                                            .clicked()
                                        {
                                            self.advanced.requested_backups.remove(&backup.path);
                                        }
                                    }
                                }
                            });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.advanced.backup_search)
                                .hint_text("Search configuration")
                                .desired_width(190.0),
                        );
                        if self.advanced.backup_compare.is_some() {
                            ui.checkbox(&mut self.advanced.backup_changes_only, "Changes only");
                        }
                        if let Some(content) = state.opened_backups.get(&selected) {
                            if ui.button("Copy configuration").clicked() {
                                ui.ctx().copy_text(content.content.clone());
                            }
                        }
                    });

                    let Some(current) = state.opened_backups.get(&selected) else {
                        ui.horizontal(|ui| {
                            ui.label("Loading backup...");
                            if ui.small_button("Retry").clicked() {
                                self.advanced.requested_backups.remove(&selected);
                            }
                        });
                        return;
                    };
                    let search = self.advanced.backup_search.trim().to_lowercase();

                    if let Some(compare) = self.advanced.backup_compare.clone() {
                        let Some(old) = state.opened_backups.get(&compare) else {
                            ui.horizontal(|ui| {
                                ui.label("Loading comparison backup...");
                                if ui.small_button("Retry").clicked() {
                                    self.advanced.requested_backups.remove(&compare);
                                }
                            });
                            return;
                        };
                        let cached = self
                            .advanced
                            .diff_cache
                            .as_ref()
                            .is_some_and(|(a, b, _)| a == &compare && b == &selected);
                        if !cached {
                            self.advanced.diff_cache = Some((
                                compare.clone(),
                                selected.clone(),
                                Arc::new(crate::management::diff_configs(
                                    &old.content,
                                    &current.content,
                                )),
                            ));
                        }
                        let diff = self.advanced.diff_cache.as_ref().unwrap().2.clone();
                        let added = diff
                            .iter()
                            .filter(|l| matches!(l, DiffLine::Added(_)))
                            .count();
                        let removed = diff
                            .iter()
                            .filter(|l| matches!(l, DiffLine::Removed(_)))
                            .count();
                        ui.horizontal(|ui| {
                            ui.colored_label(p.green, format!("+{} added", added));
                            ui.colored_label(p.red, format!("−{} removed", removed));
                            if added == 0 && removed == 0 {
                                ui.label("The configurations are identical.");
                            }
                        });
                        let lines: Vec<&DiffLine> = diff
                            .iter()
                            .filter(|line| {
                                let text = match line {
                                    DiffLine::Same(t) => {
                                        if self.advanced.backup_changes_only {
                                            return false;
                                        }
                                        t
                                    }
                                    DiffLine::Added(t) | DiffLine::Removed(t) => t,
                                };
                                search.is_empty() || text.to_lowercase().contains(&search)
                            })
                            .collect();
                        egui::ScrollArea::horizontal()
                            .id_salt("diff_horizontal")
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("diff_vertical")
                                    .max_height(480.0)
                                    .show_rows(ui, 18.0, lines.len(), |ui, range| {
                                        for index in range {
                                            let (prefix, text, color) = match lines[index] {
                                                DiffLine::Same(t) => (" ", t, p.muted),
                                                DiffLine::Added(t) => ("+", t, p.green),
                                                DiffLine::Removed(t) => ("-", t, p.red),
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(format!("{} {}", prefix, text))
                                                        .monospace()
                                                        .color(color),
                                                )
                                                .extend(),
                                            );
                                        }
                                    });
                            });
                    } else if search.is_empty() {
                        code_view(ui, ("backup_content", &selected), &current.content);
                    } else {
                        let filtered = current
                            .content
                            .lines()
                            .enumerate()
                            .filter(|(_, line)| line.to_lowercase().contains(&search))
                            .map(|(index, line)| format!("{:>4}: {}", index + 1, line))
                            .collect::<Vec<_>>()
                            .join("\n");
                        if filtered.is_empty() {
                            ui.label("No configuration lines match your search.");
                        } else {
                            code_view(ui, ("backup_filtered", &selected), &filtered);
                        }
                    }
                });
            });
    }

    pub(super) fn render_dhcp(&mut self, ui: &mut egui::Ui) {
        let p = theme::colors(ui);
        let clients = self
            .topology
            .as_ref()
            .map(|t| t.dhcp_clients.clone())
            .unwrap_or_default();
        let mut servers: Vec<String> = clients.iter().map(|c| c.dhcp_server.clone()).collect();
        servers.sort();
        servers.dedup();
        let macs: HashSet<&str> = clients.iter().map(|c| c.mac_address.as_str()).collect();

        ui.columns(3, |columns| {
            metric(
                &mut columns[0],
                "DHCP LEASES",
                clients.len(),
                "Collected during network discovery",
                p.accent,
            );
            metric(
                &mut columns[1],
                "DHCP SERVERS",
                servers.len(),
                "Routers reporting active leases",
                p.text,
            );
            metric(
                &mut columns[2],
                "UNIQUE CLIENTS",
                macs.len(),
                "Distinct MAC addresses",
                p.green,
            );
        });
        ui.add_space(8.0);

        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.advanced.dhcp_search)
                        .hint_text("Search IP, MAC, server, or lease")
                        .desired_width(260.0),
                );
                egui::ComboBox::from_id_salt("dhcp_server")
                    .selected_text(
                        self.advanced
                            .dhcp_server
                            .as_deref()
                            .unwrap_or("All servers"),
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.advanced.dhcp_server, None, "All servers");
                        for server in &servers {
                            ui.selectable_value(
                                &mut self.advanced.dhcp_server,
                                Some(server.clone()),
                                server,
                            );
                        }
                    });
                if ui.button("Reset filters").clicked() {
                    self.advanced.dhcp_search.clear();
                    self.advanced.dhcp_server = None;
                }
                if ui
                    .add_enabled(!self.dashboard.discovering, primary("Refresh DHCP Clients"))
                    .clicked()
                {
                    self.request_discovery();
                }
            });
        });
        ui.add_space(8.0);

        let search = self.advanced.dhcp_search.trim().to_lowercase();
        let filtered: Vec<_> = clients
            .iter()
            .filter(|c| {
                self.advanced
                    .dhcp_server
                    .as_ref()
                    .is_none_or(|s| &c.dhcp_server == s)
                    && (search.is_empty()
                        || [
                            &c.ip_address,
                            &c.mac_address,
                            &c.dhcp_server,
                            &c.lease_expiration,
                            &c.client_type,
                        ]
                        .iter()
                        .any(|value| value.to_lowercase().contains(&search)))
            })
            .collect();

        card(ui, |ui| {
            ui.horizontal(|ui| {
                section(ui, &format!("Leases ({})", filtered.len()));
                if ui
                    .add_enabled(!filtered.is_empty(), egui::Button::new("Copy as CSV"))
                    .clicked()
                {
                    let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
                    let mut csv =
                        String::from("dhcp_server,ip_address,mac_address,lease_expiration,type\n");
                    for c in &filtered {
                        csv.push_str(
                            &[
                                &c.dhcp_server,
                                &c.ip_address,
                                &c.mac_address,
                                &c.lease_expiration,
                                &c.client_type,
                            ]
                            .iter()
                            .map(|s| quote(s))
                            .collect::<Vec<_>>()
                            .join(","),
                        );
                        csv.push('\n');
                    }
                    ui.ctx().copy_text(csv);
                }
            });
            if filtered.is_empty() {
                ui.add_space(12.0);
                ui.label(if clients.is_empty() {
                    "No DHCP clients discovered. Clients appear here when a router reports DHCP bindings."
                } else {
                    "No DHCP clients match the current filters."
                });
                return;
            }
            egui::ScrollArea::both()
                .id_salt("dhcp_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Grid::new("dhcp_grid")
                        .striped(true)
                        .spacing([32.0, 12.0])
                        .show(ui, |ui| {
                            for title in [
                                "IP address",
                                "MAC address",
                                "DHCP server",
                                "Lease expiration",
                                "Type",
                            ] {
                                ui.strong(title);
                            }
                            ui.end_row();
                            for client in filtered {
                                ui.monospace(&client.ip_address);
                                ui.monospace(&client.mac_address);
                                if ui.link(&client.dhcp_server).clicked() {
                                    self.selected_device = Some(client.dhcp_server.clone());
                                    self.page = Page::Devices;
                                }
                                ui.label(&client.lease_expiration);
                                ui.label(&client.client_type);
                                ui.end_row();
                            }
                        });
                });
        });
    }

    pub(super) fn render_settings(&mut self, ui: &mut egui::Ui) {
        let state = self.shared.management.snapshot();
        let p = theme::colors(ui);

        egui::ScrollArea::vertical()
            .id_salt("settings_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if !state.ready {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Waiting for configuration to load...");
                    });
                }

                ui.add_enabled_ui(state.ready, |ui| {
                    card(ui, |ui| {
                        section(ui, "General preferences");
                        let draft = self
                            .advanced
                            .settings_draft
                            .get_or_insert_with(|| state.settings.clone());

                        egui::Grid::new("settings_grid")
                            .num_columns(2)
                            .spacing([30.0, 14.0])
                            .show(ui, |ui| {
                                ui.label("Monitoring interval");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut draft.interval_seconds)
                                            .range(1..=31_536_000)
                                            .suffix(" seconds"),
                                    );
                                    for (label, seconds) in
                                        [("15 s", 15), ("30 s", 30), ("1 min", 60), ("5 min", 300)]
                                    {
                                        if ui
                                            .selectable_label(draft.interval_seconds == seconds, label)
                                            .clicked()
                                        {
                                            draft.interval_seconds = seconds;
                                        }
                                    }
                                });
                                ui.end_row();

                                ui.label("Topology root device");
                                egui::ComboBox::from_id_salt("root_device")
                                    .selected_text(if draft.root_device.is_empty() {
                                        "Select a device"
                                    } else {
                                        &draft.root_device
                                    })
                                    .show_ui(ui, |ui| {
                                        for device in &self.dashboard.devices {
                                            ui.selectable_value(
                                                &mut draft.root_device,
                                                device.name.clone(),
                                                &device.name,
                                            );
                                        }
                                    });
                                ui.end_row();

                                ui.label("Appearance");
                                ui.horizontal(|ui| {
                                    ui.selectable_value(&mut draft.light_theme, false, "Dark");
                                    ui.selectable_value(&mut draft.light_theme, true, "Light");
                                });
                                ui.end_row();
                            });

                        if std::env::var_os("CISCOPILOT_MONITOR_INTERVAL").is_some() {
                            ui.colored_label(
                                p.yellow,
                                "CISCOPILOT_MONITOR_INTERVAL overrides the saved interval when the application starts.",
                            );
                        }
                        let valid = (5..=86_400).contains(&draft.interval_seconds)
                            || draft.interval_seconds == state.settings.interval_seconds;
                        if !valid {
                            ui.colored_label(
                                p.red,
                                "Choose an interval between 5 seconds and 24 hours.",
                            );
                        }
                        let changed = *draft != state.settings;
                        let mut save = None;
                        let mut reset = false;
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    valid && changed && !state.busy,
                                    primary("Save Preferences"),
                                )
                                .clicked()
                            {
                                save = Some(draft.clone());
                            }
                            if ui
                                .add_enabled(changed, egui::Button::new("Discard changes"))
                                .clicked()
                            {
                                reset = true;
                            }
                        });
                        if let Some(settings) = save {
                            if self.send_request(Request::SaveSettings(settings)) {
                                self.advanced.settings_pending = Some(state.saved_revision);
                            }
                        }
                        if reset {
                            self.advanced.settings_draft = None;
                        }
                    });
                    ui.add_space(8.0);

                    card(ui, |ui| {
                        section(ui, "Automatic monitoring commands");
                        ui.label(
                            RichText::new(
                                "Enabled commands run on every device during each monitoring cycle. Keep \"show ip interface brief\" enabled to collect interface health.",
                            )
                            .color(p.muted),
                        );
                        let draft = self
                            .advanced
                            .commands_draft
                            .get_or_insert_with(|| state.commands.clone());
                        let mut remove = None;
                        let available = ui.available_width();
                        let name_width = ((available - 170.0) * 0.36).max(110.0);
                        let command_width = ((available - 170.0) * 0.64).max(150.0);
                        let cell = |ui: &mut egui::Ui, width: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(width, 30.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_min_width(width);
                                    add(ui);
                                },
                            );
                        };
                        ui.horizontal(|ui| {
                            cell(ui, 60.0, &mut |ui| {
                                ui.strong("Enabled");
                            });
                            cell(ui, name_width, &mut |ui| {
                                ui.strong("Name");
                            });
                            cell(ui, command_width, &mut |ui| {
                                ui.strong("Command");
                            });
                        });
                        for (index, command) in draft.iter_mut().enumerate() {
                            ui.push_id(("monitoring_command_row", index), |ui| {
                                ui.horizontal(|ui| {
                                    cell(ui, 60.0, &mut |ui| {
                                        ui.checkbox(&mut command.enabled, "");
                                    });
                                    ui.add(
                                        egui::TextEdit::singleline(&mut command.name)
                                            .desired_width(name_width)
                                            .hint_text("Command name"),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut command.command)
                                            .font(egui::TextStyle::Monospace)
                                            .desired_width(command_width)
                                            .hint_text("show version"),
                                    );
                                    if ui.small_button("Remove").clicked() {
                                        remove = Some(index);
                                    }
                                });
                            });
                        }
                        if let Some(index) = remove {
                            draft.remove(index);
                        }

                        let changed = draft.len() != state.commands.len()
                            || draft.iter().zip(&state.commands).any(|(a, b)| {
                                a.name != b.name
                                    || a.command != b.command
                                    || a.enabled != b.enabled
                            });
                        let mut error = None;
                        let mut seen = HashSet::new();
                        for command in draft.iter() {
                            if command.name.trim().is_empty() {
                                error = Some("Each command needs a name.".to_string());
                                break;
                            }
                            if let Err(e) = crate::management::validate_command(&command.command) {
                                error = Some(format!("{}: {}", command.name, e));
                                break;
                            }
                            if !seen.insert(command.command.trim().to_string()) {
                                error = Some(format!("Duplicate command: {}", command.command));
                                break;
                            }
                        }
                        if let Some(error) = &error {
                            ui.colored_label(p.red, error);
                        }

                        let mut save = None;
                        let mut reset = false;
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Add Command").clicked() {
                                draft.push(Command {
                                    name: String::new(),
                                    command: String::new(),
                                    enabled: true,
                                });
                            }
                            if ui
                                .add_enabled(
                                    changed && error.is_none() && !state.busy,
                                    primary("Save Commands"),
                                )
                                .clicked()
                            {
                                save = Some(draft.clone());
                            }
                            if ui
                                .add_enabled(changed, egui::Button::new("Reset commands"))
                                .clicked()
                            {
                                reset = true;
                            }
                        });
                        if let Some(commands) = save {
                            if self.send_request(Request::SaveCommands(commands)) {
                                self.advanced.commands_pending = Some(state.saved_revision);
                            }
                        }
                        if reset {
                            self.advanced.commands_draft = None;
                        }
                    });
                    ui.add_space(8.0);

                    card(ui, |ui| {
                        section(ui, "Reports and configuration files");
                        ui.label("Export a network report containing devices, interfaces, connections, and DHCP clients.");
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Export HTML Report").clicked() {
                                self.send_request(Request::ExportReport { html: true });
                            }
                            if ui.button("Export JSON Report").clicked() {
                                self.send_request(Request::ExportReport { html: false });
                            }
                            if ui
                                .add_enabled(
                                    !state.busy,
                                    egui::Button::new("Reload Configuration from Disk"),
                                )
                                .on_hover_text("Reload saved files and discard unsaved edits")
                                .clicked()
                            {
                                self.send_request(Request::Reload);
                                self.advanced.settings_draft = None;
                                self.advanced.commands_draft = None;
                            }
                        });
                        ui.separator();
                        egui::Grid::new("file_locations")
                            .spacing([30.0, 8.0])
                            .show(ui, |ui| {
                                for (name, path) in [
                                    ("Device inventory", "devices.json"),
                                    ("Monitoring commands", "commands.json"),
                                    ("Application settings", "settings.json"),
                                    ("Configuration backups", "logs/backups"),
                                    ("Network reports", "logs/reports"),
                                ] {
                                    ui.label(name);
                                    ui.monospace(path);
                                    ui.end_row();
                                }
                            });
                    });
                });
                ui.add_space(8.0);

                card(ui, |ui| {
                    section(ui, "Monitoring controls and shortcuts");
                    let paused = self.shared.controls.paused.load(Ordering::Relaxed);
                    if ui
                        .button(if paused {
                            "Resume Automatic Monitoring"
                        } else {
                            "Pause Automatic Monitoring"
                        })
                        .clicked()
                    {
                        self.toggle_monitoring();
                    }
                    ui.label(
                        RichText::new(
                            "Ctrl+1 through Ctrl+9: switch pages  •  Ctrl+0: Settings  •  F5: rediscover network",
                        )
                        .color(p.muted),
                    );
                });
            });
    }
}
