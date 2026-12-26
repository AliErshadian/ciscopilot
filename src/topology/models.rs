
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpNeighbor {
    pub device_id: String,
    pub ip_address: Option<String>,
    pub platform: Option<String>,
    pub capabilities: Option<String>,
    pub local_interface: String,
    pub remote_interface: String,
    pub holdtime: Option<u32>,
    pub software_version: Option<String>,
    pub duplex: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Topology {
    pub local_device: String,
    pub neighbors: Vec<CdpNeighbor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopologyNode {
    pub name: String,
    pub ip_address: String,
    pub depth: usize,
    pub reachable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopologyLink {
    pub local_device: String,
    pub local_interface: String,
    pub remote_device: String,
    pub remote_interface: String,
    pub protocol: String,
}

// DHCP clients discovered from Cisco IOS DHCP bindings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DhcpClientNode {
    pub ip_address: String,
    pub mac_address: String,
    pub lease_expiration: String,
    pub client_type: String,
    pub dhcp_server: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkTopology {
    pub root_device: String,
    pub generated_at: String,
    pub nodes: Vec<TopologyNode>,
    pub links: Vec<TopologyLink>,
    pub unknown_neighbors: Vec<String>,

    // Default allows older topology JSON files to load.
    #[serde(default)]
    pub dhcp_clients: Vec<DhcpClientNode>,
}
