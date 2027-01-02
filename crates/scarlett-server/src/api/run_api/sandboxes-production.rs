use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
use sqlx::{PgPool, Row};

use super::run_api::artifacts::ports::RunId;
use super::run_api_sandboxes::{
    FileEntry, InventoryError, InventoryLookupError, InventoryPort, PortError, ProviderError,
    ProviderPort, RunPort, RunProjection, RunSandboxInstance, SandboxHandle, SandboxInfo,
    SandboxKind, SandboxListMeta, SandboxListResponse, SandboxRuntime, SandboxState, SandboxStatus,
    SandboxWorkspaceOwnership,
};
use super::run_api_sandboxes_driver::DriverProviders;
use super::run_api_sandboxes_remote::RemoteSandbox;
use crate::units::contract::ProjectScope;

pub(crate) const MAX_DEPTH: usize = 32;
pub(crate) const MAX_ENTRIES: usize = 1024;
pub(crate) const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_INVENTORY: usize = 1024;
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const CONTAINED: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV)
    .union(ResolveFlags::NO_MAGICLINKS);
const WORKSPACE_ANCHOR: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_MAGICLINKS);

#[derive(Clone)]
pub struct DatabasePorts {
    pool: PgPool,
    drivers: DriverProviders,
}

impl DatabasePorts {
    pub fn new(pool: PgPool) -> Self {
        Self {
            drivers: DriverProviders::new(pool.clone()),
            pool,
        }
    }

    fn scope(scope: &ProjectScope) -> Result<scarlett_runtime::api_runs::Scope, PortError> {
        scarlett_runtime::api_runs::Scope::new(scope.org_id(), scope.project_id().to_string())
            .map_err(|_| PortError::RunNotFound)
    }

