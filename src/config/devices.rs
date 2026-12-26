use anyhow::Result;
use serde::Deserialize;
use std::fs;

#[derive(Debug, Deserialize, Clone)]
pub struct Device {
    pub name: String,
    pub host: String,
    pub username: String,
    pub password: String,
    pub port: u16,
    pub device_type: String,
}

#[derive(Debug, Deserialize)]
pub struct DeviceConfig {
    pub devices: Vec<Device>,
}

pub fn load_devices(path: &str) -> Result<DeviceConfig> {
    let content = fs::read_to_string(path)?;

    let config: DeviceConfig =
        serde_json::from_str(&content)?;

    Ok(config)
}
