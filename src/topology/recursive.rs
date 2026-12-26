
use std::collections::{HashMap, HashSet};

use anyhow::{anyhow, Result};
use chrono::Utc;
use tokio::sync::mpsc::UnboundedSender;

use crate::config::devices::Device;
use crate::network::batch::execute_batch_streaming;
use crate::parser::cdp::parse_cdp_neighbors;
use crate::parser::dhcp::parse_dhcp_bindings;

use crate::topology::models::{
    DhcpClientNode,
    NetworkTopology,
    TopologyLink,
    TopologyNode,
};

const MAX_WORKERS: usize = 10;

#[derive(Debug, Clone)]
pub struct DiscoveryProgress {
    pub message: String,
    pub device_name: Option<String>,
    pub scanned_devices: usize,
    pub known_devices: usize,
    pub topology: NetworkTopology,
    pub finished: bool,
}

fn send_progress(
    sender: &Option<UnboundedSender<DiscoveryProgress>>,
    message: String,
    device_name: Option<String>,
    scanned_devices: usize,
    known_devices: usize,
    topology: &NetworkTopology,
    finished: bool,
) {
    if let Some(sender) = sender {
        let _ = sender.send(DiscoveryProgress {
            message,
            device_name,
            scanned_devices,
            known_devices,
            topology: topology.clone(),
            finished,
        });
    }
}

fn find_inventory_device<'a>(
    inventory: &'a HashMap<String, Device>,
    neighbor_ip: &str,
    neighbor_id: &str,
) -> Option<&'a Device> {

    if let Some(device) = inventory.get(neighbor_ip) {
        return Some(device);
    }

    let short_name = neighbor_id
        .split('.')
        .next()
        .unwrap_or(neighbor_id)
        .to_lowercase();

    inventory.values().find(|device| {
        device.name.to_lowercase() == short_name
    })
}

fn is_duplicate_link(
    links: &[TopologyLink],
    link: &TopologyLink,
) -> bool {

    links.iter().any(|existing| {
        (
            existing.local_device == link.local_device
                && existing.local_interface == link.local_interface
                && existing.remote_device == link.remote_device
                && existing.remote_interface == link.remote_interface
        ) || (
            existing.local_device == link.remote_device
                && existing.local_interface == link.remote_interface
                && existing.remote_device == link.local_device
                && existing.remote_interface == link.local_interface
        )
    })
}

pub async fn discover_network(
    devices: Vec<Device>,
    root_device: &str,
    max_depth: usize,
) -> Result<NetworkTopology> {

    discover_network_with_progress(
        devices,
        root_device,
        max_depth,
        None,
    ).await
}