    async fn sandbox_ref(
        &self,
        scope: &ProjectScope,
        run_id: RunId,
    ) -> Result<Option<String>, PortError> {
        sqlx::query_scalar(
            "SELECT s.sandbox_ref FROM public.scarlett_api_runs m
             JOIN flow.run r ON r.run_id=m.run_id AND r.project_id=m.project_id
             JOIN flow.scope s ON s.run_id=r.run_id AND s.execution=r.execution
             WHERE m.org=$1 AND m.project_id=$2 AND m.run_id=$3
               AND s.state='held' AND s.sandbox_ref IS NOT NULL
             ORDER BY s.scope, s.instance DESC LIMIT 1",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(run_id.uuid())
        .fetch_optional(&self.pool)
        .await
        .map(|value| value.flatten())
        .map_err(|_| PortError::Provider("local sandbox query failed".to_string()))
    }
}

#[async_trait]
impl RunPort for DatabasePorts {
    async fn load_projection(
        &self,
        scope: &ProjectScope,
        run_id: RunId,
    ) -> Result<RunProjection, PortError> {
        let api_scope = Self::scope(scope)?;
        let run = scarlett_runtime::api_runs::get(&self.pool, &api_scope, run_id.uuid())
            .await
            .map_err(|error| match error {
                scarlett_runtime::api_runs::ApiRunError::NotFound => PortError::RunNotFound,
                _ => PortError::Provider("run projection query failed".to_string()),
            })?;
        if let Some(record) = self.drivers.active_record(scope, run_id.uuid()).await? {
            return Ok(RunProjection {
                sandbox: Some(super::run_api_sandboxes_remote::projection(&record)),
                archived: run.archived_at.is_some(),
            });
        }
        let reference = self.sandbox_ref(scope, run_id).await?;
        Ok(RunProjection {
            sandbox: reference.map(|working_directory| RunSandboxInstance {
                provider: "local".to_string(),
                image: None,
                snapshot: None,
                runtime: SandboxRuntime {
                    id: run_id.to_string(),
                    working_directory,
                    repo_cloned: None,
                    clone_origin_url: None,
                    clone_branch: None,
                    workspace_root: None,
                    repos_root: None,
                    primary_repo_path: None,
                    primary_repo_link: None,
                },
                ready_duration_ms: None,
                retained: None,
            }),
            archived: run.archived_at.is_some(),
        })
    }
}

#[async_trait]
impl ProviderPort for DatabasePorts {
    async fn attach(
        &self,
        scope: &ProjectScope,
        run_id: RunId,
        record: &RunSandboxInstance,
    ) -> Result<Arc<dyn SandboxHandle>, PortError> {
        if record.provider == "local" {
            return Ok(Arc::new(LocalSandbox::new(
                &record.runtime.working_directory,
            )?));
        }
        let provider = super::run_api_sandboxes_remote::provider(&record.provider)
            .ok_or_else(|| PortError::NotConnected("Sandbox provider is not connected.".into()))?;
        let remote = self
            .drivers
            .active_record(scope, run_id.uuid())
            .await?
            .filter(|remote| remote.provider == provider && remote.native_id == record.runtime.id)
            .ok_or(PortError::RunNotFound)?;
        Ok(Arc::new(
            RemoteSandbox::attach(&self.drivers, scope, &remote).await?,
        ))
    }
}

#[async_trait]
impl InventoryPort for DatabasePorts {
    async fn list_managed(&self, scope: &ProjectScope) -> Result<SandboxListResponse, PortError> {
        let (remote, remote_errors) = self.drivers.list_managed(scope).await;
        let mut seen = std::collections::BTreeSet::new();
        let mut data = Vec::new();
        for info in remote {
            if seen.insert(info.status.id.clone()) {
                data.push(info);
            }
        }
        let mut provider_errors = remote_errors;
        let mut after = None;
        loop {
            let rows = sqlx::query(
                "SELECT DISTINCT s.sandbox_ref FROM public.scarlett_api_runs m
                 JOIN flow.run r ON r.run_id=m.run_id AND r.project_id=m.project_id
                 JOIN flow.scope s ON s.run_id=r.run_id AND s.execution=r.execution
                 WHERE m.org=$1 AND m.project_id=$2
                   AND s.state='held' AND s.sandbox_ref IS NOT NULL
                   AND ($3::text IS NULL OR s.sandbox_ref>$3)
                 ORDER BY s.sandbox_ref LIMIT 1024",
            )
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .bind(after.as_deref())
            .fetch_all(&self.pool)
            .await;
            let rows = match rows {
                Ok(rows) => rows,
                Err(_) => {
                    provider_errors.push(provider_error("local sandbox query failed".into()));
                    break;
                }
            };
            let full = rows.len() == MAX_INVENTORY;
            for row in &rows {
                let Ok(path) = row.try_get::<String, _>("sandbox_ref") else {
                    provider_errors.push(provider_error("local sandbox row was invalid".into()));
                    continue;
                };
                let id = match local_native_id(&path) {
                    Ok(id) => id,
                    Err(_) => {
                        provider_errors
                            .push(provider_error("local sandbox row was invalid".into()));
                        continue;
                    }
                };
                match local_status(id, &path) {
                    Ok(status) => {
                        if seen.insert(status.id.clone()) {
                            data.push(SandboxInfo {
                                provider: "local".to_string(),
                                status,
                            });
                        }
                    }
                    Err(_) => provider_errors.push(provider_error(
                        "local sandbox status was unavailable".into(),
                    )),
                }
            }
            if !full {
                break;
            }
            let Some(row) = rows.last() else {
                break;
            };
            let Ok(path) = row.try_get::<String, _>("sandbox_ref") else {
                break;
            };
            if after.as_deref() == Some(path.as_str()) {
                break;
            }
            after = Some(path);
        }
        Ok(SandboxListResponse {
            data,
            meta: SandboxListMeta { provider_errors },
        })
    }

