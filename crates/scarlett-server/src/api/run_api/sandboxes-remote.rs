use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use sandbox_driver::{FileKind as DriverFileKind, Filesystem, Sandbox, Services};

use super::run_api_sandboxes::{
    FileEntry, ListeningPort, PortError, PreviewResult, SandboxHandle, SandboxStatus,
};
use super::run_api_sandboxes_driver::{DriverProviders, RemoteProvider, RemoteRecord, map_status};
use super::run_api_sandboxes_production::{MAX_DEPTH, MAX_ENTRIES, MAX_FILE_BYTES, relative_path};
use crate::units::contract::ProjectScope;

pub(crate) struct RemoteSandbox {
    scope: ProjectScope,
    record: RemoteRecord,
    sandbox: Arc<dyn Sandbox>,
}

impl RemoteSandbox {
    pub(crate) async fn attach(
        drivers: &DriverProviders,
        scope: &ProjectScope,
        record: &RemoteRecord,
    ) -> Result<Self, PortError> {
        let sandbox = drivers.attach(scope, record).await?;
        Ok(Self {
            scope: scope.clone(),
            record: record.clone(),
            sandbox,
        })
    }

    fn path(&self, requested: &str) -> Result<String, PortError> {
        relative_path(Path::new(&self.record.working_directory), requested)
    }

    fn absolute_path(&self, relative: &str) -> String {
        if relative == "." {
            self.record.working_directory.clone()
        } else {
            format!(
                "{}/{relative}",
                self.record.working_directory.trim_end_matches('/')
            )
        }
    }

    fn filesystem(&self) -> Result<&dyn Filesystem, PortError> {
        Ok(self.sandbox.fs())
    }

    fn unsupported(&self, capability: &str) -> PortError {
        PortError::NotConnected(format!(
            "Sandbox provider '{}' does not support {capability}.",
            self.record.provider.as_str()
        ))
    }
}

fn provider_error() -> PortError {
    PortError::Provider("remote sandbox operation failed".to_string())
}

#[async_trait]
impl SandboxHandle for RemoteSandbox {
    async fn describe(&self) -> Result<SandboxStatus, PortError> {
        tokio::time::timeout(Duration::from_secs(30), self.sandbox.describe())
            .await
            .map_err(|_| provider_error())?
            .map_err(|_| provider_error())
            .and_then(map_status)
    }

    async fn reconnect(&self) -> Result<(), PortError> {
        self.describe().await.map(|_| ())
    }

    fn supports_preview(&self) -> bool {
        self.sandbox.preview_urls().is_some()
    }

    async fn preview_url(
        &self,
        port: u16,
        signed: bool,
        ttl: Duration,
    ) -> Result<PreviewResult, PortError> {
        let previews = self
            .sandbox
            .preview_urls()
            .ok_or_else(|| self.unsupported("preview URLs"))?;
        let preview = if signed {
            previews.signed_preview_url(port, ttl).await
        } else {
            return Err(self.unsupported("unsigned preview URLs"));
        }
        .map_err(|_| provider_error())?;
        if !preview.headers.is_empty() {
            return Err(self.unsupported("preview URLs requiring headers"));
        }
        Ok(PreviewResult {
            url: preview.url,
            token: None,
        })
    }

    fn provider_kind(&self) -> &str {
        self.record.provider.as_str()
    }

    fn supports_ssh(&self) -> bool {
        self.sandbox.ssh().is_some()
    }

    async fn ssh_access(&self, ttl: Duration) -> Result<String, PortError> {
        self.sandbox
            .ssh()
            .ok_or_else(|| self.unsupported("SSH access"))?
            .ssh_access(Some(ttl))
            .await
            .map(|access| access.command)
            .map_err(|_| provider_error())
    }

    fn supports_shell_command(&self) -> bool {
        self.sandbox.shell_command().is_some()
    }

