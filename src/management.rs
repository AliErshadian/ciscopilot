use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use crate::config::commands::{Command, CommandConfig};
use crate::config::devices::{Device, DeviceConfig};
use crate::gui::state::{CommandInfo, DeviceInfo, SharedUi};
use crate::network::batch::execute_device;

pub const SETTINGS_FILE: &str = "settings.json";
const BACKUP_DIR: &str = "logs/backups";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub interval_seconds: u64,
    pub light_theme: bool,
    pub root_device: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interval_seconds: 30,
            light_theme: false,
            root_device: "RouterSSH".to_string(),
        }
    }
}

#[derive(Clone, Default)]
pub struct Inventory {
    pub devices: Vec<Device>,
    pub commands: Vec<Command>,
    pub settings: Settings,
}

impl Inventory {
    pub fn enabled_commands(&self) -> Vec<Command> {
        self.commands
            .iter()
            .filter(|command| command.enabled)
            .cloned()
            .collect()
    }

    pub fn root(&self) -> String {
        if self
            .devices
            .iter()
            .any(|device| device.name == self.settings.root_device)
        {
            self.settings.root_device.clone()
        } else {
            self.devices
                .first()
                .map(|device| device.name.clone())
                .unwrap_or_default()
        }
    }
}

#[derive(Clone, Debug)]
pub struct JobResult {
    pub device: String,
    pub elapsed_ms: u64,
    pub output: Option<Result<String, String>>,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: u64,
    pub command: String,
    pub started: String,
    pub backup: bool,
    pub results: Vec<JobResult>,
}

