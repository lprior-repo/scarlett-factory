use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use scarlett_core::contracts::provider_registry::{Registry, render, types};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
const GENERATIONS_DIR: &str = ".provider-registry-generations";
const CURRENT_LINK: &str = ".provider-registry-current";

fn unique_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{seq}", std::process::id())
}

fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn sync_tree_dirs(path: &Path) -> io::Result<()> {
    const MAX_TREE_DEPTH: usize = 64;
    const MAX_TREE_ENTRIES: usize = 10_000;
    let mut stack = vec![(path.to_path_buf(), 0_usize)];
    let mut visited = 0_usize;
    let mut dirs: Vec<PathBuf> = Vec::new();
    while let Some((current, depth)) = stack.pop() {
        visited += 1;
        if visited > MAX_TREE_ENTRIES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "registry staging tree exceeds the entry limit",
            ));
        }
        dirs.push(current.clone());
        for entry in fs::read_dir(&current)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                if depth >= MAX_TREE_DEPTH {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "registry staging tree exceeds the depth limit",
                    ));
                }
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    for dir in dirs.into_iter().rev() {
        sync_dir(&dir)?;
    }
    Ok(())
}

async fn write_synced(path: &Path, content: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut file = OpenOptions::new().create_new(true).write(true).open(path)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()
}

/// Resolve the current pointer once to an immutable generation. Older root
/// files are used only before the generation store has ever been created.
pub fn resolve_generation(root: &Path) -> io::Result<PathBuf> {
    let generations = root.join(GENERATIONS_DIR);
    let current = root.join(CURRENT_LINK);
    match fs::symlink_metadata(&current) {
        Ok(_) => fs::canonicalize(current),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match fs::symlink_metadata(&generations) {
                Ok(_) => Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "registry generation store exists without a current generation",
                )),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(root.to_path_buf()),
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

fn relative_to_root<'a>(root: &Path, file: &'a Path) -> io::Result<&'a Path> {
    file.strip_prefix(root)
        .ok()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "registry artifacts must be files under the publication root",
            )
        })
}

pub async fn write_registry_files(
    json_path: &Path,
    types_path: &Path,
    registry: &Registry,
    include_models_key: bool,
) -> io::Result<()> {
    let root = json_path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "registry JSON path has no parent",
        )
    })?;
    let json_relative = relative_to_root(root, json_path)?.to_path_buf();
    let types_relative = relative_to_root(root, types_path)?.to_path_buf();
    tokio::fs::create_dir_all(root).await?;

    let generations = root.join(GENERATIONS_DIR);
    tokio::fs::create_dir_all(&generations).await?;
    let id = unique_id();
    let staging = generations.join(format!(".{id}.staging"));
    let generation = generations.join(&id);
    tokio::fs::create_dir(&staging).await?;

    let result = async {
        write_synced(
            &staging.join(json_relative),
            &render::registry_json(registry, include_models_key),
        )
        .await?;
        write_synced(
            &staging.join(types_relative),
            &types::types_content(&registry.models),
        )
        .await?;

        let cap_dir = staging.join("capabilities");
        for file in render::capability_files(&registry.capabilities) {
            let (name, body) =
                file.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            write_synced(&cap_dir.join(name), &body).await?;
        }
        sync_tree_dirs(&staging)?;
        tokio::fs::rename(&staging, &generation).await?;
        sync_dir(&generations)?;

        let next = root.join(format!(".{CURRENT_LINK}.{id}.tmp"));
        #[cfg(unix)]
        std::os::unix::fs::symlink(&generation, &next)?;
        #[cfg(not(unix))]
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "atomic registry generation pointers require symlink support",
        ));
        tokio::fs::rename(&next, root.join(CURRENT_LINK)).await?;
        sync_dir(root)?;
        Ok(())
    }
    .await;

    if result.is_err() {
        let _ = tokio::fs::remove_dir_all(&staging).await;
        // Retain any renamed, unpublished generation. Generations are immutable
        // and intentionally not reclaimed while readers may still hold paths.
    }
    result
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use serde_json::Map;

    use super::{resolve_generation, write_registry_files};
    use scarlett_core::contracts::provider_registry::Registry;

    type TestResult = Result<(), Box<dyn Error>>;

    fn empty_registry() -> Registry {
        Registry {
            providers: Map::new(),
            models: Map::new(),
            capabilities: Default::default(),
        }
    }

    #[tokio::test]
    async fn failed_staging_does_not_switch_current() -> TestResult {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let json = root.join("provider-registry.json");
        let types = root.join("provider-types.generated.d.ts");
        write_registry_files(&json, &types, &empty_registry(), true).await?;
        let before = resolve_generation(root)?;
        let current = root.join(".provider-registry-current");
        let before_link = std::fs::read_link(&current)?;

        // Prevent creation of the next generation before the pointer can move.
        use std::os::unix::fs::PermissionsExt;
        let generations = root.join(".provider-registry-generations");
        std::fs::set_permissions(&generations, std::fs::Permissions::from_mode(0o500))?;
        let refused = write_registry_files(&json, &types, &empty_registry(), true).await;
        std::fs::set_permissions(&generations, std::fs::Permissions::from_mode(0o700))?;
        assert!(refused.is_err());
        assert_eq!(std::fs::read_link(current)?, before_link);
        assert_eq!(resolve_generation(root)?, before);
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_pointer_flips_resolve_complete_immutable_generations() -> TestResult {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let json = root.join("provider-registry.json");
        let types = root.join("provider-types.generated.d.ts");
        for marker in ["first", "second"] {
            let mut providers = Map::new();
            providers.insert(marker.to_owned(), serde_json::json!({"models": [marker]}));
            let registry = Registry {
                providers,
                models: Map::new(),
                capabilities: Default::default(),
            };
            write_registry_files(&json, &types, &registry, true).await?;
        }

        let root = root.to_path_buf();
        let writer_root = root.clone();
        let writer = tokio::spawn(async move {
            let json = writer_root.join("provider-registry.json");
            let types = writer_root.join("provider-types.generated.d.ts");
            for n in 0..16 {
                let marker = format!("generation-{n}");
                let mut providers = Map::new();
                providers.insert(marker.clone(), serde_json::json!({"models": [marker]}));
                let registry = Registry {
                    providers,
                    models: Map::new(),
                    capabilities: Default::default(),
                };
                write_registry_files(&json, &types, &registry, true).await?;
            }
            Ok::<(), std::io::Error>(())
        });
        for _ in 0..64 {
            let generation = resolve_generation(&root)?;
            let json: serde_json::Value =
                serde_json::from_slice(&std::fs::read(generation.join("provider-registry.json"))?)?;
            let providers = json["providers"].as_object().ok_or("providers object")?;
            let (id, provider) = providers.iter().next().ok_or("provider entry")?;
            assert_eq!(provider["models"][0], id.as_str());
            assert!(generation.join("provider-types.generated.d.ts").is_file());
        }
        writer.await??;
        Ok(())
    }
}
