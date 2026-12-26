mod analyzer;
mod config;
mod gui;
mod management;
mod monitor;
mod network;
mod parser;
mod storage;
mod topology;

use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

use analyzer::health::{HealthReport, analyze_interfaces};
use config::commands::{Command, load_commands};
use config::devices::{Device, load_devices};
use gui::state::SharedUi;
use monitor::events::MonitorEvent;
use monitor::state::{MonitorState, load_state, update_device_state};
use network::batch::{env_limit, execute_batch};
use parser::interfaces::{Interface, parse_interfaces};
use topology::recursive::DiscoveryProgress;

static MONITOR_WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

const MONITOR_INTERVAL: u64 = 30;

const DEVICES_FILE: &str = "devices.json";
const COMMANDS_FILE: &str = "commands.json";
const STATE_FILE: &str = "logs/monitor/state.json";
const EVENTS_FILE: &str = "logs/monitor/events.json";
const TOPOLOGY_FILE: &str = "logs/topology/network_topology.json";

async fn create_directories() -> Result<()> {
    for directory in ["logs", "logs/monitor", "logs/topology", "logs/health"] {
        tokio::fs::create_dir_all(directory)
            .await
            .with_context(|| format!("Cannot create directory: {}", directory))?;
    }
    Ok(())
}

fn safe_filename(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect()
}

fn publish_topology(ui: &SharedUi, topology: topology::models::NetworkTopology) -> Result<()> {
    *ui.topology
        .write()
        .map_err(|_| anyhow!("Topology lock poisoned"))? = Some(Arc::new(topology));
    ui.notifications.notify();
    Ok(())
}

fn publish_progress(ui: &SharedUi, progress: DiscoveryProgress) -> Result<()> {
    let progress = Arc::new(progress);
    *ui.topology
        .write()
        .map_err(|_| anyhow!("Topology lock poisoned"))? =
        Some(Arc::new(progress.topology.clone()));
    *ui.progress
        .write()
        .map_err(|_| anyhow!("Progress lock poisoned"))? = Some(progress);
    ui.notifications.notify();
    Ok(())
}

async fn run_topology_discovery(
    devices: Vec<Device>,
    root_device: &str,
    ui: SharedUi,
    initial_monitoring: Option<topology::recursive::InitialMonitoring>,
) -> Result<()> {
    println!("\n==============================================");
    println!("          NETWORK TOPOLOGY DISCOVERY");
    println!("==============================================");

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let root_name = root_device.to_string();

    // JoinSet aborts the discovery task if this future is cancelled.
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        topology::recursive::discover_all_devices(devices, &root_name, Some(tx), initial_monitoring)
            .await
    });

    while let Some(progress) = rx.recv().await {
        println!(
            "[DISCOVERY] {} ({}/{})",
            progress.message, progress.scanned_devices, progress.known_devices
        );
        publish_progress(&ui, progress)?;
    }

    let topology = tasks
        .join_next()
        .await
        .ok_or_else(|| anyhow!("Discovery task missing"))?
        .context("Discovery task failed")??;

    storage::save_json(TOPOLOGY_FILE, topology.clone()).await?;

    println!("\n[TOPOLOGY] Discovery completed");
    println!("[TOPOLOGY] Root: {}", topology.root_device);
    println!("[TOPOLOGY] Nodes: {}", topology.nodes.len());
    println!("[TOPOLOGY] Links: {}", topology.links.len());
    println!(
        "[TOPOLOGY] Unknown neighbors: {}",
        topology.unknown_neighbors.len()
    );

    println!("\nDiscovered devices:");
    for node in &topology.nodes {
        println!(
            "  {} | {} | depth={} | reachable={}",
            node.name, node.ip_address, node.depth, node.reachable
        );
    }

    println!("\nDiscovered connections:");
    for link in &topology.links {
        println!(
            "  {} {} <--> {} {}",
            link.local_device, link.local_interface, link.remote_device, link.remote_interface
        );
    }

    let current_names: std::collections::HashSet<String> = ui
        .management
        .inventory()
        .devices
        .into_iter()
        .map(|device| device.name)
        .collect();
    ui.update_dashboard(|data| {
        for node in &topology.nodes {
            if !current_names.contains(&node.name) {
                continue;
            }
            let monitor = data.monitors.entry(node.name.clone()).or_default();
            monitor.online = Some(node.reachable);
            if node.reachable {
                monitor.error = None;
            }
        }
    });

    publish_topology(&ui, topology)?;
    println!("\n[TOPOLOGY] Saved to {}", TOPOLOGY_FILE);
    Ok(())
}