pub async fn discover_network_with_progress(
    devices: Vec<Device>,
    root_device: &str,
    max_depth: usize,
    progress_sender: Option<UnboundedSender<DiscoveryProgress>>,
) -> Result<NetworkTopology> {

    let inventory: HashMap<String, Device> = devices
        .into_iter()
        .map(|device| (device.host.clone(), device))
        .collect();

    let known_devices = inventory.len();

    let root = inventory
        .values()
        .find(|device| device.name == root_device)
        .cloned()
        .ok_or_else(|| anyhow!("Root device not found in inventory"))?;

        let mut topology = NetworkTopology {
            root_device: root_device.to_string(),
            generated_at: Utc::now().to_rfc3339(),
            nodes: Vec::new(),
            links: Vec::new(),
            unknown_neighbors: Vec::new(),
            dhcp_clients: Vec::new(),
        };

    let mut scheduled: HashSet<String> = HashSet::new();

    let mut current_level = vec![root.clone()];

    scheduled.insert(root.host.clone());

    let mut scanned_devices = 0usize;

    send_progress(
        &progress_sender,
        "Starting network discovery".to_string(),
        Some(root.name.clone()),
        scanned_devices,
        known_devices,
        &topology,
        false,
    );

    for depth in 0..=max_depth {

        if current_level.is_empty() {
            break;
        }

        println!("\n[DISCOVERY] Level {}", depth);

        for device in &current_level {

            if !topology.nodes.iter().any(|node| {
                node.ip_address == device.host
            }) {
                topology.nodes.push(TopologyNode {
                    name: device.name.clone(),
                    ip_address: device.host.clone(),
                    depth,
                    reachable: false,
                });
            }
        }

        send_progress(
            &progress_sender,
            format!(
                "Scanning level {} ({} devices)",
                depth,
                current_level.len()
            ),
            None,
            scanned_devices,
            known_devices,
            &topology,
            false,
        );

        let commands = vec![
            "show cdp neighbors detail".to_string()
        ];

        // Create a channel for individual SSH results.
        let (batch_tx, mut batch_rx) =
            tokio::sync::mpsc::unbounded_channel();

        let batch_devices = current_level.clone();

        // Run the batch independently so we can receive
        // individual results while other SSH tasks continue.
        let batch_task = tokio::spawn(async move {
            execute_batch_streaming(
                batch_devices,
                commands,
                MAX_WORKERS,
                batch_tx,
            ).await
        });

        let mut next_level: Vec<Device> = Vec::new();

        // Process each router as soon as its SSH task finishes.
        while let Some((device_name, result)) = batch_rx.recv().await {

            let device = match current_level.iter().find(|device| {
                device.name == device_name
            }) {
                Some(device) => device,
                None => continue,
            };

            scanned_devices += 1;

            let output = match result {

                Ok(output) => {

                    println!(
                        "[SUCCESS] {} ({})",
                        device.name,
                        device.host
                    );

                    if let Some(node) = topology.nodes.iter_mut().find(|node| {
                        node.ip_address == device.host
                    }) {
                        node.reachable = true;
                    }

                    output
                }

                Err(error) => {

                    println!(
                        "[SSH ERROR] {}: {}",
                        device.name,
                        error
                    );

                    send_progress(
                        &progress_sender,
                        format!("SSH failed: {}", error),
                        Some(device.name.clone()),
                        scanned_devices,
                        known_devices,
                        &topology,
                        false,
                    );

                    continue;
                }
            };

            // Parse CDP immediately.
            let neighbors = parse_cdp_neighbors(&output);

            println!(
                "[CDP] {} -> {} neighbors",
                device.name,
                neighbors.len()
            );

            for neighbor in neighbors {

                let neighbor_ip = match neighbor.ip_address.clone() {
                    Some(ip) => ip,
                    None => continue,
                };

                let inventory_device = find_inventory_device(
                    &inventory,
                    &neighbor_ip,
                    &neighbor.device_id,
                );

                let remote_name = match inventory_device {
                    Some(found) => found.name.clone(),
                    None => neighbor.device_id.clone(),
                };

                let link = TopologyLink {
                    local_device: device.name.clone(),
                    local_interface: neighbor.local_interface.clone(),
                    remote_device: remote_name.clone(),
                    remote_interface: neighbor.remote_interface.clone(),
                    protocol: "CDP".to_string(),
                };

                if !is_duplicate_link(&topology.links, &link) {
                    topology.links.push(link);
                }

                match inventory_device {

                    Some(next_device) => {

                        if depth < max_depth
                            && scheduled.insert(next_device.host.clone())
                        {
                            println!(
                                "[QUEUED] {} ({})",
                                next_device.name,
                                next_device.host
                            );

                            next_level.push(next_device.clone());
                        }
                    }

                    None => {

                        if !topology.unknown_neighbors.contains(&neighbor_ip) {
                            topology.unknown_neighbors.push(neighbor_ip);
                        }
                    }
                }
            }

            // Publish updated topology immediately.
            send_progress(
                &progress_sender,
                format!("Completed {}", device.name),
                Some(device.name.clone()),
                scanned_devices,
                known_devices,
                &topology,
                false,
            );
        }

            // Ensure the CDP batch task completed successfully.
            match batch_task.await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => return Err(error),
                Err(error) => {
                    return Err(anyhow!("CDP discovery batch task failed: {}", error));
                }
            }
    
            // -------------------------------------------------
            // DHCP CLIENT DISCOVERY
            // -------------------------------------------------
    
            println!("\n[DHCP] Scanning DHCP bindings...");
    
            let dhcp_commands = vec![
                "show ip dhcp binding".to_string()
            ];
    
            let (dhcp_tx, mut dhcp_rx) =
                tokio::sync::mpsc::unbounded_channel();
    
            let dhcp_devices = current_level.clone();
    
            let dhcp_task = tokio::spawn(async move {
                execute_batch_streaming(
                    dhcp_devices,
                    dhcp_commands,
                    MAX_WORKERS,
                    dhcp_tx,
                ).await
            });
    
            while let Some((device_name, result)) = dhcp_rx.recv().await {
                let device = match current_level.iter().find(|device| {
                    device.name == device_name
                }) {
                    Some(device) => device,
                    None => continue,
                };
    
                let output = match result {
                    Ok(output) => output,
                    Err(error) => {
                        println!(
                            "[DHCP ERROR] {}: {}",
                            device.name,
                            error
                        );
                        continue;
                    }
                };
    
                let clients = parse_dhcp_bindings(&output);
    
                println!(
                    "[DHCP] {} -> {} clients",
                    device.name,
                    clients.len()
                );
    
                for client in clients {
                    let duplicate = topology.dhcp_clients.iter().any(|existing| {
                        existing.dhcp_server == device.name
                            && existing.ip_address == client.ip_address
                            && existing.mac_address == client.mac_address
                    });
    
                    if duplicate {
                        continue;
                    }
    
                    topology.dhcp_clients.push(DhcpClientNode {
                        ip_address: client.ip_address,
                        mac_address: client.mac_address,
                        lease_expiration: client.lease_expiration,
                        client_type: client.client_type,
                        dhcp_server: device.name.clone(),
                    });
                }
    
                send_progress(
                    &progress_sender,
                    format!("DHCP scan completed: {}", device.name),
                    Some(device.name.clone()),
                    scanned_devices,
                    known_devices,
                    &topology,
                    false,
                );
            }
    
            match dhcp_task.await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    println!("[DHCP ERROR] Batch failed: {}", error);
                }
                Err(error) => {
                    println!("[DHCP ERROR] Task failed: {}", error);
                }
            }
    
            current_level = next_level;
    }

    topology.generated_at = Utc::now().to_rfc3339();

    send_progress(
        &progress_sender,
        "Network discovery completed".to_string(),
        None,
        scanned_devices,
        known_devices,
        &topology,
        true,
    );

    println!("\n[DISCOVERY] Completed");
    println!("Devices: {}", topology.nodes.len());
    println!("Links: {}", topology.links.len());
    println!("Unknown: {}", topology.unknown_neighbors.len());

    Ok(topology)
}
