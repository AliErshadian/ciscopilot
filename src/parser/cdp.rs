use crate::topology::models::CdpNeighbor;

pub fn parse_cdp_neighbors(output: &str) -> Vec<CdpNeighbor> {
    let mut neighbors = Vec::new();
    let mut current: Option<CdpNeighbor> = None;

    for line in output.lines() {
        let line = line.trim();

        if let Some(value) = line.strip_prefix("Device ID:") {
            if let Some(neighbor) = current.take() {
                neighbors.push(neighbor);
            }

            current = Some(CdpNeighbor {
                device_id: value.trim().to_string(),
                ip_address: None,
                platform: None,
                capabilities: None,
                local_interface: String::new(),
                remote_interface: String::new(),
                holdtime: None,
                software_version: None,
                duplex: None,
            });
        }

        let Some(neighbor) = current.as_mut() else {
            continue;
        };

        if line.starts_with("IP address:") {
            neighbor.ip_address = Some(
                line.split_once(':').unwrap().1.trim().to_string()
            );
        }

        if line.starts_with("Platform:") {
            let value = line.strip_prefix("Platform:").unwrap().trim();

            let mut parts = value.splitn(2, "Capabilities:");

            neighbor.platform = parts.next().map(|v| {
                v.trim()
                    .trim_end_matches(',')
                    .to_string()
            });

            if let Some(capabilities) = parts.next() {
                neighbor.capabilities = Some(capabilities.trim().to_string());
            }
        }

        if line.starts_with("Interface:") {
            if let Some((local, remote)) = line.split_once("Port ID (outgoing port):") {
                neighbor.local_interface = local
                    .strip_prefix("Interface:")
                    .unwrap_or(local)
                    .trim()
                    .trim_end_matches(',')
                    .to_string();

                neighbor.remote_interface = remote.trim().to_string();
            }
        }

        if line.starts_with("Holdtime") {
            neighbor.holdtime = line
                .split_once(':')
                .and_then(|(_, value)| {
                    value.trim()
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.parse::<u32>().ok())
                });
        }

        if line.starts_with("Cisco IOS Software") {
            neighbor.software_version = Some(line.to_string());
        }

        if line.starts_with("Duplex:") {
            neighbor.duplex = Some(
                line.split_once(':').unwrap().1.trim().to_string()
            );
        }
    }

    if let Some(neighbor) = current {
        neighbors.push(neighbor);
    }

    neighbors
}