struct ProcessedDevice {
    index: usize,
    name: String,
    result: Result<(Vec<Interface>, HealthReport), String>,
    output: Arc<String>,
}

fn process_device(index: usize, name: String, result: Result<String, String>) -> ProcessedDevice {
    let output = Arc::new(result.as_ref().cloned().unwrap_or_default());
    let filename = safe_filename(&name);
    let error_path = format!("logs/{}_error.log", filename);

    let result = match result {
        Ok(output) => {
            let log_path = format!("logs/{}.log", filename);
            if let Err(error) = storage::write_atomic(&log_path, &output) {
                eprintln!("[ERROR] Cannot save log for {}: {:#}", name, error);
            }

            let interfaces = parse_interfaces(&output);
            let health = analyze_interfaces(&interfaces);
            let health_path = format!("logs/health/{}_health.json", filename);

            let saved = serde_json::to_vec_pretty(&health)
                .map_err(anyhow::Error::from)
                .and_then(|json| storage::write_atomic(&health_path, json));

            if let Err(error) = saved {
                eprintln!(
                    "[ERROR] Cannot save health report for {}: {:#}",
                    name, error
                );
            }

            if let Err(error) = std::fs::remove_file(&error_path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ERROR] Cannot remove {}: {}", error_path, error);
                }
            }

            Ok((interfaces, health))
        }
        Err(error) => {
            if let Err(write_error) = storage::write_atomic(&error_path, &error) {
                eprintln!("[ERROR] Cannot save error log: {:#}", write_error);
            }
            Err(error)
        }
    };

    ProcessedDevice {
        index,
        name,
        result,
        output,
    }
}

fn format_file_time(path: &str) -> Option<String> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let time: chrono::DateTime<Utc> = modified.into();
    Some(time.to_rfc3339())
}