    async fn get_managed_by_native_id(
        &self,
        scope: &ProjectScope,
        native_id: &str,
    ) -> Result<SandboxInfo, InventoryError> {
        if native_id.is_empty() || native_id.len() > 4096 || native_id.contains('\0') {
            return Err(InventoryError::Lookup(InventoryLookupError::NotFound {
                id: native_id.to_string(),
            }));
        }
        let references = sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT ON (s.sandbox_ref) s.sandbox_ref FROM public.scarlett_api_runs m
             JOIN flow.run r ON r.run_id=m.run_id AND r.project_id=m.project_id
             JOIN flow.scope s ON s.run_id=r.run_id AND s.execution=r.execution
             WHERE m.org=$1 AND m.project_id=$2
               AND substring(s.sandbox_ref from '[^/]+$')=$3
               AND s.state='held'
             ORDER BY s.sandbox_ref, s.scope, s.instance DESC LIMIT 2",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(native_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| {
            InventoryError::Lookup(InventoryLookupError::ProviderUnavailable {
                id: native_id.to_string(),
                errors: vec![provider_error("local sandbox query failed".to_string())],
            })
        })?;
        let mut references = references.into_iter();
        let local = match references.next() {
            Some(path) => {
                if references.next().is_some() {
                    return Err(InventoryError::Lookup(InventoryLookupError::Conflict {
                        id: native_id.to_string(),
                        providers: vec!["local".to_string(), "local".to_string()],
                    }));
                }
                Some(SandboxInfo {
                    provider: "local".to_string(),
                    status: local_status(native_id, &path).map_err(InventoryError::Port)?,
                })
            }
            None => None,
        };
        let (remote, errors) = self.drivers.lookup_managed(scope, native_id).await;
        if !errors.is_empty() {
            return Err(InventoryError::Lookup(
                InventoryLookupError::ProviderUnavailable {
                    id: native_id.to_string(),
                    errors,
                },
            ));
        }
        if remote.len() > 1 {
            return Err(InventoryError::Lookup(InventoryLookupError::Conflict {
                id: native_id.to_string(),
                providers: remote.iter().map(|info| info.provider.clone()).collect(),
            }));
        }
        remote.into_iter().chain(local).next().ok_or_else(|| {
            InventoryError::Lookup(InventoryLookupError::NotFound {
                id: native_id.to_string(),
            })
        })
    }
}

fn provider_error(message: String) -> ProviderError {
    ProviderError {
        provider: "local".to_string(),
        message,
    }
}

fn inventory_failure(message: String) -> SandboxListResponse {
    SandboxListResponse {
        data: Vec::new(),
        meta: SandboxListMeta {
            provider_errors: vec![provider_error(message)],
        },
    }
}

fn local_native_id(path: &str) -> Result<&str, PortError> {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| PortError::Reconnect("local workspace is inaccessible".to_string()))
}

fn workspace_open_error(error: Errno) -> PortError {
    PortError::Reconnect(format!("local workspace is inaccessible: {error}"))
}

fn local_status(id: &str, path: &str) -> Result<SandboxStatus, PortError> {
    LocalSandbox::new(path)?
        .describe_sync()
        .map(|_| SandboxStatus {
            id: id.to_string(),
            state: SandboxState::Running,
            provider_state: "running".to_string(),
            name: None,
            error_reason: None,
            resources: None,
            sandbox_kind: Some(SandboxKind::Container),
            region: None,
            labels: std::collections::BTreeMap::new(),
            image: None,
            snapshot: None,
            network: None,
            workspace_ownership: Some(SandboxWorkspaceOwnership::Designated),
            web_url: None,
            created_at: None,
            updated_at: None,
        })
}

struct LocalSandbox {
    root: OwnedFd,
    path: PathBuf,
    id: String,
}

impl LocalSandbox {
    fn new(path: &str) -> Result<Self, PortError> {
        let path = PathBuf::from(path);
        if !path.is_absolute()
            || path
                .components()
                .any(|part| !matches!(part, Component::RootDir | Component::Normal(_)))
        {
            return Err(PortError::PathEscape);
        }
        let system_root = fs::open("/", DIRECTORY, Mode::empty())
            .map_err(workspace_open_error)?;
        let relative = path.strip_prefix("/").map_err(|_| PortError::PathEscape)?;
        let root = fs::openat2(&system_root, relative, DIRECTORY, Mode::empty(), WORKSPACE_ANCHOR)
            .map_err(workspace_open_error)?;
        let id = local_native_id(path.to_str().ok_or(PortError::PathEscape)?)?.to_string();
        Ok(Self { root, path, id })
    }

    fn describe_sync(&self) -> Result<(), PortError> {
        fs::fstat(&self.root)
            .map(|_| ())
            .map_err(|_| PortError::Reconnect("local workspace is inaccessible".to_string()))
    }

    fn unsupported(&self, capability: &str) -> PortError {
        PortError::NotConnected(format!(
            "Local sandbox provider does not support {capability}."
        ))
    }
}