    async fn shell_command(&self) -> Result<String, PortError> {
        self.sandbox
            .shell_command()
            .ok_or_else(|| self.unsupported("shell commands"))?
            .shell_command()
            .await
            .map_err(|_| provider_error())
    }

    fn supports_services(&self) -> bool {
        self.sandbox.services().is_some()
    }

    async fn listening_ports(&self) -> Result<Vec<ListeningPort>, PortError> {
        self.sandbox
            .services()
            .ok_or_else(|| self.unsupported("service discovery"))?
            .listening_ports()
            .await
            .map(|ports| {
                ports
                    .into_iter()
                    .map(|port| ListeningPort {
                        port: port.port,
                        address: port.address,
                        process: port.process,
                    })
                    .collect()
            })
            .map_err(|_| provider_error())
    }

    fn supports_vnc(&self) -> bool {
        self.sandbox.vnc().is_some()
    }

    async fn vnc_viewer_url(&self) -> Result<String, PortError> {
        let connection = self
            .sandbox
            .vnc()
            .ok_or_else(|| self.unsupported("VNC previews"))?
            .vnc_connection()
            .await
            .map_err(|_| provider_error())?;
        if connection.password.is_some() {
            return Err(self.unsupported("VNC connections requiring credentials"));
        }
        Ok(connection.url)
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
        let path = self.absolute_path(&self.path(requested_path)?);
        let entries = self
            .filesystem()?
            .list_dir(&path, depth)
            .await
            .map_err(|_| provider_error())?;
        if entries.len() > MAX_ENTRIES {
            return Err(PortError::Provider(
                "file listing limit exceeded".to_string(),
            ));
        }
        entries
            .into_iter()
            .map(|entry| {
                let is_dir = match entry.kind {
                    DriverFileKind::File | DriverFileKind::Symlink | DriverFileKind::Other => false,
                    DriverFileKind::Directory => true,
                    _ => return Err(PortError::PathEscape),
                };
                if entry.path.contains('\0')
                    || entry
                        .path
                        .split('/')
                        .any(|part| matches!(part, "" | "." | ".."))
                {
                    return Err(PortError::PathEscape);
                }
                Ok(FileEntry {
                    path: entry.path,
                    is_dir,
                    size: entry.size,
                })
            })
            .collect()
    }

    async fn download(&self, requested_path: &str) -> Result<Vec<u8>, PortError> {
        let relative = self.path(requested_path)?;
        if relative == "." {
            return Err(PortError::PathEscape);
        }
        let path = self.absolute_path(&relative);
        let fs = self.filesystem()?;
        let metadata = fs.metadata(&path).await.map_err(|_| provider_error())?;
        if metadata.kind != DriverFileKind::File {
            return Err(PortError::PathEscape);
        }
        if metadata.size > MAX_FILE_BYTES {
            return Err(PortError::Provider(
                "file exceeds the 10 MiB limit".to_string(),
            ));
        }
        let bytes = fs
            .read_range(&path, 0, Some(MAX_FILE_BYTES + 1))
            .await
            .map_err(|_| provider_error())?;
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
        let relative = self.path(requested_path)?;
        if relative == "." {
            return Err(PortError::PathEscape);
        }
        self.filesystem()?
            .write(&self.absolute_path(&relative), contents)
            .await
            .map_err(|_| provider_error())
    }
}

pub(crate) fn projection(record: &RemoteRecord) -> super::run_api_sandboxes::RunSandboxInstance {
    super::run_api_sandboxes::RunSandboxInstance {
        provider: record.provider.as_str().to_string(),
        image: record.image.clone(),
        snapshot: record.snapshot.clone(),
        runtime: super::run_api_sandboxes::SandboxRuntime {
            id: record.native_id.clone(),
            working_directory: record.working_directory.clone(),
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
    }
}

pub(crate) fn provider(value: &str) -> Option<RemoteProvider> {
    match value {
        "docker" => Some(RemoteProvider::Docker),
        "daytona" => Some(RemoteProvider::Daytona),
        _ => None,
    }
}
