use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use scarlett_flow::graph::{Graph, ScopeId};
use sqlx::{Error, PgPool};
use uuid::Uuid;

use crate::api_runs::Scope as RunScope;
use crate::api_runs::capture;
use crate::api_runs::git_materializer::{self, PinnedProvenance};
use crate::flow::owner::ENGINE_VERSION;
use crate::flow::store::{
    machines,
    workspaces::{self, ScopeClaim},
};

const TTL_MS: i64 = 30_000;
const MARKER: &str = "scarlett-workspace";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CheckoutOutcome {
    Accepted,
    Rejected,
    Yield,
}

#[derive(Clone, Copy, Default)]
pub struct Capabilities {
    pub model: bool,
    pub judge: bool,
}

impl Capabilities {
    fn queues(self) -> &'static [&'static str] {
        let queues: &'static [&'static str] = match (self.model, self.judge) {
            (false, false) => &["sandbox"],
            (true, false) => &["sandbox:model", "sandbox"],
            (false, true) => &["sandbox:judge", "sandbox"],
            (true, true) => &[
                "sandbox:model:judge",
                "sandbox:model",
                "sandbox:judge",
                "sandbox",
            ],
        };
        assert!(queues.len() >= 1);
        assert!(queues.len() <= 4);
        queues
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
    assert!(required.queues().len() >= 1);
    assert!(required.queues().len() <= 4);
    needs_workspace
        .then_some(required.queues().first().copied())
        .flatten()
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
        assert!(!machine.is_empty());
        assert!(!owner.is_empty());
        validate_identity(&machine, &owner)?;
        validate_root(&root)?;
        if let Some(path) = &source {
            validate_source(path, &root)?;
        }
        let root = root.join(namespace_for(&machine)?);
        ensure_namespace(&root)?;
        assert!(root.is_absolute());
        assert!(root.components().count() <= 64);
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
        assert!(self.capabilities.model == capabilities.model);
        assert!(self.capabilities.judge == capabilities.judge);
        self
    }

    pub async fn heartbeat(&self) -> Result<(), Error> {
        assert!(!self.machine.is_empty());
        assert!(!self.owner.is_empty());
        if let Some(_guard) = lock(&self.root)? {
            if machines::heartbeat(&self.pool, &self.machine).await? {
                self.collect_orphans().await?;
            }
        }
        assert!(self.root.is_absolute());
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
        let path = self.claim_path(&claim);
        assert!(path.is_absolute());
        assert!(path.parent() == Some(self.root.as_path()));
        if claim.state == "releasing" {
            return self.handle_releasing(&claim, &path).await;
        }
        let pinned = capture::pinned_for_run(&self.pool, claim.run_id).await?;
        let Some((path, result)) = self
            .await_creation(guard, &claim, path, pinned.is_some())
            .await?
        else {
            return Ok(false);
        };
        if result.is_err() {
            return self.yield_claim(&claim).await;
        }
        if let Some((scope, pin)) = pinned {
            match self.await_checkout(&claim, &path, scope, pin).await? {
                CheckoutOutcome::Accepted => {}
                CheckoutOutcome::Rejected => {
                    return self.reject_workspace(&claim, &path).await;
                }
                CheckoutOutcome::Yield => return Ok(false),
            }
        }
        if capture::capture_base(&self.pool, claim.run_id, &path).await?
            == capture::BaseCaptureOutcome::PinnedCheckoutRejected
        {
            return self.reject_workspace(&claim, &path).await;
        }
        workspaces::complete(&self.pool, &claim, path.to_str()).await
    }

    fn claim_path(&self, claim: &ScopeClaim) -> PathBuf {
        assert!(!claim.machine.is_empty());
        assert!(!claim.owner.is_empty());
        let path = self.root.join(format!(
            "{}-e{}-s{}-i{}",
            claim.run_id, claim.execution, claim.scope, claim.instance
        ));
        assert!(path.is_absolute());
        assert!(path.parent() == Some(self.root.as_path()));
        path
    }

    async fn handle_releasing(&self, claim: &ScopeClaim, path: &Path) -> Result<bool, Error> {
        assert!(path.is_absolute());
        assert!(claim.state == "releasing");
        if claim.sandbox_ref.as_deref().map(Path::new) != Some(path) {
            return Err(Error::Protocol(
                "workspace release identity mismatch".into(),
            ));
        }
        if !capture::capture_final(&self.pool, claim.run_id, path).await? {
            return Ok(false);
        }
        if !remove(path)? {
            return self.yield_claim(claim).await;
        }
        workspaces::complete(&self.pool, claim, None).await
    }

    async fn reject_workspace(&self, claim: &ScopeClaim, path: &Path) -> Result<bool, Error> {
        assert!(path.is_absolute());
        assert!(claim.state == "acquiring");
        if !remove(path)? {
            return self.yield_claim(claim).await;
        }
        workspaces::complete(&self.pool, claim, None).await
    }

    async fn await_checkout(
        &self,
        claim: &ScopeClaim,
        path: &Path,
        scope: RunScope,
        pin: PinnedProvenance,
    ) -> Result<CheckoutOutcome, Error> {
        assert!(path.is_absolute());
        assert!(!claim.machine.is_empty());
        let pool = self.pool.clone();
        let path = path.to_owned();
        let task_pin = pin.clone();
        let task_path = path.clone();
        let mut checkout = crate::background::spawn(async move {
            git_materializer::checkout_pinned(&pool, &scope, &task_pin, &task_path).await
        });
        let mut renewed = true;
        let result = loop {
            tokio::select! {
                done = &mut checkout => break done.map_err(|_| Error::Protocol("pinned checkout interrupted".into()))?,
                _ = tokio::time::sleep(Duration::from_secs(10)) => {
                    if machines::heartbeat(&self.pool, &self.machine).await? || !workspaces::renew(&self.pool, claim, TTL_MS).await? {
                        renewed = false;
                        break checkout.await.map_err(|_| Error::Protocol("pinned checkout interrupted".into()))?;
                    }
                }
            }
        };
        if !renewed {
            remove(&path)?;
            return Ok(CheckoutOutcome::Yield);
        }
        match result {
            Ok(()) => Ok(CheckoutOutcome::Accepted),
            Err(error) => {
                capture::record_pinned_failure(&self.pool, claim.run_id, &pin, &error.to_string())
                    .await?;
                Ok(CheckoutOutcome::Rejected)
            }
        }
    }

    async fn await_creation(
        &self,
        guard: File,
        claim: &ScopeClaim,
        path: PathBuf,
        empty: bool,
    ) -> Result<Option<(PathBuf, io::Result<()>)>, Error> {
        assert!(path.is_absolute());
        assert!(!claim.machine.is_empty());
        let source = if empty { None } else { self.source.clone() };
        let mut creation = crate::background::spawn(async move {
            let (path, result) = tokio::task::spawn_blocking(move || {
                let result = create(&path, source.as_deref());
                (path, result)
            })
            .await
            .map_err(|_| Error::Protocol("workspace creation interrupted".into()))?;
            let result = if result.is_ok() && !empty {
                git_materializer::initialize_empty(&path)
                    .await
                    .map_err(|_| io::Error::other("workspace initialization failed"))
            } else {
                result
            };
            Ok::<_, Error>((guard, path, result))
        });
        let mut renewed = true;
        let (_guard, path, result) = loop {
            tokio::select! {
                made = &mut creation => break made.map_err(|_| Error::Protocol("workspace creation interrupted".into()))??,
                _ = tokio::time::sleep(Duration::from_secs(10)) => {
                    if machines::heartbeat(&self.pool, &self.machine).await? || !workspaces::renew(&self.pool, claim, TTL_MS).await? {
                        renewed = false;
                        break creation.await.map_err(|_| Error::Protocol("workspace creation interrupted".into()))??;
                    }
                }
            }
        };
        assert!(path.is_absolute());
        if renewed {
            Ok(Some((path, result)))
        } else {
            Ok(None)
        }
    }

    async fn yield_claim(&self, claim: &ScopeClaim) -> Result<bool, Error> {
        assert!(!claim.machine.is_empty());
        assert!(!claim.owner.is_empty());
        assert!(!claim.state.is_empty());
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
        assert!(!self.machine.is_empty());
        assert!(!self.owner.is_empty());
        assert!(self.root.is_absolute());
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
        let reference_count = references.len();
        let live: BTreeSet<_> = references.into_iter().map(PathBuf::from).collect();
        assert!(paths.len() >= 1);
        assert!(live.len() <= reference_count);
        for path in paths {
            if !live.contains(&path) {
                remove(&path)?;
            }
        }
        Ok(())
    }
}

