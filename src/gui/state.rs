use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crate::topology::models::NetworkTopology;
use crate::topology::recursive::DiscoveryProgress;

#[derive(Default)]
pub struct UiNotifications {
    revision: AtomicU64,
    context: RwLock<Option<eframe::egui::Context>>,
}

impl UiNotifications {
    pub fn attach(&self, context: eframe::egui::Context) {
        *self.context.write().unwrap_or_else(|e| e.into_inner()) = Some(context);
    }

    pub fn notify(&self) {
        self.revision.fetch_add(1, Ordering::Release);
        if let Some(context) = self
            .context
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            context.request_repaint();
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
}

pub type SharedTopology = Arc<RwLock<Option<Arc<NetworkTopology>>>>;
pub type SharedDiscoveryProgress = Arc<RwLock<Option<Arc<DiscoveryProgress>>>>;

#[derive(Clone, Default)]
pub struct SharedUi {
    pub topology: SharedTopology,
    pub progress: SharedDiscoveryProgress,
    pub notifications: Arc<UiNotifications>,
    pub dashboard: Arc<RwLock<Arc<DashboardData>>>,
    pub controls: Arc<Controls>,
    pub management: Arc<crate::management::Management>,
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    pub host: String,
    pub username: String,
    pub port: u16,
    pub device_type: String,
}

#[derive(Clone, Debug)]
pub struct CommandInfo {
    pub name: String,
    pub command: String,
}

#[derive(Clone, Debug, Default)]
pub struct DeviceMonitor {
    pub checked_at: Option<String>,
    pub last_success: Option<String>,
    pub online: Option<bool>,
    pub saved: bool,
    pub error: Option<String>,
    pub health: Option<Arc<crate::analyzer::health::HealthReport>>,
    pub output: Arc<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DashboardData {
    pub devices: Vec<DeviceInfo>,
    pub commands: Vec<CommandInfo>,
    pub monitors: std::collections::BTreeMap<String, DeviceMonitor>,
    pub events: Arc<Vec<crate::monitor::events::MonitorEvent>>,
    pub last_cycle: Option<String>,
    pub cycles: usize,
    pub duration_ms: u64,
    pub running: bool,
    pub discovering: bool,
    pub interval_seconds: u64,
    pub error: Option<String>,
    pub discovery_error: Option<String>,
    pub history: Vec<CycleHistory>,
}

#[derive(Default)]
pub struct Controls {
    pub monitor_now: tokio::sync::Notify,
    pub discover_now: tokio::sync::Notify,
    pub paused: std::sync::atomic::AtomicBool,
    pub settings_changed: tokio::sync::Notify,
}

#[derive(Clone, Debug)]
pub struct CycleHistory {
    pub timestamp: String,
    pub online: usize,
    pub offline: usize,
    pub duration_ms: u64,
}

impl SharedUi {
    pub fn update_dashboard(&self, update: impl FnOnce(&mut DashboardData)) {
        {
            let mut dashboard = self
                .dashboard
                .write()
                .unwrap_or_else(|error| error.into_inner());
            update(Arc::make_mut(&mut dashboard));
        }
        self.notifications.notify();
    }
}

impl DashboardData {
    /// Prefer the latest monitoring result, falling back to topology discovery.
    pub fn device_status(&self, name: &str, topology: Option<&NetworkTopology>) -> Option<bool> {
        if let Some(monitor) = self.monitors.get(name) {
            if let Some(online) = monitor.online {
                return Some(online);
            }
        }
        let node = topology?.nodes.iter().find(|node| node.name == name)?;
        if node.reachable {
            Some(true)
        } else if self.discovering {
            None
        } else {
            Some(false)
        }
    }
}
