
mod config;
mod network;
mod parser;
mod analyzer;
mod monitor;
mod topology;
mod gui;

use anyhow::{Context, Result};
use chrono::Utc;
use std::fs;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use config::commands::{load_commands, Command};
use config::devices::{load_devices, Device};

use network::batch::execute_batch;

use parser::interfaces::parse_interfaces;

use analyzer::health::analyze_interfaces;

use monitor::events::{append_events, MonitorEvent};
use monitor::state::{
    load_state,
    save_state,
    update_device_state,
    MonitorState,
};

use topology::recursive::{
    discover_network_with_progress,
    DiscoveryProgress,
};

use gui::state::{
    SharedTopology,
    SharedDiscoveryProgress,
};

// --------------------------------------------------
// CONFIGURATION
// --------------------------------------------------

const MONITOR_INTERVAL: u64 = 30;
const MAX_WORKERS: usize = 5;
const MAX_DISCOVERY_DEPTH: usize = 5;

const DEVICES_FILE: &str = "devices.json";
const COMMANDS_FILE: &str = "commands.json";

const STATE_FILE: &str = "logs/monitor/state.json";
const EVENTS_FILE: &str = "logs/monitor/events.json";
const TOPOLOGY_FILE: &str = "logs/topology/network_topology.json";

// --------------------------------------------------
// FILE SYSTEM
// --------------------------------------------------

fn create_directories() -> Result<()> {
    let directories = [
        "logs",
        "logs/monitor",
        "logs/topology",
        "logs/health",
    ];

    for directory in directories {
        fs::create_dir_all(directory)
            .with_context(|| {
                format!("Cannot create directory: {}", directory)
            })?;
    }

    Ok(())
}

fn safe_filename(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric()
                || character == '-'
                || character == '_'
            {
                character
            } else {
                '_'
            }
        })
        .collect()
}

fn save_json<T: serde::Serialize>(
    path: &str,
    data: &T,
) -> Result<()> {
    let json = serde_json::to_string_pretty(data)?;

    fs::write(path, json)
        .with_context(|| {
            format!("Cannot write file: {}", path)
        })?;

    Ok(())
}

// --------------------------------------------------
// SHARED TOPOLOGY STATE
// --------------------------------------------------

fn update_shared_topology(
    shared_topology: &SharedTopology,
    topology: &topology::models::NetworkTopology,
) -> Result<()> {
    let mut shared = shared_topology
        .write()
        .map_err(|_| {
            anyhow::anyhow!("Topology lock poisoned")
        })?;

    *shared = Some(topology.clone());

    Ok(())
}
fn update_shared_progress(
    shared_progress: &SharedDiscoveryProgress,
    progress: &DiscoveryProgress,
) -> Result<()> {
    let mut shared = shared_progress
        .write()
        .map_err(|_| anyhow::anyhow!("Progress lock poisoned"))?;

    *shared = Some(progress.clone());

    Ok(())
}
// --------------------------------------------------
// TOPOLOGY DISCOVERY
// --------------------------------------------------

async fn run_topology_discovery(
    devices: Vec<Device>,
    root_device: &str,
    shared_topology: SharedTopology,
    shared_progress: SharedDiscoveryProgress,
) -> Result<()> {

    println!();
    println!("==============================================");
    println!("          NETWORK TOPOLOGY DISCOVERY");
    println!("==============================================");

    // Create progress channel.
    let (tx, mut rx) =
        tokio::sync::mpsc::unbounded_channel();

    let discovery_devices = devices.clone();
    let root_name = root_device.to_string();

    // Start discovery independently.
    let discovery_task = tokio::spawn(async move {
        discover_network_with_progress(
            discovery_devices,
            &root_name,
            MAX_DISCOVERY_DEPTH,
            Some(tx),
        ).await
    });

    // Receive updates while SSH connections are running.
    while let Some(progress) = rx.recv().await {

        println!(
            "[DISCOVERY] {} ({}/{})",
            progress.message,
            progress.scanned_devices,
            progress.known_devices
        );

        if let Some(device) = &progress.device_name {
            println!("[DEVICE] {}", device);
        }

        // Update shared topology immediately.
        update_shared_topology(
            &shared_topology,
            &progress.topology,
        )?;

        // Update shared progress.
        update_shared_progress(
            &shared_progress,
            &progress,
        )?;
    }

    // Wait for final discovery result.
    let topology = discovery_task
        .await
        .context("Discovery task failed")??;

    // Save final topology.
    save_json(TOPOLOGY_FILE, &topology)?;

    update_shared_topology(
        &shared_topology,
        &topology,
    )?;

    println!();
    println!("[TOPOLOGY] Discovery completed");
    println!("[TOPOLOGY] Root: {}", topology.root_device);
    println!("[TOPOLOGY] Nodes: {}", topology.nodes.len());
    println!("[TOPOLOGY] Links: {}", topology.links.len());

    println!(
        "[TOPOLOGY] Unknown neighbors: {}",
        topology.unknown_neighbors.len()
    );

    println!();
    println!("Discovered devices:");

    for node in &topology.nodes {
        println!(
            "  {} | {} | depth={} | reachable={}",
            node.name,
            node.ip_address,
            node.depth,
            node.reachable
        );
    }

    println!();
    println!("Discovered connections:");

    for link in &topology.links {
        println!(
            "  {} {} <--> {} {}",
            link.local_device,
            link.local_interface,
            link.remote_device,
            link.remote_interface
        );
    }

    println!();
    println!("[TOPOLOGY] Saved to {}", TOPOLOGY_FILE);

    Ok(())
}