pub(crate) fn relative_path(base: &Path, requested: &str) -> Result<String, PortError> {
    if requested.is_empty() || requested.len() > 4096 || requested.contains('\0') {
        return Err(PortError::PathEscape);
    }
    let path = Path::new(requested);
    let relative = if path.is_absolute() {
        path.strip_prefix(base).map_err(|_| PortError::PathEscape)?
    } else {
        path
    };
    let mut clean = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !clean.pop() {
                    return Err(PortError::PathEscape);
                }
            }
            Component::RootDir | Component::Prefix(_) => return Err(PortError::PathEscape),
        }
    }
    match clean.to_str() {
        Some("") | None => Ok(".".to_string()),
        Some(path) => Ok(path.to_string()),
    }
}

#[async_trait]
impl SandboxHandle for LocalSandbox {
    async fn describe(&self) -> Result<SandboxStatus, PortError> {
        self.describe_sync()?;
        Ok(SandboxStatus {
            id: self.id.clone(),
            state: SandboxState::Running,
            provider_state: "running".to_string(),
            name: None,
            error_reason: None,
            resources: None,
            sandbox_kind: Some(SandboxKind::Container),
            region: None,
            labels: std::collections::BTreeMap::new(),
            image: None,
            snapshot: None,
            network: None,
            workspace_ownership: Some(SandboxWorkspaceOwnership::Designated),
            web_url: None,
            created_at: None,
            updated_at: None,
        })
    }

    async fn reconnect(&self) -> Result<(), PortError> {
        self.describe_sync()
    }

    fn supports_preview(&self) -> bool {
        false
    }

    async fn preview_url(
        &self,
        _port: u16,
        _signed: bool,
        _ttl: Duration,
    ) -> Result<super::run_api_sandboxes::PreviewResult, PortError> {
        Err(self.unsupported("preview URLs"))
    }

    fn provider_kind(&self) -> &str {
        "local"
    }

    fn supports_ssh(&self) -> bool {
        false
    }

    async fn ssh_access(&self, _ttl: Duration) -> Result<String, PortError> {
        Err(self.unsupported("SSH access"))
    }

    fn supports_shell_command(&self) -> bool {
        false
    }

    async fn shell_command(&self) -> Result<String, PortError> {
        Err(self.unsupported("shell commands"))
    }

    fn supports_services(&self) -> bool {
        false
    }

    async fn listening_ports(
        &self,
    ) -> Result<Vec<super::run_api_sandboxes::ListeningPort>, PortError> {
        Err(self.unsupported("service discovery"))
    }

    fn supports_vnc(&self) -> bool {
        false
    }

    async fn vnc_viewer_url(&self) -> Result<String, PortError> {
        Err(self.unsupported("VNC previews"))
    }

