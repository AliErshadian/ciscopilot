
use std::sync::{Arc, RwLock};

use crate::topology::models::NetworkTopology;
use crate::topology::recursive::DiscoveryProgress;

pub type SharedTopology =
    Arc<RwLock<Option<NetworkTopology>>>;

pub type SharedDiscoveryProgress =
    Arc<RwLock<Option<DiscoveryProgress>>>;

pub fn create_shared_topology() -> SharedTopology {
    Arc::new(RwLock::new(None))
}

pub fn create_shared_discovery_progress() -> SharedDiscoveryProgress {
    Arc::new(RwLock::new(None))
}
