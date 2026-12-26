
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DhcpClient {
    pub ip_address: String,
    pub mac_address: String,
    pub lease_expiration: String,
    pub client_type: String,
}

pub fn parse_dhcp_bindings(output: &str) -> Vec<DhcpClient> {
    let mut clients = Vec::new();

    for line in output.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();

        if parts.len() < 3 {
            continue;
        }

        let ip = parts[0];

        let valid_ip = ip.split('.').count() == 4
            && ip.split('.').all(|octet| {
                octet.parse::<u8>().is_ok()
            });

        if !valid_ip {
            continue;
        }

        let mac = parts[1];

        if !mac.contains('.') && !mac.contains(':') {
            continue;
        }

        clients.push(DhcpClient {
            ip_address: ip.to_string(),
            mac_address: mac.to_string(),
            lease_expiration: parts[2].to_string(),
            client_type: parts
                .get(3)
                .unwrap_or(&"Unknown")
                .to_string(),
        });
    }

    clients
}