fn validate_identity(machine: &str, owner: &str) -> Result<(), Error> {
    assert!(!machine.is_empty());
    assert!(!owner.is_empty());
    if machine.trim().is_empty()
        || machine.len() > 123
        || owner.trim().is_empty()
        || machine.chars().any(char::is_control)
    {
        return Err(Error::Protocol("invalid workspace identity".into()));
    }
    Ok(())
}

fn validate_root(root: &Path) -> Result<(), Error> {
    assert!(!root.as_os_str().is_empty());
    assert!(root.components().count() <= 64);
    if !root.is_absolute()
        || root.parent().is_none()
        || root.components().any(|c| c == Component::ParentDir)
    {
        return Err(Error::Protocol("invalid workspace root".into()));
    }
    Ok(())
}

fn validate_source(source: &Path, root: &Path) -> Result<(), Error> {
    assert!(source.is_absolute());
    assert!(root.is_absolute());
    if !source.is_absolute()
        || source.starts_with(root)
        || root.starts_with(source)
        || source.canonicalize()? != *source
        || !source.is_dir()
    {
        return Err(Error::Protocol("invalid workspace source".into()));
    }
    Ok(())
}

fn namespace_for(machine: &str) -> Result<String, Error> {
    assert!(!machine.is_empty());
    assert!(machine.len() <= 123);
    let mut namespace = String::from("machine-");
    for byte in machine.as_bytes() {
        use std::fmt::Write;
        write!(&mut namespace, "{byte:02x}")
            .map_err(|_| Error::Protocol("invalid workspace identity".into()))?;
    }
    assert!(namespace.len() >= 8);
    assert!(namespace.starts_with("machine-"));
    Ok(namespace)
}

