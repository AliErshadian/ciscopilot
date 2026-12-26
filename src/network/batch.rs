
use std::sync::Arc;

use anyhow::Result;
use tokio::sync::{mpsc::UnboundedSender, Semaphore};
use tokio::task::JoinSet;

use crate::config::devices::Device;
use crate::network::ssh::connect_and_execute;

pub type BatchResult = (String, Result<String, String>);

// Existing API: collects all results.
pub async fn execute_batch(
    devices: Vec<Device>,
    commands: Vec<String>,
    max_workers: usize,
) -> Result<Vec<BatchResult>> {

    execute_batch_internal(
        devices,
        commands,
        max_workers,
        None,
    )
    .await
}

// New API: sends each result as soon as its SSH task completes.
pub async fn execute_batch_streaming(
    devices: Vec<Device>,
    commands: Vec<String>,
    max_workers: usize,
    sender: UnboundedSender<BatchResult>,
) -> Result<Vec<BatchResult>> {

    execute_batch_internal(
        devices,
        commands,
        max_workers,
        Some(sender),
    )
    .await
}

async fn execute_batch_internal(
    devices: Vec<Device>,
    commands: Vec<String>,
    max_workers: usize,
    sender: Option<UnboundedSender<BatchResult>>,
) -> Result<Vec<BatchResult>> {

    let semaphore = Arc::new(
        Semaphore::new(max_workers.max(1))
    );

    let mut tasks = JoinSet::new();

    // Launch SSH tasks.
    for device in devices {

        let semaphore = Arc::clone(&semaphore);
        let commands = commands.clone();

        tasks.spawn(async move {

            // Limit concurrent SSH connections.
            let _permit = semaphore
                .acquire_owned()
                .await
                .map_err(|e| e.to_string())?;

            let name = device.name.clone();

            // ssh2 is blocking, so run it outside Tokio workers.
            let result = tokio::task::spawn_blocking(
                move || {
                    connect_and_execute(&device, &commands)
                }
            )
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string());

            Ok::<BatchResult, String>((name, result))
        });
    }

    let mut results = Vec::new();

    // Collect results as tasks complete.
    while let Some(task_result) = tasks.join_next().await {

        let item: BatchResult = match task_result {

            Ok(Ok(result)) => result,

            Ok(Err(error)) => (
                "Unknown Device".to_string(),
                Err(error),
            ),

            Err(error) => (
                "Task Error".to_string(),
                Err(error.to_string()),
            ),
        };

        // Publish immediately to the receiver.
        if let Some(sender) = &sender {
            let _ = sender.send(item.clone());
        }

        // Also preserve the original collected result.
        results.push(item);
    }

    Ok(results)
}
