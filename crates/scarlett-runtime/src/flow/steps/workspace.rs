use std::collections::HashSet;
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use scarlett_flow::graph::{Graph, ScopeId};
use sqlx::{Error, PgPool};
use uuid::Uuid;

use crate::flow::owner::ENGINE_VERSION;
use crate::flow::store::{
    machines,
    workspaces::{self, ScopeClaim},
};

const TTL_MS: i64 = 30_000;
const MARKER: &str = "scarlett-workspace";

#[derive(Clone, Copy, Default)]
pub struct Capabilities {
    pub model: bool,
    pub judge: bool,
}

impl Capabilities {
    fn queues(self) -> &'static [&'static str] {
        match (self.model, self.judge) {
            (false, false) => &["sandbox"],
            (true, false) => &["sandbox:model", "sandbox"],
            (false, true) => &["sandbox:judge", "sandbox"],
            (true, true) => &[
                "sandbox:model:judge",
                "sandbox:model",
                "sandbox:judge",
                "sandbox",
            ],
        }
    }
}

pub(crate) fn scope_queue(graph: &Graph, scope: ScopeId) -> Option<&'static str> {
    let mut needs_workspace = false;
    let mut required = Capabilities::default();
    for node in graph.nodes.iter().filter(|node| node.scope == scope) {
        needs_workspace |= super::requires_workspace(&node.kind);
        required.model |= node.kind == "model";
        required.judge |= node.kind == "judge";
    }
    needs_workspace.then(|| required.queues()[0])
}

pub struct Workspaces {
    pool: PgPool,
    machine: String,
    owner: String,
    root: PathBuf,
    source: Option<PathBuf>,
    capabilities: Capabilities,
}

impl Workspaces {
    pub async fn new(
        pool: PgPool,
        machine: String,
        owner: String,
        root: PathBuf,
        source: Option<PathBuf>,
    ) -> Result<Self, Error> {
        if machine.trim().is_empty()
            || machine.len() > 123
            || owner.trim().is_empty()
            || machine.chars().any(char::is_control)
        {
            return Err(Error::Protocol("invalid workspace identity".into()));
        }
        if !root.is_absolute()
            || root.parent().is_none()
            || root.components().any(|c| c == Component::ParentDir)
        {
            return Err(Error::Protocol("invalid workspace root".into()));
        }
        if let Some(path) = &source {
            if !path.is_absolute()
                || path.starts_with(&root)
                || root.starts_with(path)
                || path.canonicalize()? != *path
                || !path.is_dir()
            {
                return Err(Error::Protocol("invalid workspace source".into()));
            }
        }
        let mut namespace = String::from("machine-");
        for byte in machine.as_bytes() {
            use std::fmt::Write;
            write!(&mut namespace, "{byte:02x}")
                .map_err(|_| Error::Protocol("invalid workspace identity".into()))?;
        }
        let root = root.join(namespace);
        let mut current = PathBuf::new();
        for part in root.components() {
            current.push(part.as_os_str());
            match fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.is_dir() => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    match fs::DirBuilder::new().mode(0o700).create(&current) {
                        Err(error)
                            if error.kind() == io::ErrorKind::AlreadyExists
                                && fs::symlink_metadata(&current)?.is_dir() => {}
                        result => result?,
                    }
                }
                _ => return Err(Error::Protocol("invalid workspace directory".into())),
            }
        }
        if fs::metadata(&root)?.permissions().mode() & 0o077 != 0 || root.to_str().is_none() {
            return Err(Error::Protocol(
                "workspace namespace must be private".into(),
            ));
        }
        Ok(Self {
            pool,
            machine,
            owner,
            root,
            source,
            capabilities: Capabilities::default(),
        })
    }

    #[must_use]
    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    pub async fn heartbeat(&self) -> Result<(), Error> {
        if let Some(_guard) = lock(&self.root)? {
            if machines::heartbeat(&self.pool, &self.machine).await? {
                self.collect_orphans().await?;
            }
        }
        Ok(())
    }

    pub async fn tick(&self) -> Result<bool, Error> {
        let Some(guard) = lock(&self.root)? else {
            return Ok(false);
        };
        machines::heartbeat(&self.pool, &self.machine).await?;
        self.collect_orphans().await?;
        let Some(claim) = workspaces::claim_for(
            &self.pool,
            self.capabilities.queues(),
            &self.machine,
            &self.owner,
            TTL_MS,
            Some(ENGINE_VERSION),
        )
        .await?
        else {
            return Ok(false);
        };
        if !workspaces::current(&self.pool, &claim).await? {
            return Ok(false);
        }
        let path = self.root.join(format!(
            "{}-e{}-s{}-i{}",
            claim.run_id, claim.execution, claim.scope, claim.instance
        ));
        if claim.state == "releasing" {
            if claim.sandbox_ref.as_deref().map(Path::new) != Some(path.as_path()) {
                return Err(Error::Protocol(
                    "workspace release identity mismatch".into(),
                ));
            }
            if !remove(&path)? {
                return self.yield_claim(&claim).await;
            }
            return workspaces::complete(&self.pool, &claim, None).await;
        }
        let source = self.source.clone();
        let mut creation = tokio::task::spawn_blocking(move || {
            let result = create(&path, source.as_deref());
            (guard, path, result)
        });
        let mut renewed = true;
        let (_guard, path, result) = loop {
            tokio::select! {
                made = &mut creation => break made.map_err(|_| Error::Protocol("workspace creation interrupted".into()))?,
                _ = tokio::time::sleep(Duration::from_secs(10)) => {
                    if machines::heartbeat(&self.pool, &self.machine).await? || !workspaces::renew(&self.pool, &claim, TTL_MS).await? {
                        renewed = false;
                        break creation.await.map_err(|_| Error::Protocol("workspace creation interrupted".into()))?;
                    }
                }
            }
        };
        if !renewed {
            return Ok(false);
        }
        if result.is_err() {
            return self.yield_claim(&claim).await;
        }
        workspaces::complete(&self.pool, &claim, path.to_str()).await
    }

    async fn yield_claim(&self, claim: &ScopeClaim) -> Result<bool, Error> {
        sqlx::query(
            "UPDATE flow.scope SET claim_until = clock_timestamp()
             WHERE run_id=$1 AND execution=$2 AND scope=$3 AND instance=$4
               AND claim_no=$5 AND machine=$6 AND claimed_by=$7 AND state=$8
               AND claim_until > clock_timestamp()",
        )
        .bind(claim.run_id)
        .bind(claim.execution)
        .bind(claim.scope)
        .bind(claim.instance)
        .bind(claim.claim_no)
        .bind(&claim.machine)
        .bind(&claim.owner)
        .bind(&claim.state)
        .execute(&self.pool)
        .await?;
        Ok(false)
    }

    async fn collect_orphans(&self) -> Result<(), Error> {
        let mut paths = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let mut path = entry?.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some(MARKER) {
                path.set_extension("");
                if owned_name(&path) {
                    paths.push(path);
                }
            }
        }
        if paths.is_empty() {
            return Ok(());
        }
        let references: Vec<String> = sqlx::query_scalar(
            "SELECT sandbox_ref FROM flow.scope WHERE machine=$1 AND sandbox_ref IS NOT NULL
               AND state IN ('held','releasing')",
        )
        .bind(&self.machine)
        .fetch_all(&self.pool)
        .await?;
        let live: HashSet<_> = references.into_iter().map(PathBuf::from).collect();
        for path in paths {
            if !live.contains(&path) {
                remove(&path)?;
            }
        }
        Ok(())
    }
}