    async fn list_dir(
        &self,
        requested_path: &str,
        depth: usize,
    ) -> Result<Vec<FileEntry>, PortError> {
        if depth == 0 || depth > MAX_DEPTH {
            return Err(PortError::Provider(
                "file listing depth is invalid".to_string(),
            ));
        }
        let relative = relative_path(&self.path, requested_path)?;
        let root = open_dir(&self.root, &relative)?;
        let mut entries = Vec::new();
        let mut pending = vec![(root, String::new(), 1usize)];
        while let Some((directory, parent, level)) = pending.pop() {
            for entry in Dir::read_from(&directory).map_err(fs_error)? {
                let entry = entry.map_err(fs_error)?;
                let leaf = entry.file_name();
                let name = leaf.to_str().map_err(|_| PortError::PathEscape)?;
                if matches!(name, "." | "..") {
                    continue;
                }
                if entries.len() >= MAX_ENTRIES {
                    return Err(PortError::Provider(
                        "file listing limit exceeded".to_string(),
                    ));
                }
                let stat = fs::statat(&directory, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(fs_error)?;
                let kind = FileType::from_raw_mode(stat.st_mode);
                let is_dir = kind == FileType::Directory;
                let is_file = kind == FileType::RegularFile;
                if !is_dir && !is_file {
                    continue;
                }
                let child = if parent.is_empty() {
                    name.to_string()
                } else {
                    format!("{parent}/{name}")
                };
                entries.push(FileEntry {
                    path: child.clone(),
                    is_dir,
                    size: is_file.then(|| stat.st_size.max(0) as u64),
                });
                if is_dir && level < depth {
                    if pending.len() >= MAX_ENTRIES {
                        return Err(PortError::Provider(
                            "file listing limit exceeded".to_string(),
                        ));
                    }
                    let child_directory = open_dir(&directory, name)?;
                    pending.push((child_directory, child, level + 1));
                }
            }
        }
        Ok(entries)
    }

    async fn download(&self, requested_path: &str) -> Result<Vec<u8>, PortError> {
        let relative = relative_path(&self.path, requested_path)?;
        let file = fs::openat2(
            &self.root,
            &relative,
            OFlags::RDONLY
                .union(OFlags::NONBLOCK)
                .union(OFlags::NOCTTY)
                .union(OFlags::CLOEXEC)
                .union(OFlags::NOFOLLOW),
            Mode::empty(),
            CONTAINED,
        )
        .map_err(fs_error)?;
        let stat = fs::fstat(&file).map_err(fs_error)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(PortError::PathEscape);
        }
        let size = u64::try_from(stat.st_size).map_err(|_| PortError::PathEscape)?;
        if size > MAX_FILE_BYTES {
            return Err(PortError::Provider(
                "file exceeds the 10 MiB limit".to_string(),
            ));
        }
        let mut bytes = Vec::with_capacity(size as usize);
        File::from(file)
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| PortError::Provider("local file operation failed".to_string()))?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(PortError::Provider(
                "file exceeds the 10 MiB limit".to_string(),
            ));
        }
        Ok(bytes)
    }

    async fn upload(&self, requested_path: &str, contents: &[u8]) -> Result<(), PortError> {
        if contents.len() as u64 > MAX_FILE_BYTES {
            return Err(PortError::Provider(
                "file exceeds the 10 MiB limit".to_string(),
            ));
        }
        let relative = relative_path(&self.path, requested_path)?;
        if relative == "." {
            return Err(PortError::PathEscape);
        }
        let (parent, name) = relative
            .rsplit_once('/')
            .map_or((".", relative.as_str()), |(parent, name)| (parent, name));
        let mut directory = open_dir(&self.root, ".")?;
        if parent != "." {
            for segment in parent.split('/') {
                create_dir(&directory, segment)?;
                directory = open_dir(&directory, segment)?;
            }
        }
        check_upload_target(&directory, name)?;
        let temporary = format!(".scarlett-sandbox-{}", uuid::Uuid::new_v4());
        let result = (|| {
            let mut file = File::from(
                fs::openat2(
                    &directory,
                    &temporary,
                    OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                    Mode::from_raw_mode(0o600),
                    CONTAINED,
                )
                .map_err(fs_error)?,
            );
            file.write_all(contents)
                .map_err(|_| PortError::Provider("local file operation failed".to_string()))?;
            file.sync_all()
                .map_err(|_| PortError::Provider("local file operation failed".to_string()))?;
            fs::renameat(&directory, &temporary, &directory, name).map_err(fs_error)
        })();
        if result.is_err() {
            let _ = fs::unlinkat(&directory, &temporary, rustix::fs::AtFlags::empty());
        }
        result
    }
}

fn check_upload_target(root: &OwnedFd, name: &str) -> Result<(), PortError> {
    match fs::statat(root, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => Ok(()),
        Ok(_) => Err(PortError::PathEscape),
        Err(Errno::NOENT) => Ok(()),
        Err(error) => Err(fs_error(error)),
    }
}

fn open_dir(root: &OwnedFd, path: &str) -> Result<OwnedFd, PortError> {
    fs::openat2(root, path, DIRECTORY, Mode::empty(), CONTAINED).map_err(fs_error)
}

fn create_dir(root: &OwnedFd, path: &str) -> Result<(), PortError> {
    match fs::mkdirat(root, path, Mode::from_raw_mode(0o700)) {
        Ok(()) | Err(Errno::EXIST) => Ok(()),
        Err(error) => Err(fs_error(error)),
    }
}

