use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use anyhow::Result;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio::task::JoinSet;

use crate::config::devices::Device;
use crate::network::ssh::{CommandOutput, execute_commands};

pub type BatchResult = (String, Result<String, String>);

pub fn env_limit(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(value) => match value.parse::<usize>() {
            Ok(parsed) if parsed > 0 && parsed <= 1024 => parsed,
            _ => {
                eprintln!("[CONFIG] Invalid {} value; using {}", name, default);
                default
            }
        },
        Err(_) => default,
    }
}

static CONNECTIONS: OnceLock<Semaphore> = OnceLock::new();

pub fn connection_limit(device_count: usize) -> usize {
    // By default, scan all configured devices together.
    env_limit("CISCOPILOT_MAX_CONNECTIONS", device_count.max(1))
}

pub fn configure_connections(device_count: usize) {
    let limit = connection_limit(device_count).min(Semaphore::MAX_PERMITS);
    if CONNECTIONS.set(Semaphore::new(limit)).is_ok() {
        *CONNECTION_CAPACITY
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = limit;
    }
}

static CONNECTION_CAPACITY: Mutex<usize> = Mutex::new(0);

/// Increase the default connection capacity when devices are added.
pub fn expand_connections(device_count: usize) {
    if std::env::var_os("CISCOPILOT_MAX_CONNECTIONS").is_some() {
        return;
    }
    let mut capacity = CONNECTION_CAPACITY
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if *capacity == 0 {
        *capacity = connections().available_permits();
    }
    if device_count > *capacity {
        connections().add_permits(device_count - *capacity);
        *capacity = device_count;
    }
}

fn connections() -> &'static Semaphore {
    CONNECTIONS.get_or_init(|| Semaphore::new(connection_limit(10)))
}

static DEVICE_LOCKS: LazyLock<Mutex<HashMap<(String, u16), Arc<AsyncMutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Share a global connection limit across discovery and monitoring.
/// Serialize sessions to the same device to avoid exhausting router VTY lines.
pub async fn execute_device<F>(
    device: &Device,
    commands: &[String],
    tolerate_later_errors: bool,
    on_command: F,
) -> Result<CommandOutput>
where
    F: FnMut(usize, &Result<String, String>) + Send,
{
    let device_lock = {
        let mut locks = DEVICE_LOCKS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        locks
            .entry((device.host.clone(), device.port))
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    };

    let _device_guard = device_lock.lock().await;
    let _permit = connections().acquire().await?;

    execute_commands(device, commands, tolerate_later_errors, on_command).await
}

pub async fn execute_batch(
    devices: Vec<Device>,
    commands: Vec<String>,
    max_workers: usize,
) -> Result<Vec<BatchResult>> {
    let commands = Arc::new(commands);
    let mut pending: VecDeque<_> = devices.into_iter().enumerate().collect();
    let mut tasks = JoinSet::new();
    let mut indexed_devices = HashMap::new();
    let mut results = Vec::new();
    let limit = max_workers.max(1);

    loop {
        while tasks.len() < limit {
            let Some((index, device)) = pending.pop_front() else {
                break;
            };

            let commands = Arc::clone(&commands);
            let name = device.name.clone();

            let handle = tasks.spawn(async move {
                let result = execute_device(&device, &commands, false, |_, _| {})
                    .await
                    .map(|output| output.report)
                    .map_err(|error| format!("{:#}", error));

                (index, (device.name, result))
            });

            indexed_devices.insert(handle.id(), (index, name));
        }

        let Some(joined) = tasks.join_next_with_id().await else {
            break;
        };

        let (index, item) = match joined {
            Ok((id, result)) => {
                indexed_devices.remove(&id);
                result
            }
            Err(error) => {
                let (index, name) = indexed_devices
                    .remove(&error.id())
                    .unwrap_or((usize::MAX, "Unknown Device".to_string()));
                (index, (name, Err(format!("Device task failed: {}", error))))
            }
        };

        results.push((index, item));
    }

    // Preserve inventory order for deterministic monitoring and logs.
    results.sort_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, item)| item).collect())
}
