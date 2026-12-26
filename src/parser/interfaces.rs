use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Interface {
    pub name: String,
    pub ip_address: String,
    pub status: String,
    pub protocol: String,
}

pub fn parse_interfaces(output: &str) -> Vec<Interface> {
    let mut interfaces = Vec::new();
    let mut inside_table = false;

    for line in output.lines() {
        let line = line.trim();

        if line.is_empty() {
            continue;
        }

        // Detect Cisco interface table header
        if line.contains("Interface")
            && line.contains("IP-Address")
            && line.contains("Protocol")
        {
            inside_table = true;
            continue;
        }

        if !inside_table {
            continue;
        }

        let parts: Vec<&str> = line.split_whitespace().collect();

        // Expected columns:
        // Interface IP-Address OK? Method Status Protocol
        if parts.len() < 6 {
            continue;
        }

        if !matches!(parts[2], "YES" | "NO") {
            // A different command's output may have started.
            if !interfaces.is_empty() {
                break;
            }
            continue;
        }

        let interface = Interface {
            name: parts[0].to_string(),
            ip_address: parts[1].to_string(),
            status: parts[4..parts.len() - 1].join(" "),
            protocol: parts[parts.len() - 1].to_string(),
        };

        interfaces.push(interface);
    }

    interfaces
}

pub fn print_interfaces(interfaces: &[Interface]) {
    println!();
    println!("================ INTERFACE STATUS ================");
    println!(
        "{:<25} {:<18} {:<25} {:<12}",
        "INTERFACE",
        "IP ADDRESS",
        "STATUS",
        "PROTOCOL"
    );

    println!("{}", "-".repeat(82));

    for interface in interfaces {
        println!(
            "{:<25} {:<18} {:<25} {:<12}",
            interface.name,
            interface.ip_address,
            interface.status,
            interface.protocol
        );
    }

    println!("{}", "-".repeat(82));
    println!("Total interfaces: {}", interfaces.len());
}