// --------------------------------------------------
// MONITORING CYCLE
// --------------------------------------------------

async fn run_monitoring_cycle(
    devices: Vec<Device>,
    executable_commands: Vec<Command>,
    monitor_state: &mut MonitorState,
) -> Result<()> {
    let cycle_started = Utc::now();

    println!();
    println!("==============================================");
    println!("             MONITORING CYCLE");
    println!("==============================================");

    println!(
        "[MONITOR] Started at {}",
        cycle_started.to_rfc3339()
    );

    let commands: Vec<String> = executable_commands
        .iter()
        .map(|command| command.command.clone())
        .collect();

    if commands.is_empty() {
        println!("[MONITOR] No enabled commands found.");
        return Ok(());
    }

    let results = execute_batch(
        devices,
        commands,
        MAX_WORKERS,
    )
    .await;

    let mut cycle_events: Vec<MonitorEvent> = Vec::new();

    let mut successful_devices = 0usize;
    let mut failed_devices = 0usize;

    for (device_name, result) in results.into_iter().flatten() {
        let filename = safe_filename(&device_name);

        match result {
            Ok(output) => {
                successful_devices += 1;

                println!();
                println!("[SUCCESS] Device: {}", device_name);

                // Save raw output.
                let log_path = format!(
                    "logs/{}.log",
                    filename
                );

                if let Err(error) = fs::write(
                    &log_path,
                    &output,
                ) {
                    eprintln!(
                        "[ERROR] Cannot save log for {}: {}",
                        device_name,
                        error
                    );
                }

                // Parse interfaces.
                let interfaces = parse_interfaces(&output);

                println!(
                    "[INTERFACES] {} interfaces found on {}",
                    interfaces.len(),
                    device_name
                );

                for interface in &interfaces {
                    println!(
                        "  {} | {} | {} | {}",
                        interface.name,
                        interface.ip_address,
                        interface.status,
                        interface.protocol
                    );
                }

                // Health analysis.
                let health_report =
                    analyze_interfaces(&interfaces);

                println!();
                println!(
                    "[HEALTH] {} | UP: {} | DOWN: {} | NO IP: {}",
                    health_report.health_status,
                    health_report.up,
                    health_report.down,
                    health_report.no_ip
                );

                // Save health report.
                let health_path = format!(
                    "logs/health/{}_health.json",
                    filename
                );

                if let Err(error) = save_json(
                    &health_path,
                    &health_report,
                ) {
                    eprintln!(
                        "[ERROR] Cannot save health report for {}: {}",
                        device_name,
                        error
                    );
                }

                // Update interface state and detect events.
                let new_events = update_device_state(
                    monitor_state,
                    &device_name,
                    &interfaces,
                );

                if !new_events.is_empty() {
                    println!(
                        "[EVENTS] {} new events detected",
                        new_events.len()
                    );

                    for event in &new_events {
                        println!(
                            "  {} | {} | {} -> {}",
                            event.event_type,
                            event.interface_name,
                            event.previous_state,
                            event.current_state
                        );
                    }

                    cycle_events.extend(new_events);
                }
            }

            Err(error) => {
                failed_devices += 1;

                println!(
                    "[ERROR] Device {}: {}",
                    device_name,
                    error
                );

                let error_path = format!(
                    "logs/{}_error.log",
                    filename
                );

                if let Err(write_error) = fs::write(
                    &error_path,
                    &error,
                ) {
                    eprintln!(
                        "[ERROR] Cannot save error log: {}",
                        write_error
                    );
                }
            }
        }
    }

    // Save monitoring state.
    save_state(
        STATE_FILE,
        monitor_state,
    )
    .context("Failed to save monitoring state")?;

    // Append events.
    append_events(
        EVENTS_FILE,
        &cycle_events,
    )
    .context("Failed to save monitoring events")?;

    println!();
    println!("----------------------------------------------");
    println!("MONITORING SUMMARY");
    println!("----------------------------------------------");

    println!(
        "[SUMMARY] Successful devices: {}",
        successful_devices
    );

    println!(
        "[SUMMARY] Failed devices: {}",
        failed_devices
    );

    println!(
        "[SUMMARY] New events: {}",
        cycle_events.len()
    );

    println!(
        "[SUMMARY] Finished at {}",
        Utc::now().to_rfc3339()
    );

    println!("----------------------------------------------");

    Ok(())
}

