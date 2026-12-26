
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::parser::interfaces::Interface;

use super::events::MonitorEvent;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterfaceSnapshot {
    pub ip_address: String,
    pub status: String,
    pub protocol: String,
}

impl InterfaceSnapshot {
    pub fn is_up(&self) -> bool {
        self.status.eq_ignore_ascii_case("up")
            && self.protocol.eq_ignore_ascii_case("up")
    }

    pub fn display_state(&self) -> String {
        format!("{} / {}", self.status, self.protocol)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MonitorState {
    pub devices: HashMap<
        String,
        HashMap<String, InterfaceSnapshot>
    >,
}

pub fn load_state(path: &str) -> Result<MonitorState> {
    if !Path::new(path).exists() {
        return Ok(MonitorState::default());
    }

    let content = fs::read_to_string(path)
        .context("Failed to read monitor state")?;

    let state: MonitorState = serde_json::from_str(&content)
        .context("Invalid monitor state JSON")?;

    Ok(state)
}

pub fn save_state(
    path: &str,
    state: &MonitorState,
) -> Result<()> {
    let json = serde_json::to_string_pretty(state)?;

    fs::write(path, json)
        .context("Failed to save monitor state")?;

    Ok(())
}

pub fn update_device_state(
    state: &mut MonitorState,
    device_name: &str,
    interfaces: &[Interface],
) -> Vec<MonitorEvent> {

    let mut events = Vec::new();

    let current: HashMap<String, InterfaceSnapshot> = interfaces
        .iter()
        .map(|interface| {
            (
                interface.name.clone(),
                InterfaceSnapshot {
                    ip_address: interface.ip_address.clone(),
                    status: interface.status.clone(),
                    protocol: interface.protocol.clone(),
                },
            )
        })
        .collect();

    // Compare with previous state
    if let Some(previous) = state.devices.get(device_name) {

        for (interface_name, current_interface) in &current {

            let Some(previous_interface) =
                previous.get(interface_name)
            else {
                continue;
            };

            let previous_up = previous_interface.is_up();
            let current_up = current_interface.is_up();

            // Detect UP / DOWN transitions
            if previous_up != current_up {

                let event_type = if current_up {
                    "INTERFACE_UP"
                } else {
                    "INTERFACE_DOWN"
                };

                events.push(MonitorEvent {
                    timestamp: Utc::now().to_rfc3339(),
                    device_name: device_name.to_string(),
                    interface_name: interface_name.clone(),
                    event_type: event_type.to_string(),
                    previous_state: previous_interface.display_state(),
                    current_state: current_interface.display_state(),
                });
            }

            // Detect IP changes
            if previous_interface.ip_address
                != current_interface.ip_address
            {
                events.push(MonitorEvent {
                    timestamp: Utc::now().to_rfc3339(),
                    device_name: device_name.to_string(),
                    interface_name: interface_name.clone(),
                    event_type: "IP_CHANGED".to_string(),
                    previous_state: previous_interface.ip_address.clone(),
                    current_state: current_interface.ip_address.clone(),
                });
            }
        }
    } else {
        println!(
            "[MONITOR] Initial baseline created for {}",
            device_name
        );
    }

    // Save the latest state
    state.devices.insert(
        device_name.to_string(),
        current,
    );

    events
}