fn ensure_namespace(root: &Path) -> Result<(), Error> {
    assert!(root.is_absolute());
    assert!(root.components().count() <= 64);
    let mut current = PathBuf::new();
    let mut count = 0usize;
    for part in root.components() {
        count = count
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("invalid workspace directory".into()))?;
        if count > 64 {
            return Err(Error::Protocol("invalid workspace directory".into()));
        }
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
    Ok(())
}

fn owned_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    assert!(!name.is_empty());
    assert!(name.len() >= 1);
    let Some((run, fields)) = name.rsplit_once("-e") else {
        return false;
    };
    assert!(!run.is_empty());
    assert!(!fields.is_empty());
    let Some((execution, fields)) = fields.split_once("-s") else {
        return false;
    };
    assert!(!execution.is_empty());
    assert!(!fields.is_empty());
    let Some((scope, instance)) = fields.split_once("-i") else {
        return false;
    };
    assert!(!scope.is_empty());
    assert!(!instance.is_empty());
    run.len() == 36
        && Uuid::try_parse(run).is_ok()
        && [execution, scope, instance]
            .iter()
            .all(|field| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
}

fn lock(path: &Path) -> io::Result<Option<File>> {
    assert!(path.is_absolute());
    assert!(!path.as_os_str().is_empty());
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
    assert!(path.is_absolute());
    assert!(!path.as_os_str().is_empty());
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
    assert!(path.is_absolute());
    assert!(!path.as_os_str().is_empty());
    if let Some(source) = source {
        assert!(source.is_absolute());
        assert!(!source.as_os_str().is_empty());
    }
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
    assert!(source.is_absolute());
    assert!(destination.is_absolute());
    assert!(depth <= 128);
    if depth > 128 || !fs::symlink_metadata(source)?.is_dir() {
        return Err(io::Error::other("invalid workspace source directory"));
    }
    let mut stack: Vec<(PathBuf, PathBuf, usize)> =
        vec![(source.to_path_buf(), destination.to_path_buf(), depth)];
    let mut visited = 0usize;
    while let Some((source, destination, depth)) = stack.pop() {
        assert!(source.is_absolute());
        assert!(destination.is_absolute());
        visited = visited
            .checked_add(1)
            .ok_or_else(|| io::Error::other("workspace source overflow"))?;
        if visited > 100_000 {
            return Err(io::Error::other("workspace source overflow"));
        }
        if !fs::symlink_metadata(&source)?.is_dir() {
            return Err(io::Error::other("invalid workspace source directory"));
        }
        for entry in fs::read_dir(&source)? {
            let entry = entry?;
            let source = entry.path();
            let metadata = fs::symlink_metadata(&source)?;
            let target = destination.join(entry.file_name());
            if metadata.is_dir() {
                fs::DirBuilder::new().mode(0o700).create(&target)?;
                let next = depth
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("workspace source depth overflow"))?;
                if next > 128 {
                    return Err(io::Error::other("invalid workspace source directory"));
                }
                stack.push((source, target, next));
            } else if metadata.is_file() {
                copy_file(&source, &target, &metadata)?;
            } else {
                return Err(io::Error::other("unsupported workspace source entry"));
            }
        }
    }
    Ok(())
}

fn copy_file(source: &Path, target: &Path, metadata: &fs::Metadata) -> io::Result<()> {
    assert!(source.is_absolute());
    assert!(target.is_absolute());
    assert!(metadata.is_file());
    let mut input = File::from(openat2(
        CWD,
        source,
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
    Ok(())
}