fn load_initial_dashboard(devices: &[Device], commands: &[Command]) -> gui::state::DashboardData {
    use gui::state::{CommandInfo, DashboardData, DeviceInfo, DeviceMonitor};

    let mut data = DashboardData {
        interval_seconds: MONITOR_INTERVAL,
        ..Default::default()
    };

    for device in devices {
        data.devices.push(DeviceInfo {
            name: device.name.clone(),
            host: device.host.clone(),
            username: device.username.clone(),
            port: device.port,
            device_type: device.device_type.clone(),
        });

        let filename = safe_filename(&device.name);
        let health_path = format!("logs/health/{}_health.json", filename);
        let log_path = format!("logs/{}.log", filename);
        let error_path = format!("logs/{}_error.log", filename);

        let health = std::fs::read_to_string(&health_path)
            .ok()
            .and_then(|content| serde_json::from_str::<HealthReport>(&content).ok())
            .map(Arc::new);
        let output = std::fs::read_to_string(&log_path).unwrap_or_default();
        let error = std::fs::read_to_string(&error_path).ok();

        let monitor = DeviceMonitor {
            checked_at: if error.is_some() {
                format_file_time(&error_path)
            } else {
                format_file_time(&log_path)
            },
            last_success: format_file_time(&log_path),
            online: None,
            saved: true,
            error,
            health,
            output: Arc::new(output),
        };
        data.monitors.insert(device.name.clone(), monitor);
    }

    data.commands = commands
        .iter()
        .map(|command| CommandInfo {
            name: command.name.clone(),
            command: command.command.clone(),
        })
        .collect();

    match std::fs::read_to_string(EVENTS_FILE) {
        Ok(content) => match serde_json::from_str::<Vec<MonitorEvent>>(&content) {
            Ok(events) => data.events = Arc::new(events),
            Err(error) => data.error = Some(format!("Cannot read saved events: {}", error)),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => data.error = Some(format!("Cannot read saved events: {}", error)),
    }

    data
}

async fn run_monitoring_cycle(
    devices: Vec<Device>,
    executable_commands: Vec<Command>,
    monitor_state: &mut MonitorState,
    initial_results: Option<tokio::sync::oneshot::Receiver<Vec<network::batch::BatchResult>>>,
    ui: &SharedUi,
) -> Result<()> {
    println!("\n==============================================");
    println!("             MONITORING CYCLE");
    println!("==============================================");
    println!("[MONITOR] Started at {}", Utc::now().to_rfc3339());

    let commands: Vec<String> = executable_commands
        .iter()
        .map(|command| command.command.clone())
        .collect();

    if commands.is_empty() {
        println!("[MONITOR] No enabled commands found.");
        return Ok(());
    }

    let shared_results = match initial_results {
        Some(receiver) => receiver.await.ok(),
        None => None,
    };

    let results = match shared_results {
        Some(results) => results,
        None => {
            let limit = network::batch::connection_limit(devices.len());
            execute_batch(devices, commands, limit).await?
        }
    };

    let cpu_count = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(2);
    let processing_limit = Arc::new(Semaphore::new(cpu_count));
    let mut tasks = JoinSet::new();

    for (index, (name, result)) in results.into_iter().enumerate() {
        let permit = processing_limit.clone().acquire_owned().await?;
        tasks.spawn_blocking(move || {
            let _permit = permit;
            process_device(index, name, result)
        });
    }

    let mut processed = Vec::new();
    while let Some(task) = tasks.join_next().await {
        match task {
            Ok(device) => processed.push(device),
            Err(error) => eprintln!("[MONITOR ERROR] Processing task failed: {}", error),
        }
    }
    processed.sort_by_key(|device| device.index);

    let mut cycle_events: Vec<MonitorEvent> = Vec::new();
    let mut successful_devices = 0usize;
    let mut failed_devices = 0usize;
    let checked_at = Utc::now().to_rfc3339();
    let mut updates = Vec::new();

    for device in processed {
        let device_name = device.name;

        match device.result {
            Ok((interfaces, health_report)) => {
                successful_devices += 1;
                updates.push((
                    device_name.clone(),
                    Ok((Arc::new(health_report.clone()), device.output)),
                ));
                println!("\n[SUCCESS] Device: {}", device_name);
                println!(
                    "[INTERFACES] {} interfaces found on {}",
                    interfaces.len(),
                    device_name
                );

                for interface in &interfaces {
                    println!(
                        "  {} | {} | {} | {}",
                        interface.name, interface.ip_address, interface.status, interface.protocol
                    );
                }

                println!(
                    "[HEALTH] {} | UP: {} | DOWN: {} | NO IP: {}",
                    health_report.health_status,
                    health_report.up,
                    health_report.down,
                    health_report.no_ip
                );

                let new_events = update_device_state(monitor_state, &device_name, &interfaces);

                for event in &new_events {
                    println!(
                        "[EVENTS] {} | {} | {} -> {}",
                        event.event_type,
                        event.interface_name,
                        event.previous_state,
                        event.current_state
                    );
                }
                cycle_events.extend(new_events);
            }
            Err(error) => {
                failed_devices += 1;
                println!("[ERROR] Device {}: {}", device_name, error);
                updates.push((device_name, Err(error)));
            }
        }
    }

    let current_names: std::collections::HashSet<String> = ui
        .management
        .inventory()
        .devices
        .into_iter()
        .map(|device| device.name)
        .collect();

    ui.update_dashboard(|data| {
        for (name, result) in updates {
            if !current_names.contains(&name) {
                continue;
            }
            let monitor = data.monitors.entry(name).or_default();
            monitor.checked_at = Some(checked_at.clone());
            monitor.saved = false;
            match result {
                Ok((health, output)) => {
                    monitor.online = Some(true);
                    monitor.last_success = Some(checked_at.clone());
                    monitor.error = None;
                    monitor.health = Some(health);
                    monitor.output = output;
                }
                Err(error) => {
                    monitor.online = Some(false);
                    monitor.error = Some(error);
                }
            }
        }
        if !cycle_events.is_empty() {
            Arc::make_mut(&mut data.events).extend(cycle_events.iter().cloned());
        }
        data.last_cycle = Some(checked_at.clone());
        data.cycles += 1;
    });

    // Persist both records together in one background operation so that
    // cancellation cannot separate state updates from their events.
    let state = monitor_state.clone();
    let events = cycle_events.clone();
    storage::blocking(move || {
        let _guard = MONITOR_WRITES.lock().unwrap_or_else(|e| e.into_inner());
        let state_result = serde_json::to_vec_pretty(&state)
            .map_err(anyhow::Error::from)
            .and_then(|json| storage::write_atomic(STATE_FILE, json))
            .context("Failed to save monitoring state");

        let events_result = monitor::events::append_events_blocking(EVENTS_FILE, events)
            .context("Failed to save monitoring events");

        state_result.and(events_result)
    })
    .await?;

    println!("\n----------------------------------------------");
    println!("MONITORING SUMMARY");
    println!("----------------------------------------------");
    println!("[SUMMARY] Successful devices: {}", successful_devices);
    println!("[SUMMARY] Failed devices: {}", failed_devices);
    println!("[SUMMARY] New events: {}", cycle_events.len());
    println!("[SUMMARY] Finished at {}", Utc::now().to_rfc3339());
    println!("----------------------------------------------");

    Ok(())
}

async fn wait_for_shutdown(mut shutdown: watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow() {
            return;
        }
        if shutdown.changed().await.is_err() {
            return;
        }
    }
}