fn owned_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some((run, fields)) = name.rsplit_once("-e") else {
        return false;
    };
    let Some((execution, fields)) = fields.split_once("-s") else {
        return false;
    };
    let Some((scope, instance)) = fields.split_once("-i") else {
        return false;
    };
    run.len() == 36
        && Uuid::try_parse(run).is_ok()
        && [execution, scope, instance]
            .iter()
            .all(|field| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
}

fn lock(path: &Path) -> io::Result<Option<File>> {
    let file = File::from(openat2(
        CWD,
        path,
        OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?);
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn remove(path: &Path) -> io::Result<bool> {
    let marker = path.with_extension(MARKER);
    match fs::symlink_metadata(&marker) {
        Ok(metadata) if metadata.is_file() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(!path.try_exists()?),
        _ => return Err(io::Error::other("invalid workspace marker")),
    }
    match lock(path) {
        Ok(Some(_guard)) => fs::remove_dir_all(path)?,
        Ok(None) => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::remove_file(marker)?;
    Ok(true)
}

fn create(path: &Path, source: Option<&Path>) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    if let Err(error) = File::create_new(path.with_extension(MARKER)) {
        fs::remove_dir(path)?;
        return Err(error);
    }
    if let Some(source) = source {
        copy_tree(source, path, 0)?;
    }
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path, depth: usize) -> io::Result<()> {
    if depth > 128 || !fs::symlink_metadata(source)?.is_dir() {
        return Err(io::Error::other("invalid workspace source directory"));
    }
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let source = entry.path();
        let metadata = fs::symlink_metadata(&source)?;
        let target = destination.join(entry.file_name());
        if metadata.is_dir() {
            fs::DirBuilder::new().mode(0o700).create(&target)?;
            copy_tree(&source, &target, depth + 1)?;
        } else if metadata.is_file() {
            let mut input = File::from(openat2(
                CWD,
                &source,
                OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS,
            )?);
            if !input.metadata()?.is_file() {
                return Err(io::Error::other("invalid workspace file"));
            }
            let mut output = File::create_new(target)?;
            let mode = if metadata.permissions().mode() & 0o111 != 0 {
                0o700
            } else {
                0o600
            };
            output.set_permissions(fs::Permissions::from_mode(mode))?;
            io::copy(&mut input, &mut output)?;
        } else {
            return Err(io::Error::other("unsupported workspace source entry"));
        }
    }
    Ok(())
}
