//! Atomic file replacement and the registry file set (registry-generator-DZqo-E_s.js:39-62 and :185-220).

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use mastra_contracts::provider_registry_port::{Registry, render, types};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// `atomicWriteFile`: writes a sibling temp file, then renames it over `path`. The temp file is removed on failure.
/// The temp name is unique per process, time and call, as in the original.
pub async fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".{}.{nanos}.{seq}.tmp", std::process::id()));
    let temp = std::path::PathBuf::from(temp);
    let result = match tokio::fs::write(&temp, content).await {
        Ok(()) => tokio::fs::rename(&temp, path).await,
        Err(error) => Err(error),
    };
    if result.is_err() {
        let _ = tokio::fs::remove_file(&temp).await;
    }
    result
}

/// `writeRegistryFiles`: the registry JSON, the types file, and a freshly rebuilt `capabilities/` directory beside the JSON.
/// The directory is removed on every call, so a provider that left the registry loses its capability file.
pub async fn write_registry_files(
    json_path: &Path,
    types_path: &Path,
    registry: &Registry,
    include_models_key: bool,
) -> std::io::Result<()> {
    for path in [json_path, types_path] {
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
    }
    atomic_write(
        json_path,
        &render::registry_json(registry, include_models_key),
    )
    .await?;
    atomic_write(types_path, &types::types_content(&registry.models)).await?;
    let cap_dir = json_path.with_file_name("capabilities");
    match tokio::fs::remove_dir_all(&cap_dir).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let files = render::capability_files(&registry.capabilities);
    if !files.is_empty() {
        tokio::fs::create_dir_all(&cap_dir).await?;
        for file in files {
            let (name, body) =
                file.map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
            atomic_write(&cap_dir.join(name), &body).await?;
        }
    }
    Ok(())
}