async fn run_backend(ui: SharedUi, shutdown: watch::Receiver<bool>, once: bool) -> Result<()> {
    println!("\n==============================================");
    println!("       CISCO PILOT - NETWORK AUTOMATION");
    println!("==============================================");

    create_directories().await?;

    let (device_config, executable_commands, monitor_state) = tokio::try_join!(
        async {
            load_devices(DEVICES_FILE)
                .await
                .context("Failed to load devices.json")
        },
        async {
            load_commands(COMMANDS_FILE)
                .await
                .context("Failed to load commands.json")
        },
        async {
            load_state(STATE_FILE)
                .await
                .context("Failed to load monitoring state")
        },
    )?;

    let devices = device_config.devices;
    let (all_commands, settings) = storage::blocking(|| {
        Ok((
            management::load_all_commands()?,
            management::load_settings()?,
        ))
    })
    .await?;
    network::batch::configure_connections(devices.len());
    ui.management.initialize(
        &ui,
        management::Inventory {
            devices: devices.clone(),
            commands: all_commands,
            settings: settings.clone(),
        },
    );
    println!("[+] {} devices loaded", devices.len());
    println!("[+] {} enabled commands loaded", executable_commands.len());
    println!("[+] Monitoring state loaded");

    let initial_devices = devices.clone();
    let initial_commands = executable_commands.clone();
    let initial_dashboard =
        storage::blocking(move || Ok(load_initial_dashboard(&initial_devices, &initial_commands)))
            .await?;
    ui.update_dashboard(|data| *data = initial_dashboard);

    let monitor_state = Arc::new(tokio::sync::Mutex::new(monitor_state));
    network::batch::configure_connections(devices.len());

    // The initial scan collects discovery and monitoring data over one
    // connection per device, with all devices starting together.
    let (initial_sender, initial_receiver) = tokio::sync::oneshot::channel();
    let initial_monitoring = if executable_commands.is_empty() {
        None
    } else {
        Some(topology::recursive::InitialMonitoring {
            commands: executable_commands
                .iter()
                .map(|command| command.command.clone())
                .collect(),
            sender: initial_sender,
        })
    };

    let discovery = {
        let ui = ui.clone();
        async move {
            let mut initial_monitoring = initial_monitoring;
            loop {
                let inventory = ui.management.inventory();
                let devices = inventory.devices.clone();
                let root = inventory.root();
                ui.update_dashboard(|data| {
                    data.discovering = true;
                    data.discovery_error = None;
                });

                let result = run_topology_discovery(
                    devices.clone(),
                    &root,
                    ui.clone(),
                    initial_monitoring.take(),
                )
                .await;

                if let Err(error) = &result {
                    eprintln!("[TOPOLOGY ERROR] {:#}", error);
                    eprintln!("[TOPOLOGY] Monitoring will continue.");
                }

                let error_message = result.as_ref().err().map(|error| format!("{:#}", error));
                ui.update_dashboard(|data| {
                    data.discovering = false;
                    data.discovery_error = error_message;
                });

                if once {
                    return result;
                }

                ui.controls.discover_now.notified().await;
            }
        }
    };

    let monitoring = {
        let monitor_state = monitor_state.clone();
        let ui = ui.clone();
        async move {
            let mut seconds = settings.interval_seconds;

            println!("[+] Monitoring service started");
            println!("[+] Monitoring interval: {} seconds", seconds);

            ui.update_dashboard(|data| data.interval_seconds = seconds);
            let mut initial_receiver = Some(initial_receiver);
            let mut next = tokio::time::Instant::now();

            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(next) => {
                        if ui.controls.paused.load(std::sync::atomic::Ordering::Relaxed) {
                            next = tokio::time::Instant::now() + Duration::from_secs(seconds);
                            continue;
                        }
                    }
                    _ = ui.controls.monitor_now.notified() => {}
                    _ = ui.controls.settings_changed.notified() => {
                        seconds = ui.management.inventory().settings.interval_seconds;
                        next = tokio::time::Instant::now() + Duration::from_secs(seconds);
                        continue;
                    }
                }

                ui.update_dashboard(|data| {
                    data.running = true;
                    data.error = None;
                });
                let started = std::time::Instant::now();

                let result = {
                    let mut state = monitor_state.lock().await;
                    {
                        let inventory = ui.management.inventory();
                        run_monitoring_cycle(
                            inventory.devices.clone(),
                            inventory.enabled_commands(),
                            &mut state,
                            initial_receiver.take(),
                            &ui,
                        )
                        .await
                    }
                };

                let error_message = result.as_ref().err().map(|error| format!("{:#}", error));
                let duration_ms = started.elapsed().as_millis() as u64;
                ui.update_dashboard(|data| {
                    data.running = false;
                    data.duration_ms = duration_ms;
                    data.error = error_message;
                    let online = data
                        .devices
                        .iter()
                        .filter(|device| {
                            data.monitors.get(&device.name).and_then(|m| m.online) == Some(true)
                        })
                        .count();
                    let offline = data
                        .devices
                        .iter()
                        .filter(|device| {
                            data.monitors.get(&device.name).and_then(|m| m.online) == Some(false)
                        })
                        .count();
                    data.history.push(gui::state::CycleHistory {
                        timestamp: Utc::now().to_rfc3339(),
                        online,
                        offline,
                        duration_ms,
                    });
                    if data.history.len() > 60 {
                        data.history.remove(0);
                    }
                });
                seconds = ui.management.inventory().settings.interval_seconds;
                next = tokio::time::Instant::now() + Duration::from_secs(seconds);

                if once {
                    return result;
                }

                if let Err(error) = result {
                    eprintln!("[MONITOR ERROR] {:#}", error);
                }
            }
        }
    };

    let services = async {
        if once {
            let (discovery_result, monitoring_result) = tokio::join!(discovery, monitoring);
            discovery_result.and(monitoring_result)
        } else {
            // Discovery and monitoring start together. Monitoring continues
            // after the initial discovery has finished.
            let ((), ()) = tokio::join!(
                async {
                    let _ = discovery.await;
                },
                async {
                    if let Err(error) = monitoring.await {
                        eprintln!("[MONITOR ERROR] {:#}", error);
                    }
                }
            );
            Ok(())
        }
    };

    let result = tokio::select! {
        result = services => result,
        _ = management::run(ui.clone()) => Err(anyhow!("Management service stopped")),
        _ = wait_for_shutdown(shutdown) => {
            println!("[+] Shutdown requested");
            Ok(())
        }
        signal = tokio::signal::ctrl_c() => {
            match signal {
                Ok(()) => println!("\n[+] Shutdown signal received"),
                Err(error) => eprintln!("[ERROR] Ctrl+C handler failed: {}", error),
            }
            Ok(())
        }
    };

    // Wait for persistence that may still be running after cancellation.
    let state = monitor_state.lock().await;
    let final_state = state.clone();
    storage::blocking(move || {
        let _guard = MONITOR_WRITES.lock().unwrap_or_else(|e| e.into_inner());
        let json = serde_json::to_vec_pretty(&final_state)?;
        storage::write_atomic(STATE_FILE, json)
    })
    .await?;

    println!("[+] Monitoring state saved");
    println!("[+] Backend stopped");
    result
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Gui,
    Headless,
    Once,
}

