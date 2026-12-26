use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorEvent {
    pub timestamp: String,
    pub device_name: String,
    pub interface_name: String,
    pub event_type: String,
    pub previous_state: String,
    pub current_state: String,
}

pub fn append_events_blocking(path: &str, new_events: Vec<MonitorEvent>) -> Result<()> {
    if new_events.is_empty() {
        return Ok(());
    }

    let mut events: Vec<MonitorEvent> = match std::fs::read_to_string(path) {
        Ok(content) => serde_json::from_str(&content).context("Invalid monitor events JSON")?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error).context("Failed to read monitor events"),
    };

    events.extend(new_events);
    let json = serde_json::to_vec_pretty(&events)?;
    crate::storage::write_atomic(path, json)
}
