use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use crate::live_sessions::org_seed::SessionOrgStore;
use crate::workspace::workdir::repository_directory_name;
use serde_json::{Map, Value};
use sqlx::PgPool;

use super::workspace_fs::{FsError, materializer_directory};
use super::workspace_registration::{
    PublishError, SnapshotPolicy, WorkspaceBinding, authorize, snapshot_supported,
};
use super::workspace_scope::WorkspaceScope;
use super::workspace_snapshot_disk::OwnedSnapshot;
use super::{LiveSession, SessionRegistry};

impl SessionRegistry {
    pub async fn check_materializer_root(&self, session_id: &str) -> Result<(), PublishError> {
        let root = self.sandboxes.root().to_owned();
        let session = session_id.to_owned();
        tokio::task::spawn_blocking(move || materializer_directory(&root, &session).map(drop))
            .await??;
        Ok(())
    }

    pub async fn materialize_checkout(
        self: &Arc<Self>,
        pool: &PgPool,
        integrations: &'static [&'static str],
        session_id: &str,
        binding: WorkspaceBinding,
        policy: SnapshotPolicy,
        build: impl FnOnce(&Path, &File) -> Result<(), String> + Send + 'static,
    ) -> Result<(), PublishError> {
        let session = self
            .get_session(session_id)
            .ok_or(PublishError::WrongScope)?;
        let registry = self.clone();
        let pool = pool.clone();
        let runtime = tokio::runtime::Handle::current();
        let permit = registry.admit_materializer(&pool)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let _gate = session
                .checkout_gate
                .try_lock()
                .map_err(|_| PublishError::Busy)?;
            let mut lease = runtime
                .block_on(authorize(
                    &pool,
                    integrations,
                    &WorkspaceScope::new(
                        binding.org_id.clone(),
                        binding.project_id,
                        binding.owner_id.clone(),
                    ),
                    session.id(),
                    &binding,
                ))?
                .ok_or(PublishError::WrongScope)?;
            let result =
                match runtime.block_on(snapshot_supported(&mut lease, session.id(), &binding)) {
                    Ok(true) => registry.build_snapshot(&session, binding, policy, build, || {
                        runtime.block_on(sqlx::query("SELECT 1").execute(&mut *lease))?;
                        Ok(())
                    }),
                    Ok(false) => Err(PublishError::Unsupported),
                    Err(error) => Err(error.into()),
                };
            let released = runtime.block_on(lease.rollback());
            result?;
            released?;
            Ok(())
        })
        .await?
    }

    fn build_snapshot(
        &self,
        session: &Arc<LiveSession>,
        binding: WorkspaceBinding,
        policy: SnapshotPolicy,
        build: impl FnOnce(&Path, &File) -> Result<(), String>,
        confirm_lease: impl FnOnce() -> Result<(), PublishError>,
    ) -> Result<(), PublishError> {
        if self.existing_checkout(&binding, session, policy)? {
            return Ok(());
        }
        bind_runtime(session, &binding)?;
        let parent = self.sandboxes.root();
        let basename = repository_directory_name(&binding.repository_slug);
        if basename.len() > 255 || basename.starts_with('.') {
            return Err(FsError::Unsafe.into());
        }
        let (snapshot, restored) = OwnedSnapshot::acquire(parent, session.id(), basename, policy)?;
        let result = if restored {
            confirm_lease()
        } else {
            build(&snapshot.target(), snapshot.session_lock())
                .map_err(PublishError::Materialization)
                .and_then(|()| confirm_lease())
                .and_then(|()| snapshot.mark_ready())
        };
        let mut owned = Some(snapshot);
        if let Err(error) = result.and_then(|()| self.install_owned(session, binding, &mut owned)) {
            if !restored
                && let Some(snapshot) = owned
                && let Err(cleanup) = snapshot.remove()
            {
                tracing::warn!(%cleanup, "Could not remove an unpublished session checkout");
            }
            return Err(error);
        }
        Ok(())
    }
}

fn bind_runtime(session: &LiveSession, binding: &WorkspaceBinding) -> Result<(), PublishError> {
    let org = session
        .read_org_state()
        .map_err(|_| PublishError::WrongScope)?;
    let project = binding.project_id.to_string();
    let link = binding.link_id.to_string();
    let keys = [
        ("factoryProjectId", project.as_str()),
        ("projectRepositoryId", link.as_str()),
    ];
    if session.owner_id() != binding.owner_id
        || org
            .factory_org_id
            .as_deref()
            .is_some_and(|org| org != binding.org_id)
        || session
            .project_id()
            .is_some_and(|current| current != project)
        || keys.iter().any(|(key, expected)| {
            session
                .state()
                .value(key)
                .is_some_and(|value| value.as_str() != Some(expected))
        })
    {
        return Err(PublishError::WrongScope);
    }
    session
        .seed_org(Some(&binding.org_id))
        .map_err(|_| PublishError::WrongScope)?;
    session.merge_state(Map::from_iter(
        keys.map(|(key, value)| (key.to_owned(), Value::from(value))),
    ));
    Ok(())
}
