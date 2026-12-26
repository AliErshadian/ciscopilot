use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Device {
    pub name: String,
    pub host: String,
    pub username: String,
    pub password: String,
    pub port: u16,
    pub device_type: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DeviceConfig {
    pub devices: Vec<Device>,
}

pub async fn load_devices(path: &str) -> Result<DeviceConfig> {
    let content = tokio::fs::read_to_string(path).await?;

    let config: DeviceConfig = serde_json::from_str(&content)?;

    Ok(config)
}
