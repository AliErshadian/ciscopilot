
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorEvent {
    pub timestamp: String,
    pub device_name: String,
    pub interface_name: String,
    pub event_type: String,
    pub previous_state: String,
    pub current_state: String,
}

pub fn append_events(
    path: &str,
    new_events: &[MonitorEvent],
) -> Result<()> {
    if new_events.is_empty() {
        return Ok(());
    }

    let mut events: Vec<MonitorEvent> = if Path::new(path).exists() {
        let content = fs::read_to_string(path)
            .context("Failed to read monitor events")?;

        serde_json::from_str(&content)
            .context("Invalid monitor events JSON")?
    } else {
        Vec::new()
    };

    events.extend_from_slice(new_events);

    let json = serde_json::to_string_pretty(&events)?;

    fs::write(path, json)
        .context("Failed to save monitor events")?;

    Ok(())
}
