use crate::parser::cdp::parse_cdp_neighbors;
use crate::topology::models::Topology;

pub fn discover_topology(
    local_device: &str,
    cdp_output: &str,
) -> Topology {
    let neighbors = parse_cdp_neighbors(cdp_output);

    Topology {
        local_device: local_device.to_string(),
        neighbors,
    }
}