fn main() -> eframe::Result<()> {
    let mode = match std::env::args().nth(1).as_deref() {
        None => Mode::Gui,
        Some("--headless") => Mode::Headless,
        Some("--once") => Mode::Once,
        Some("--help" | "-h") => {
            println!("CiscoPilot - Network Automation");
            println!("Usage: ciscopilot [--headless | --once]");
            println!("  --headless  Run discovery and monitoring without the GUI");
            println!("  --once      Run discovery and one monitoring cycle, then exit");
            println!("\nEnvironment:");
            println!(
                "  CISCOPILOT_MAX_CONNECTIONS   Concurrent SSH connections (default: all devices)"
            );
            println!("  CISCOPILOT_MONITOR_INTERVAL  Monitoring interval in seconds (default: 30)");
            println!(
                "  CISCOPILOT_WORKERS           Async runtime worker threads (default: CPU count)"
            );
            return Ok(());
        }
        Some(argument) => {
            eprintln!("Unknown argument: {}. Use --help for usage.", argument);
            std::process::exit(2);
        }
    };

    let ui = SharedUi::default();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let backend_ui = ui.clone();
    let backend = std::thread::Builder::new()
        .name("ciscopilot-backend".to_string())
        .spawn(move || -> Result<()> {
            let default_workers = std::thread::available_parallelism()
                .map(|count| count.get())
                .unwrap_or(2);
            let workers = env_limit("CISCOPILOT_WORKERS", default_workers);

            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(workers)
                .thread_name("ciscopilot-worker")
                .enable_all()
                .build()
                .context("Cannot create Tokio runtime")?;

            println!("[+] Async runtime started with {} worker threads", workers);

            let result = runtime.block_on(run_backend(
                backend_ui.clone(),
                shutdown_rx,
                mode == Mode::Once,
            ));
            if let Err(error) = &result {
                backend_ui.update_dashboard(|data| {
                    data.error = Some(format!("Backend error: {:#}", error));
                });
            }

            runtime.shutdown_timeout(Duration::from_secs(3));
            result
        })
        .expect("Cannot start backend thread");

    if mode != Mode::Gui {
        let result = backend
            .join()
            .unwrap_or_else(|_| Err(anyhow!("Backend thread panicked")));
        if let Err(error) = result {
            eprintln!("[BACKEND ERROR] {:#}", error);
            std::process::exit(1);
        }
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("CiscoPilot - Network Automation")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([1000.0, 650.0]),
        ..Default::default()
    };

    let result = eframe::run_native(
        "CiscoPilot",
        options,
        Box::new(move |cc| Ok(Box::new(gui::CiscoPilotApp::new(cc, ui)))),
    );

    let _ = shutdown_tx.send(true);

    // Give the backend a bounded opportunity to save state and stop.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !backend.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if backend.is_finished() {
        match backend.join() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => eprintln!("[BACKEND ERROR] {:#}", error),
            Err(_) => eprintln!("[BACKEND ERROR] Backend thread panicked"),
        }
    }

    result
}
