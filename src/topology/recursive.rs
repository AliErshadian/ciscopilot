use std::collections::{HashMap, VecDeque};

use anyhow::Result;
use chrono::Utc;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinSet;

use crate::config::devices::Device;
use crate::network::batch::execute_device;
use crate::parser::cdp::parse_cdp_neighbors;
use crate::parser::dhcp::{DhcpClient, parse_dhcp_bindings};

use crate::topology::models::{
    CdpNeighbor, DhcpClientNode, NetworkTopology, TopologyLink, TopologyNode,
};

#[derive(Debug, Clone)]
pub struct DiscoveryProgress {
    pub message: String,
    pub device_name: Option<String>,
    pub scanned_devices: usize,
    pub known_devices: usize,
    pub topology: NetworkTopology,
    pub finished: bool,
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

    inventory
        .values()
        .find(|device| device.name.to_lowercase() == short_name)
}

fn is_duplicate_link(links: &[TopologyLink], link: &TopologyLink) -> bool {
    links.iter().any(|existing| {
        (existing.local_device == link.local_device
            && existing.local_interface == link.local_interface
            && existing.remote_device == link.remote_device
            && existing.remote_interface == link.remote_interface)
            || (existing.local_device == link.remote_device
                && existing.local_interface == link.remote_interface
                && existing.remote_device == link.local_device
                && existing.remote_interface == link.local_interface)
    })
}

#[allow(dead_code)]
pub async fn discover_network(
    devices: Vec<Device>,
    root_device: &str,
    max_depth: usize,
) -> Result<NetworkTopology> {
    discover_network_with_progress(devices, root_device, max_depth, None).await
}

pub struct InitialMonitoring {
    pub commands: Vec<String>,
    pub sender: tokio::sync::oneshot::Sender<Vec<crate::network::batch::BatchResult>>,
}

struct ScannedDevice {
    device: Device,
    neighbors: Result<Vec<CdpNeighbor>, String>,
    dhcp: Option<Result<Vec<DhcpClient>, String>>,
    monitoring: Result<String, String>,
}

async fn scan_device(device: Device, monitoring_commands: Arc<Vec<String>>) -> ScannedDevice {
    let mut commands = vec![
        "show cdp neighbors detail".to_string(),
        "show ip dhcp binding".to_string(),
    ];
    let mut monitoring_indices = Vec::new();

    for command in monitoring_commands.iter() {
        let position = match commands.iter().position(|existing| existing == command) {
            Some(position) => position,
            None => {
                commands.push(command.clone());
                commands.len() - 1
            }
        };
        monitoring_indices.push(position);
    }

    match execute_device(&device, &commands, true, |_, _| {}).await {
        Ok(output) => {
            let neighbors = match output.outputs.first() {
                Some(Ok(text)) => Ok(parse_cdp_neighbors(text)),
                Some(Err(error)) => Err(error.clone()),
                None => Err("No CDP output received".to_string()),
            };

            let dhcp = output.outputs.get(1).map(|result| {
                result
                    .as_ref()
                    .map(|text| parse_dhcp_bindings(text))
                    .map_err(Clone::clone)
            });

            let mut report = output.header.clone();
            let mut monitoring_error = None;

            for (command, position) in monitoring_commands.iter().zip(monitoring_indices) {
                match output.outputs.get(position) {
                    Some(Ok(text)) => {
                        report.push_str(&format!(
                            "\n$ {}\n{}\n{}\n",
                            command,
                            "-".repeat(70),
                            text
                        ));
                    }
                    Some(Err(error)) => {
                        monitoring_error = Some(error.clone());
                        break;
                    }
                    None => {
                        let error = output
                            .outputs
                            .iter()
                            .find_map(|result| result.as_ref().err().cloned())
                            .unwrap_or_else(|| format!("No output received for: {}", command));
                        monitoring_error = Some(error);
                        break;
                    }
                }
            }

            ScannedDevice {
                device,
                neighbors,
                dhcp,
                monitoring: match monitoring_error {
                    Some(error) => Err(error),
                    None => Ok(report),
                },
            }
        }
        Err(error) => {
            let error = format!("{:#}", error);
            ScannedDevice {
                device,
                neighbors: Err(error.clone()),
                dhcp: None,
                monitoring: Err(error),
            }
        }
    }
}