// --------------------------------------------------
// BACKEND
// --------------------------------------------------

async fn run_backend(
    shared_topology: SharedTopology,
    shared_progress: SharedDiscoveryProgress,
) -> Result<()> {
    println!();
    println!("==============================================");
    println!("       CISCO PILOT - NETWORK AUTOMATION");
    println!("==============================================");

    // Create directories.
    create_directories()?;

    // Load devices.
    println!();
    println!("[+] Loading devices...");

    let device_config = load_devices(DEVICES_FILE)
        .context("Failed to load devices.json")?;

    let devices = device_config.devices;

    println!(
        "[+] {} devices loaded",
        devices.len()
    );

    // Load commands.
    println!();
    println!("[+] Loading commands...");

    let executable_commands = load_commands(COMMANDS_FILE)
        .context("Failed to load commands.json")?;

    println!(
        "[+] {} enabled commands loaded",
        executable_commands.len()
    );

    // Load monitoring state.
    println!();
    println!("[+] Loading monitoring state...");

    let mut monitor_state = load_state(STATE_FILE)
        .context("Failed to load monitoring state")?;

    println!("[+] Monitoring state loaded");

    // Initial topology discovery.
    println!();
    println!("[+] Starting initial topology discovery...");

    if let Err(error) = run_topology_discovery(
        devices.clone(),
        "RouterSSH",
        shared_topology.clone(),
        shared_progress.clone(),
    ).await {
        eprintln!(
            "[TOPOLOGY ERROR] {}",
            error
        );
    
        eprintln!(
            "[TOPOLOGY] Monitoring will continue."
        );
    }

    // Monitoring interval.
    let mut interval = tokio::time::interval(
        Duration::from_secs(MONITOR_INTERVAL)
    );

    // Skip the immediate first tick because monitoring
    // starts after initial topology discovery.
    interval.tick().await;

    println!();
    println!("[+] Monitoring service started");

    println!(
        "[+] Monitoring interval: {} seconds",
        MONITOR_INTERVAL
    );

    println!("[+] Backend is running");

    loop {
        tokio::select! {
            _ = interval.tick() => {
                if let Err(error) = run_monitoring_cycle(
                    devices.clone(),
                    executable_commands.clone(),
                    &mut monitor_state,
                ).await {
                    eprintln!(
                        "[MONITOR ERROR] {}",
                        error
                    );
                }
            }

            signal = tokio::signal::ctrl_c() => {
                match signal {
                    Ok(()) => {
                        println!();
                        println!("[+] Shutdown signal received");
                    }

                    Err(error) => {
                        eprintln!(
                            "[ERROR] Ctrl+C handler failed: {}",
                            error
                        );
                    }
                }

                break;
            }
        }
    }

    save_state(
        STATE_FILE,
        &monitor_state,
    )?;

    println!("[+] Monitoring state saved");
    println!("[+] Backend stopped");

    Ok(())
}

// --------------------------------------------------
// DESKTOP APPLICATION
// --------------------------------------------------

fn main() -> eframe::Result<()> {

    // Shared topology.
    let shared_topology: SharedTopology =
        Arc::new(RwLock::new(None));

    // Shared discovery progress.
    let shared_progress: SharedDiscoveryProgress =
        Arc::new(RwLock::new(None));

    let backend_topology = shared_topology.clone();
    let backend_progress = shared_progress.clone();

    // Start backend thread.
    std::thread::spawn(move || {

        let runtime =
            match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,

                Err(error) => {
                    eprintln!(
                        "[BACKEND ERROR] Cannot create Tokio runtime: {}",
                        error
                    );
                    return;
                }
            };

        if let Err(error) = runtime.block_on(
            run_backend(
                backend_topology,
                backend_progress,
            )
        ) {
            eprintln!(
                "[BACKEND ERROR] {}",
                error
            );
        }
    });

    // GUI configuration.
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("CiscoPilot - Network Automation")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([1000.0, 650.0]),

        ..Default::default()
    };

    // Launch GUI.
    eframe::run_native(
        "CiscoPilot",
        options,
        Box::new(move |cc| {
            Ok(Box::new(
                gui::CiscoPilotApp::new(
                    cc,
                    shared_topology,
                    shared_progress,
                )
            ))
        }),
    )
}