impl Job {
    pub fn running(&self) -> bool {
        self.results.iter().any(|result| result.output.is_none())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupContent {
    pub device: String,
    pub host: String,
    pub timestamp: String,
    pub content: String,
}

#[derive(Clone, Debug)]
pub struct BackupInfo {
    pub path: String,
    pub device: String,
    pub timestamp: String,
}

#[derive(Clone, Default)]
pub struct ManagementState {
    pub ready: bool,
    pub busy: bool,
    pub commands: Vec<Command>,
    pub settings: Settings,
    pub jobs: Vec<Job>,
    pub backups: Vec<BackupInfo>,
    pub opened_backups: HashMap<String, Arc<BackupContent>>,
    pub notice: Option<Notice>,
    pub saved_revision: u64,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub text: String,
    pub error: bool,
}

pub enum Request {
    SaveDevice {
        original: Option<String>,
        device: Device,
    },
    DeleteDevice(String),
    SaveCommands(Vec<Command>),
    SaveSettings(Settings),
    Reload,
    Run {
        devices: Vec<String>,
        command: String,
        backup: bool,
    },
    CancelJobs,
    OpenBackup(String),
    ExportReport {
        html: bool,
    },
}

pub struct Management {
    inventory: RwLock<Inventory>,
    state: RwLock<Arc<ManagementState>>,
    sender: mpsc::UnboundedSender<Request>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<Request>>>,
}

impl Default for Management {
    fn default() -> Self {
        let (sender, receiver) = mpsc::unbounded_channel();
        Self {
            inventory: RwLock::new(Inventory::default()),
            state: RwLock::new(Arc::new(ManagementState::default())),
            sender,
            receiver: Mutex::new(Some(receiver)),
        }
    }
}

impl Management {
    pub fn inventory(&self) -> Inventory {
        self.inventory
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn snapshot(&self) -> Arc<ManagementState> {
        self.state.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn update(&self, ui: &SharedUi, f: impl FnOnce(&mut ManagementState)) {
        {
            let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
            f(Arc::make_mut(&mut state));
        }
        ui.notifications.notify();
    }

    #[cfg(test)]
    pub fn take_requests(&self) -> Vec<Request> {
        let mut receiver = self.receiver.lock().unwrap();
        let mut requests = Vec::new();
        if let Some(receiver) = receiver.as_mut() {
            while let Ok(request) = receiver.try_recv() {
                requests.push(request);
            }
        }
        let mut state = self.state.write().unwrap();
        Arc::make_mut(&mut state).busy = false;
        requests
    }

    #[cfg(test)]
    pub fn test_update(&self, f: impl FnOnce(&mut ManagementState)) {
        f(Arc::make_mut(&mut self.state.write().unwrap()));
    }

    pub fn dismiss_notice(&self, ui: &SharedUi) {
        self.update(ui, |state| state.notice = None);
    }

    pub fn send(&self, ui: &SharedUi, request: Request) -> bool {
        let configuration = matches!(
            request,
            Request::SaveDevice { .. }
                | Request::DeleteDevice(_)
                | Request::SaveCommands(_)
                | Request::SaveSettings(_)
                | Request::Reload
        );
        if configuration {
            self.update(ui, |state| state.busy = true);
        }
        if self.sender.send(request).is_err() {
            self.update(ui, |state| {
                state.busy = false;
                state.notice = Some(Notice {
                    text: "The backend is unavailable.".into(),
                    error: true,
                });
            });
            return false;
        }
        true
    }

    pub fn initialize(&self, ui: &SharedUi, inventory: Inventory) {
        *self.inventory.write().unwrap_or_else(|e| e.into_inner()) = inventory.clone();
        self.update(ui, |state| {
            state.ready = true;
            state.commands = inventory.commands;
            state.settings = inventory.settings;
        });
    }
}

pub fn load_settings() -> Result<Settings> {
    let mut settings: Settings = match std::fs::read_to_string(SETTINGS_FILE) {
        Ok(content) => serde_json::from_str(&content).context("Invalid settings.json")?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(error) => return Err(error).context("Cannot read settings.json"),
    };

    if let Ok(value) = std::env::var("CISCOPILOT_MONITOR_INTERVAL") {
        match value.parse::<u64>() {
            Ok(seconds) if (1..=31_536_000).contains(&seconds) => {
                settings.interval_seconds = seconds;
            }
            _ => eprintln!("[CONFIG] Invalid CISCOPILOT_MONITOR_INTERVAL; using saved setting"),
        }
    }
    if !(1..=31_536_000).contains(&settings.interval_seconds) {
        bail!("Monitoring interval must be between 1 and 31536000 seconds");
    }
    Ok(settings)
}

pub fn load_all_commands() -> Result<Vec<Command>> {
    let content =
        std::fs::read_to_string(crate::COMMANDS_FILE).context("Failed to read commands.json")?;
    let config: CommandConfig =
        serde_json::from_str(&content).context("Invalid commands.json format")?;
    Ok(config.commands)
}

pub fn validate_command(command: &str) -> Result<()> {
    let command = command.trim();
    if command.is_empty() {
        bail!("Enter a command.");
    }
    if command.chars().any(|c| c.is_control()) {
        bail!("Enter a single command on one line.");
    }
    let lower = command.to_lowercase();
    let first = lower.split_whitespace().next().unwrap_or("");
    if !matches!(first, "show" | "ping" | "traceroute") {
        bail!("Use a diagnostic command starting with show, ping, or traceroute.");
    }
    if lower.contains(';') {
        bail!("Enter one command at a time.");
    }
    for part in lower.split('|').skip(1) {
        let filter = part.split_whitespace().next().unwrap_or("");
        if !matches!(
            filter,
            "include" | "exclude" | "begin" | "section" | "count" | "format"
        ) {
            bail!(
                "This output filter is not supported. Use include, exclude, begin, section, or count."
            );
        }
    }
    Ok(())
}

pub fn validate_device(device: &Device, original: Option<&str>, devices: &[Device]) -> Result<()> {
    if device.name.trim().is_empty() {
        bail!("Device name is required.");
    }
    if device.name.chars().any(char::is_control) {
        bail!("Device name contains invalid characters.");
    }
    if device.host.trim().is_empty()
        || device
            .host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '/')
    {
        bail!("Enter a valid IP address or hostname.");
    }
    if device.port == 0 {
        bail!("SSH port must be between 1 and 65535.");
    }
    if device.username.trim().is_empty() {
        bail!("SSH username is required.");
    }
    if device.password.is_empty() {
        bail!("SSH password is required.");
    }
    for existing in devices {
        if Some(existing.name.as_str()) == original {
            continue;
        }
        if existing.name.eq_ignore_ascii_case(&device.name)
            || crate::safe_filename(&existing.name) == crate::safe_filename(&device.name)
        {
            bail!("Another device already uses this name or log filename.");
        }
        if existing.host.eq_ignore_ascii_case(&device.host) {
            bail!("Another device already uses this host address.");
        }
    }
    Ok(())
}

pub fn clean_output(output: &str, command: &str) -> String {
    let normalized = output.replace('\r', "");
    let mut lines: Vec<&str> = normalized.lines().collect();

    if lines
        .first()
        .is_some_and(|line| line.trim() == command.trim())
    {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    if lines.last().is_some_and(|line| {
        let line = line.trim();
        !line.contains(char::is_whitespace) && (line.ends_with('#') || line.ends_with('>'))
    }) {
        lines.pop();
    }
    let mut result = lines.join("\n");
    if !result.is_empty() {
        result.push('\n');
    }
    result
}

fn list_backups() -> Result<Vec<BackupInfo>> {
    std::fs::create_dir_all(BACKUP_DIR)?;
    let mut backups = Vec::new();
    for entry in std::fs::read_dir(BACKUP_DIR)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(_) => continue,
        };
        if let Ok(backup) = serde_json::from_str::<BackupContent>(&content) {
            backups.push(BackupInfo {
                path: path.to_string_lossy().into_owned(),
                device: backup.device,
                timestamp: backup.timestamp,
            });
        }
    }
    backups.sort_by(|a, b| {
        chrono::DateTime::parse_from_rfc3339(&b.timestamp)
            .ok()
            .cmp(&chrono::DateTime::parse_from_rfc3339(&a.timestamp).ok())
            .then_with(|| a.device.cmp(&b.device))
    });
    Ok(backups)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffLine {
    Same(String),
    Removed(String),
    Added(String),
}

pub fn diff_configs(old: &str, new: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();

    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let left = &a[prefix..a.len() - suffix];
    let right = &b[prefix..b.len() - suffix];
    let mut result: Vec<DiffLine> = a[..prefix]
        .iter()
        .map(|line| DiffLine::Same((*line).to_string()))
        .collect();

    if (left.len() + 1).saturating_mul(right.len() + 1) > 4_000_000 {
        result.extend(left.iter().map(|l| DiffLine::Removed((*l).to_string())));
        result.extend(right.iter().map(|l| DiffLine::Added((*l).to_string())));
    } else {
        let width = right.len() + 1;
        let mut table = vec![0u32; (left.len() + 1) * width];
        for i in (0..left.len()).rev() {
            for j in (0..right.len()).rev() {
                table[i * width + j] = if left[i] == right[j] {
                    table[(i + 1) * width + j + 1] + 1
                } else {
                    table[(i + 1) * width + j].max(table[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < left.len() && j < right.len() {
            if left[i] == right[j] {
                result.push(DiffLine::Same(left[i].to_string()));
                i += 1;
                j += 1;
            } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
                result.push(DiffLine::Removed(left[i].to_string()));
                i += 1;
            } else {
                result.push(DiffLine::Added(right[j].to_string()));
                j += 1;
            }
        }
        result.extend(
            left[i..]
                .iter()
                .map(|l| DiffLine::Removed((*l).to_string())),
        );
        result.extend(right[j..].iter().map(|l| DiffLine::Added((*l).to_string())));
    }

    result.extend(
        a[a.len() - suffix..]
            .iter()
            .map(|line| DiffLine::Same((*line).to_string())),
    );
    result
}

fn publish_inventory(ui: &SharedUi, inventory: &Inventory, saved: bool) {
    *ui.management
        .inventory
        .write()
        .unwrap_or_else(|e| e.into_inner()) = inventory.clone();

    crate::network::batch::expand_connections(inventory.devices.len());

    ui.update_dashboard(|data| {
        data.devices = inventory
            .devices
            .iter()
            .map(|device| DeviceInfo {
                name: device.name.clone(),
                host: device.host.clone(),
                username: device.username.clone(),
                port: device.port,
                device_type: device.device_type.clone(),
            })
            .collect();
        let names: HashSet<&str> = inventory.devices.iter().map(|d| d.name.as_str()).collect();
        data.monitors
            .retain(|name, _| names.contains(name.as_str()));
        data.commands = inventory
            .enabled_commands()
            .into_iter()
            .map(|command| CommandInfo {
                name: command.name,
                command: command.command,
            })
            .collect();
        data.interval_seconds = inventory.settings.interval_seconds;
    });

    ui.management.update(ui, |state| {
        state.commands = inventory.commands.clone();
        state.settings = inventory.settings.clone();
        if saved {
            state.saved_revision += 1;
        }
    });
}

fn write_json<T: Serialize>(path: &str, value: &T, private: bool) -> Result<()> {
    let json = serde_json::to_vec_pretty(value)?;
    if private {
        crate::storage::write_private(path, json)
    } else {
        crate::storage::write_atomic(path, json)
    }
}

fn apply_configuration(ui: &SharedUi, request: Request) -> Result<String> {
    let mut inventory = ui.management.inventory();

    let message = match request {
        Request::SaveDevice {
            original,
            mut device,
        } => {
            device.name = device.name.trim().to_string();
            device.host = device.host.trim().to_string();
            device.username = device.username.trim().to_string();

            let existing = match &original {
                Some(name) => Some(
                    inventory
                        .devices
                        .iter()
                        .position(|d| &d.name == name)
                        .ok_or_else(|| anyhow!("Device no longer exists."))?,
                ),
                None => None,
            };
            if device.password.is_empty() {
                if let Some(index) = existing {
                    device.password = inventory.devices[index].password.clone();
                }
            }
            validate_device(&device, original.as_deref(), &inventory.devices)?;

            let name = device.name.clone();
            if let Some(index) = existing {
                inventory.devices[index] = device;
            } else {
                inventory.devices.push(device);
            }
            write_json(
                crate::DEVICES_FILE,
                &DeviceConfig {
                    devices: inventory.devices.clone(),
                },
                true,
            )?;

            if let Some(old) = original {
                if old != name && inventory.settings.root_device == old {
                    inventory.settings.root_device = name.clone();
                    write_json(SETTINGS_FILE, &inventory.settings, false)?;
                }
                // Discard cached data if the device identity or connection changed.
                ui.update_dashboard(|data| {
                    data.monitors.remove(&old);
                });
            }
            format!("Device {} saved.", name)
        }
        Request::DeleteDevice(name) => {
            let before = inventory.devices.len();
            inventory.devices.retain(|device| device.name != name);
            if before == inventory.devices.len() {
                bail!("Device no longer exists.");
            }
            write_json(
                crate::DEVICES_FILE,
                &DeviceConfig {
                    devices: inventory.devices.clone(),
                },
                true,
            )?;
            format!("Device {} removed from inventory.", name)
        }
        Request::SaveCommands(mut commands) => {
            let mut seen = HashSet::new();
            for command in &mut commands {
                command.name = command.name.trim().to_string();
                command.command = command.command.trim().to_string();
                if command.name.is_empty() {
                    bail!("Each command needs a name.");
                }
                validate_command(&command.command)?;
                if !seen.insert(command.command.clone()) {
                    bail!("Duplicate command: {}", command.command);
                }
            }
            write_json(
                crate::COMMANDS_FILE,
                &CommandConfig {
                    commands: commands.clone(),
                },
                false,
            )?;
            inventory.commands = commands;
            publish_inventory(ui, &inventory, true);
            return Ok(
                "Monitoring commands saved. They apply to the next monitoring cycle.".into(),
            );
        }
        Request::SaveSettings(settings) => {
            if !(5..=86_400).contains(&settings.interval_seconds)
                && settings.interval_seconds != inventory.settings.interval_seconds
            {
                bail!("Choose a monitoring interval between 5 seconds and 24 hours.");
            }
            write_json(SETTINGS_FILE, &settings, false)?;
            let root_changed = settings.root_device != inventory.settings.root_device;
            inventory.settings = settings;
            publish_inventory(ui, &inventory, true);
            ui.controls.settings_changed.notify_one();
            if root_changed {
                ui.controls.discover_now.notify_one();
            }
            return Ok("Settings saved.".into());
        }
        Request::Reload => {
            let devices: DeviceConfig = serde_json::from_str(
                &std::fs::read_to_string(crate::DEVICES_FILE)
                    .context("Cannot read devices.json")?,
            )
            .context("Invalid devices.json")?;
            let commands = load_all_commands()?;
            let settings = load_settings()?;
            inventory = Inventory {
                devices: devices.devices,
                commands,
                settings,
            };
            ui.controls.settings_changed.notify_one();
            "Configuration reloaded from disk.".into()
        }
        _ => bail!("Unsupported configuration request."),
    };

    publish_inventory(ui, &inventory, true);
    ui.controls.discover_now.notify_one();
    ui.controls.monitor_now.notify_one();
    Ok(message)
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn export_report(ui: &SharedUi, html: bool) -> Result<String> {
    let data = ui
        .dashboard
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let topology = ui
        .topology
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let generated = Utc::now().to_rfc3339();
    std::fs::create_dir_all("logs/reports")?;

    let devices: Vec<_> = data
        .devices
        .iter()
        .map(|device| {
            let monitor = data.monitors.get(&device.name);
            serde_json::json!({
                "name": device.name,
                "host": device.host,
                "port": device.port,
                "device_type": device.device_type,
                "online": data.device_status(&device.name, topology.as_deref()),
                "last_checked": monitor.and_then(|m| m.checked_at.clone()),
                "error": monitor.and_then(|m| m.error.clone()),
                "health": monitor.and_then(|m| m.health.as_deref()),
            })
        })
        .collect();

    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S_%3f");
    if !html {
        let path = format!("logs/reports/network_{}.json", stamp);
        write_json(
            &path,
            &serde_json::json!({
                "generated_at": generated,
                "devices": devices,
                "topology": topology.as_deref(),
                "events": data.events.as_ref(),
            }),
            false,
        )?;
        return Ok(path);
    }

    let mut body = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>CiscoPilot Network Report</title>\
         <style>body{font-family:Arial,sans-serif;margin:40px;color:#172033}h1{color:#164e8a}\
         table{border-collapse:collapse;width:100%;margin:16px 0 32px}th,td{border:1px solid #d8dee8;\
         padding:9px;text-align:left}th{background:#eef3fa}</style></head><body>\
         <h1>CiscoPilot Network Report</h1>",
    );
    body.push_str(&format!("<p>Generated: {}</p>", escape_html(&generated)));
    body.push_str("<h2>Devices</h2><table><tr><th>Device</th><th>Address</th><th>Status</th><th>Health</th><th>Interfaces up</th></tr>");
    for device in &data.devices {
        let monitor = data.monitors.get(&device.name);
        let health = monitor.and_then(|m| m.health.as_ref());
        let status = match data.device_status(&device.name, topology.as_deref()) {
            Some(true) => "Online",
            Some(false) => "Offline",
            None => "Pending",
        };
        body.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape_html(&device.name),
            escape_html(&device.host),
            status,
            escape_html(
                health
                    .map(|h| h.health_status.as_str())
                    .unwrap_or("Unknown")
            ),
            health
                .map(|h| format!("{} / {}", h.up, h.total))
                .unwrap_or_else(|| "-".into())
        ));
    }
    body.push_str("</table>");

    body.push_str("<h2>Interfaces</h2><table><tr><th>Device</th><th>Interface</th><th>IP address</th><th>Status</th><th>Protocol</th></tr>");
    for device in &data.devices {
        if let Some(health) = data
            .monitors
            .get(&device.name)
            .and_then(|m| m.health.as_ref())
        {
            for interface in &health.interfaces {
                body.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    escape_html(&device.name),
                    escape_html(&interface.name),
                    escape_html(&interface.ip_address),
                    escape_html(&interface.status),
                    escape_html(&interface.protocol)
                ));
            }
        }
    }
    body.push_str("</table>");

    if let Some(topology) = topology {
        body.push_str("<h2>Connections</h2><table><tr><th>Local device</th><th>Local interface</th><th>Remote device</th><th>Remote interface</th></tr>");
        for link in &topology.links {
            body.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(&link.local_device),
                escape_html(&link.local_interface),
                escape_html(&link.remote_device),
                escape_html(&link.remote_interface)
            ));
        }
        body.push_str("</table><h2>DHCP clients</h2><table><tr><th>Server</th><th>IP address</th><th>MAC address</th><th>Lease</th></tr>");
        for client in &topology.dhcp_clients {
            body.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape_html(&client.dhcp_server),
                escape_html(&client.ip_address),
                escape_html(&client.mac_address),
                escape_html(&client.lease_expiration)
            ));
        }
        body.push_str("</table>");
    }
    body.push_str("</body></html>");
    let path = format!("logs/reports/network_{}.html", stamp);
    crate::storage::write_atomic(&path, body)?;
    Ok(path)
}

struct JobCompletion {
    job: u64,
    index: usize,
    elapsed_ms: u64,
    output: Result<String, String>,
    backup: bool,
}

fn start_job(
    ui: &SharedUi,
    tasks: &mut JoinSet<JobCompletion>,
    task_info: &mut HashMap<tokio::task::Id, (u64, usize)>,
    next_id: &mut u64,
    names: Vec<String>,
    command: String,
    backup: bool,
) -> Result<()> {
    validate_command(&command)?;
    let inventory = ui.management.inventory();
    let devices: Vec<Device> = inventory
        .devices
        .into_iter()
        .filter(|device| names.contains(&device.name))
        .collect();
    if devices.is_empty() {
        bail!("Select at least one device.");
    }
    if ui
        .management
        .snapshot()
        .jobs
        .iter()
        .any(|job| job.backup == backup && job.running())
    {
        bail!("A similar operation is already running.");
    }

    *next_id += 1;
    let id = *next_id;
    let job = Job {
        id,
        command: command.clone(),
        started: Utc::now().to_rfc3339(),
        backup,
        results: devices
            .iter()
            .map(|device| JobResult {
                device: device.name.clone(),
                elapsed_ms: 0,
                output: None,
            })
            .collect(),
    };
    ui.management.update(ui, |state| {
        state.jobs.insert(0, job);
        while state.jobs.len() > 20 {
            if let Some(index) = state.jobs.iter().rposition(|job| !job.running()) {
                state.jobs.remove(index);
            } else {
                break;
            }
        }
    });

    for (index, device) in devices.into_iter().enumerate() {
        let command = command.clone();
        let handle = tasks.spawn(async move {
            let started = std::time::Instant::now();
            let commands = vec![command.clone()];
            let result = execute_device(&device, &commands, false, |_, _| {})
                .await
                .and_then(|mut output| {
                    output
                        .outputs
                        .drain(..)
                        .next()
                        .ok_or_else(|| anyhow!("No command output received"))?
                        .map_err(|error| anyhow!(error))
                })
                .map(|output| clean_output(&output, &command));

            let output = match result {
                Ok(content) if backup => {
                    let lower = content.to_lowercase();
                    if content.trim().is_empty()
                        || content
                            .lines()
                            .any(|line| line.trim_start().starts_with('%'))
                        || !(lower.contains("hostname ") || lower.contains("version "))
                    {
                        Err("The device did not return a valid running configuration.".into())
                    } else {
                        crate::storage::blocking(move || {
                            std::fs::create_dir_all(BACKUP_DIR)?;
                            let timestamp = Utc::now();
                            let path = format!(
                                "{}/{}_{}.json",
                                BACKUP_DIR,
                                crate::safe_filename(&device.name),
                                timestamp.format("%Y%m%d_%H%M%S_%9f")
                            );
                            let backup = BackupContent {
                                device: device.name,
                                host: device.host,
                                timestamp: timestamp.to_rfc3339(),
                                content,
                            };
                            write_json(&path, &backup, true)?;
                            Ok(path)
                        })
                        .await
                        .map_err(|error| format!("{:#}", error))
                    }
                }
                Ok(content) => Ok(content),
                Err(error) => Err(format!("{:#}", error)),
            };

            JobCompletion {
                job: id,
                index,
                elapsed_ms: started.elapsed().as_millis() as u64,
                output,
                backup,
            }
        });
        task_info.insert(handle.id(), (id, index));
    }
    Ok(())
}

fn set_notice(ui: &SharedUi, result: Result<String>) {
    ui.management.update(ui, |state| {
        state.notice = Some(match result {
            Ok(text) => Notice { text, error: false },
            Err(error) => Notice {
                text: format!("{:#}", error),
                error: true,
            },
        });
    });
}

pub async fn run(ui: SharedUi) {
    let receiver = ui
        .management
        .receiver
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let Some(mut receiver) = receiver else {
        return;
    };

    match crate::storage::blocking(list_backups).await {
        Ok(backups) => ui.management.update(&ui, |state| state.backups = backups),
        Err(error) => set_notice(&ui, Err(error)),
    }

    let mut tasks: JoinSet<JobCompletion> = JoinSet::new();
    let mut task_info = HashMap::new();
    let mut next_id = 0u64;

    loop {
        tokio::select! {
            request = receiver.recv() => {
                let Some(request) = request else { break; };
                match request {
                    Request::Run { devices, command, backup } => {
                        if let Err(error) = start_job(
                            &ui, &mut tasks, &mut task_info, &mut next_id,
                            devices, command, backup,
                        ) {
                            set_notice(&ui, Err(error));
                        }
                    }
                    Request::CancelJobs => {
                        tasks.abort_all();
                        while tasks.join_next().await.is_some() {}
                        task_info.clear();
                        ui.management.update(&ui, |state| {
                            for job in &mut state.jobs {
                                for result in &mut job.results {
                                    if result.output.is_none() {
                                        result.output = Some(Err("Cancelled".into()));
                                    }
                                }
                            }
                        });
                        if let Ok(backups) = crate::storage::blocking(list_backups).await {
                            ui.management.update(&ui, |state| state.backups = backups);
                        }
                        set_notice(&ui, Ok("Running operations cancelled.".into()));
                    }
                    Request::OpenBackup(path) => {
                        let known = ui.management.snapshot().backups.iter()
                            .any(|backup| backup.path == path);
                        if !known {
                            set_notice(&ui, Err(anyhow!("Backup not found.")));
                            continue;
                        }
                        let read_path = path.clone();
                        let result = crate::storage::blocking(move || {
                            let content = std::fs::read_to_string(read_path)?;
                            Ok(serde_json::from_str::<BackupContent>(&content)?)
                        }).await;
                        match result {
                            Ok(backup) => ui.management.update(&ui, |state| {
                                // Keep the cache bounded while retaining recently created backups.
                                if state.opened_backups.len() >= 40 {
                                    let oldest = state
                                        .opened_backups
                                        .iter()
                                        .min_by(|a, b| a.1.timestamp.cmp(&b.1.timestamp))
                                        .map(|(key, _)| key.clone());
                                    if let Some(oldest) = oldest {
                                        state.opened_backups.remove(&oldest);
                                    }
                                }
                                state.opened_backups.insert(path, Arc::new(backup));
                            }),
                            Err(error) => set_notice(&ui, Err(error)),
                        }
                    }
                    Request::ExportReport { html } => {
                        let report_ui = ui.clone();
                        let result = crate::storage::blocking(move || export_report(&report_ui, html)).await;
                        set_notice(&ui, result.map(|path| format!("Report exported to {}", path)));
                    }
                    configuration => {
                        let config_ui = ui.clone();
                        let result = crate::storage::blocking(move || {
                            apply_configuration(&config_ui, configuration)
                        }).await;
                        ui.management.update(&ui, |state| state.busy = false);
                        set_notice(&ui, result);
                    }
                }
            }
            Some(joined) = tasks.join_next_with_id(), if !tasks.is_empty() => {
                let completion = match joined {
                    Ok((id, completion)) => {
                        task_info.remove(&id);
                        completion
                    }
                    Err(error) => {
                        let Some((job, index)) = task_info.remove(&error.id()) else { continue; };
                        JobCompletion {
                            job,
                            index,
                            elapsed_ms: 0,
                            output: Err(format!("Operation failed: {}", error)),
                            backup: false,
                        }
                    }
                };
                let refresh = completion.backup;
                ui.management.update(&ui, |state| {
                    if let Some(result) = state.jobs.iter_mut()
                        .find(|job| job.id == completion.job)
                        .and_then(|job| job.results.get_mut(completion.index))
                    {
                        result.elapsed_ms = completion.elapsed_ms;
                        result.output = Some(completion.output);
                    }
                });
                if refresh {
                    if let Ok(backups) = crate::storage::blocking(list_backups).await {
                        ui.management.update(&ui, |state| state.backups = backups);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_diagnostic_commands() {
        assert!(validate_command("show ip route").is_ok());
        assert!(validate_command("show running-config | include hostname").is_ok());
        assert!(validate_command("reload").is_err());
        assert!(validate_command("show version\nreload").is_err());
        assert!(validate_command("show running-config | redirect flash:test").is_err());
    }

    #[test]
    fn compares_configuration_changes() {
        assert_eq!(
            diff_configs("a\nb\nc\n", "a\nx\nc\n"),
            vec![
                DiffLine::Same("a".into()),
                DiffLine::Removed("b".into()),
                DiffLine::Added("x".into()),
                DiffLine::Same("c".into()),
            ]
        );
    }

    #[test]
    fn removes_command_echo_and_prompt() {
        assert_eq!(
            clean_output("show clock\r\n12:00:00\r\nR1#", "show clock"),
            "12:00:00\n"
        );
    }
}