fn update_depths(topology: &mut NetworkTopology, adjacency: &HashMap<String, Vec<String>>) {
    let mut depths: HashMap<String, usize> = HashMap::new();
    let mut queue = VecDeque::new();
    depths.insert(topology.root_device.clone(), 0);
    queue.push_back(topology.root_device.clone());

    while let Some(current) = queue.pop_front() {
        let depth = depths[&current];
        if let Some(neighbors) = adjacency.get(&current) {
            for neighbor in neighbors {
                if !depths.contains_key(neighbor) {
                    depths.insert(neighbor.clone(), depth + 1);
                    queue.push_back(neighbor.clone());
                }
            }
        }
    }

    // Place disconnected inventory devices on a separate row.
    let disconnected_depth = depths.values().copied().max().unwrap_or(0) + 1;
    for node in &mut topology.nodes {
        node.depth = depths
            .get(&node.name)
            .copied()
            .unwrap_or(disconnected_depth);
    }
}

pub async fn discover_network_with_progress(
    devices: Vec<Device>,
    root_device: &str,
    _max_depth: usize,
    progress_sender: Option<UnboundedSender<DiscoveryProgress>>,
) -> Result<NetworkTopology> {
    discover_all_devices(devices, root_device, progress_sender, None).await
}

pub async fn discover_all_devices(
    devices: Vec<Device>,
    root_device: &str,
    progress_sender: Option<UnboundedSender<DiscoveryProgress>>,
    initial_monitoring: Option<InitialMonitoring>,
) -> Result<NetworkTopology> {
    let mut inventory: HashMap<String, Device> = HashMap::new();
    let mut unique_devices = Vec::new();

    for device in &devices {
        if !inventory.contains_key(&device.host) {
            inventory.insert(device.host.clone(), device.clone());
            unique_devices.push(device.clone());
        }
    }

    let root = unique_devices
        .iter()
        .find(|device| device.name == root_device)
        .or_else(|| unique_devices.first())
        .cloned();

    let Some(root) = root else {
        let topology = NetworkTopology {
            root_device: String::new(),
            generated_at: Utc::now().to_rfc3339(),
            nodes: Vec::new(),
            links: Vec::new(),
            unknown_neighbors: Vec::new(),
            dhcp_clients: Vec::new(),
        };
        if let Some(initial) = initial_monitoring {
            let _ = initial.sender.send(Vec::new());
        }
        if let Some(sender) = progress_sender {
            let _ = sender.send(DiscoveryProgress {
                message: "No devices configured".into(),
                device_name: None,
                scanned_devices: 0,
                known_devices: 0,
                topology: topology.clone(),
                finished: true,
            });
        }
        return Ok(topology);
    };

    let mut topology = NetworkTopology {
        root_device: root.name.clone(),
        generated_at: Utc::now().to_rfc3339(),
        nodes: unique_devices
            .iter()
            .map(|device| TopologyNode {
                name: device.name.clone(),
                ip_address: device.host.clone(),
                depth: if device.host == root.host { 0 } else { 1 },
                reachable: false,
            })
            .collect(),
        links: Vec::new(),
        unknown_neighbors: Vec::new(),
        dhcp_clients: Vec::new(),
    };

    let monitoring_commands = Arc::new(
        initial_monitoring
            .as_ref()
            .map(|initial| initial.commands.clone())
            .unwrap_or_default(),
    );

    let known_devices = unique_devices.len();
    let mut scanned_devices = 0usize;
    let mut adjacency: HashMap<String, Vec<String>> = HashMap::new();
    let mut monitoring_results: HashMap<String, Result<String, String>> = HashMap::new();

    let publish = |message: String,
                   device_name: Option<String>,
                   scanned_devices: usize,
                   topology: &NetworkTopology,
                   finished: bool| {
        if let Some(sender) = &progress_sender {
            let _ = sender.send(DiscoveryProgress {
                message,
                device_name,
                scanned_devices,
                known_devices,
                topology: topology.clone(),
                finished,
            });
        }
    };

    println!(
        "[DISCOVERY] Scanning all {} devices in parallel",
        known_devices
    );
    publish(
        format!("Scanning all {} devices in parallel", known_devices),
        None,
        0,
        &topology,
        false,
    );

    // Launch every configured device immediately, without waiting for neighbors.
    let mut tasks = JoinSet::new();
    let mut task_devices = HashMap::new();

    for device in unique_devices {
        let commands = Arc::clone(&monitoring_commands);
        let task_device = device.clone();
        let handle = tasks.spawn(async move { scan_device(task_device, commands).await });
        task_devices.insert(handle.id(), device);
    }

    while let Some(joined) = tasks.join_next_with_id().await {
        let scanned = match joined {
            Ok((id, scanned)) => {
                task_devices.remove(&id);
                scanned
            }
            Err(error) => {
                let Some(device) = task_devices.remove(&error.id()) else {
                    continue;
                };
                let message = format!("Discovery task failed: {}", error);
                ScannedDevice {
                    device,
                    neighbors: Err(message.clone()),
                    dhcp: None,
                    monitoring: Err(message),
                }
            }
        };

        let ScannedDevice {
            device,
            neighbors,
            dhcp,
            monitoring,
        } = scanned;

        scanned_devices += 1;
        monitoring_results.insert(device.host.clone(), monitoring);

        let message = match neighbors {
            Ok(neighbors) => {
                println!("[SUCCESS] {} ({})", device.name, device.host);
                println!("[CDP] {} -> {} neighbors", device.name, neighbors.len());

                if let Some(node) = topology
                    .nodes
                    .iter_mut()
                    .find(|node| node.ip_address == device.host)
                {
                    node.reachable = true;
                }

                for neighbor in neighbors {
                    let Some(neighbor_ip) = neighbor.ip_address else {
                        continue;
                    };

                    let found =
                        find_inventory_device(&inventory, &neighbor_ip, &neighbor.device_id);
                    let remote_name = found
                        .map(|found| found.name.clone())
                        .unwrap_or(neighbor.device_id);

                    let link = TopologyLink {
                        local_device: device.name.clone(),
                        local_interface: neighbor.local_interface,
                        remote_device: remote_name.clone(),
                        remote_interface: neighbor.remote_interface,
                        protocol: "CDP".to_string(),
                    };

                    if !is_duplicate_link(&topology.links, &link) {
                        topology.links.push(link);
                    }

                    if found.is_some() {
                        adjacency
                            .entry(device.name.clone())
                            .or_default()
                            .push(remote_name.clone());
                        adjacency
                            .entry(remote_name)
                            .or_default()
                            .push(device.name.clone());
                    } else if !topology.unknown_neighbors.contains(&neighbor_ip) {
                        topology.unknown_neighbors.push(neighbor_ip);
                    }
                }

                format!("Completed {}", device.name)
            }
            Err(error) => {
                println!("[SSH ERROR] {}: {}", device.name, error);
                format!("SSH failed: {}", error)
            }
        };

        match dhcp {
            Some(Ok(clients)) => {
                println!("[DHCP] {} -> {} clients", device.name, clients.len());
                for client in clients {
                    let duplicate = topology.dhcp_clients.iter().any(|existing| {
                        existing.dhcp_server == device.name
                            && existing.ip_address == client.ip_address
                            && existing.mac_address == client.mac_address
                    });
                    if !duplicate {
                        topology.dhcp_clients.push(DhcpClientNode {
                            ip_address: client.ip_address,
                            mac_address: client.mac_address,
                            lease_expiration: client.lease_expiration,
                            client_type: client.client_type,
                            dhcp_server: device.name.clone(),
                        });
                    }
                }
            }
            Some(Err(error)) => {
                println!("[DHCP ERROR] {}: {}", device.name, error);
            }
            None => {}
        }

        update_depths(&mut topology, &adjacency);
        publish(
            message,
            Some(device.name),
            scanned_devices,
            &topology,
            false,
        );
    }

    if let Some(initial) = initial_monitoring {
        let results = devices
            .iter()
            .map(|device| {
                let result = monitoring_results
                    .get(&device.host)
                    .cloned()
                    .unwrap_or_else(|| Err("No discovery result received".to_string()));
                (device.name.clone(), result)
            })
            .collect();
        let _ = initial.sender.send(results);
    }

    topology
        .nodes
        .sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.name.cmp(&b.name)));
    topology.links.sort_by(|a, b| {
        (
            &a.local_device,
            &a.local_interface,
            &a.remote_device,
            &a.remote_interface,
        )
            .cmp(&(
                &b.local_device,
                &b.local_interface,
                &b.remote_device,
                &b.remote_interface,
            ))
    });
    topology.generated_at = Utc::now().to_rfc3339();

    publish(
        "Network discovery completed".to_string(),
        None,
        scanned_devices,
        &topology,
        true,
    );

    println!("\n[DISCOVERY] Completed");
    println!("Devices: {}", topology.nodes.len());
    println!("Links: {}", topology.links.len());
    println!("Unknown: {}", topology.unknown_neighbors.len());

    Ok(topology)
}
