use anyhow::{Context, Result};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Run filesystem and CPU-intensive work outside the async runtime workers.
pub async fn blocking<T, F>(operation: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .context("Background worker failed")?
}

/// Write a complete file and atomically replace the previous version.
pub fn write_atomic(path: &str, data: impl AsRef<[u8]>) -> Result<()> {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temporary = format!("{}.{}.{}.tmp", path, std::process::id(), counter);

    let result = std::fs::write(&temporary, data).and_then(|_| std::fs::rename(&temporary, path));

    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }

    result.with_context(|| format!("Cannot write file: {}", path))
}

pub async fn save_json<T>(path: impl Into<String>, data: T) -> Result<()>
where
    T: serde::Serialize + Send + 'static,
{
    let path = path.into();
    blocking(move || {
        let json = serde_json::to_vec_pretty(&data)?;
        write_atomic(&path, json)
    })
    .await
}