fn fs_error(error: Errno) -> PortError {
    match error {
        Errno::NOENT | Errno::NOTDIR => PortError::Reconnect("file not found".to_string()),
        Errno::LOOP | Errno::XDEV | Errno::PERM | Errno::ACCESS => PortError::PathEscape,
        _ => PortError::Provider("local file operation failed".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside_the_local_workspace() {
        let base = Path::new("/workspace/run");
        assert_eq!(
            relative_path(base, "src/main.rs").ok().as_deref(),
            Some("src/main.rs")
        );
        assert_eq!(
            relative_path(base, "./src/../main.rs").ok().as_deref(),
            Some("main.rs")
        );
        assert_eq!(
            relative_path(base, "/workspace/run/main.rs")
                .ok()
                .as_deref(),
            Some("main.rs")
        );
        assert!(relative_path(base, "../outside").is_err());
        assert!(relative_path(base, "/etc/passwd").is_err());
        assert!(relative_path(base, "foo/../../outside").is_err());
    }

    #[tokio::test]
    async fn local_files_round_trip_and_reject_symlinks() -> Result<(), Box<dyn std::error::Error>>
    {
        let directory = tempfile::tempdir()?;
        let workspace = directory.path().canonicalize()?;
        let system_root = fs::open("/", DIRECTORY, Mode::empty())?;
        fs::openat2(
            &system_root,
            workspace.strip_prefix("/")?,
            DIRECTORY,
            Mode::empty(),
            WORKSPACE_ANCHOR,
        )?;
        let sandbox = LocalSandbox::new(workspace.to_str().ok_or("path")?)?;
        sandbox.upload("nested/note.txt", b"hello").await?;
        assert_eq!(sandbox.download("nested/note.txt").await?, b"hello");
        let entries = sandbox.list_dir(".", 2).await?;
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == "nested" && entry.is_dir)
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == "nested/note.txt" && entry.size == Some(5))
        );
        let passwd = std::fs::read("/etc/passwd")?;
        std::os::unix::fs::symlink("/etc/passwd", directory.path().join("escape"))?;
        assert!(sandbox.download("escape").await.is_err());
        assert!(sandbox.list_dir("escape", 1).await.is_err());
        assert!(sandbox.upload("escape", b"replacement").await.is_err());
        assert_eq!(std::fs::read("/etc/passwd")?, passwd);
        assert!(sandbox.list_dir(".", MAX_DEPTH + 1).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn local_files_reject_fifos_and_allow_hardlinks() -> Result<(), Box<dyn std::error::Error>>
    {
        let directory = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let workspace = directory.path().canonicalize()?;
        let system_root = fs::open("/", DIRECTORY, Mode::empty())?;
        fs::openat2(
            &system_root,
            workspace.strip_prefix("/")?,
            DIRECTORY,
            Mode::empty(),
            WORKSPACE_ANCHOR,
        )?;
        let sandbox = LocalSandbox::new(workspace.to_str().ok_or("path")?)?;
        fs::mkfifoat(&sandbox.root, "fifo", Mode::from_raw_mode(0o600))?;
        assert!(sandbox.download("fifo").await.is_err());
        let external = outside.path().join("secret");
        std::fs::write(&external, b"outside")?;
        std::fs::hard_link(&external, directory.path().join("hardlink"))?;
        assert_eq!(sandbox.download("hardlink").await?, b"outside");
        let entries = sandbox.list_dir(".", 1).await?;
        assert!(entries.iter().any(|entry| entry.path == "hardlink"));
        Ok(())
    }

    #[test]
    fn local_workspace_open_failure_reports_os_error() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let missing = directory.path().join("missing");
        let error = match LocalSandbox::new(missing.to_str().ok_or("path")?) {
            Ok(_) => return Err("missing workspace opened successfully".into()),
            Err(error) => error,
        };
        match error {
            PortError::Reconnect(message) => {
                assert!(message.contains(&Errno::NOENT.to_string()), "{message}");
            }
            other => return Err(format!("unexpected error: {other:?}").into()),
        }
        Ok(())
    }

    #[test]
    fn local_workspace_root_rejects_symlinked_parents() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let link = directory.path().join("workspace");
        std::os::unix::fs::symlink(outside.path(), &link)?;
        let path = link.to_str().ok_or("path")?;
        assert!(LocalSandbox::new(path).is_err());
        Ok(())
    }
}
