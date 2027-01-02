use std::path::PathBuf;
use std::time::Duration;

use tokio::time::Instant;

use super::{Git, MAP_ENV, Mapping, find_mapping, publication, validate_mapping_source};
use crate::flow::store::effect_receipt::Effect;

const LIMIT: Duration = Duration::from_secs(10);
const PREPARE_LIMIT: Duration = Duration::from_secs(30);

struct Remote {
    home: tempfile::TempDir,
    mapping: Mapping,
}

impl Remote {
    fn open(effect: &Effect) -> Option<Self> {
        let path = std::env::var_os(MAP_ENV)?;
        let mapping = find_mapping(
            PathBuf::from(path),
            &effect.org_id,
            &effect.project_id,
            effect.repository_id.as_deref(),
        )
        .ok()??;
        if mapping.remote_url.as_deref() != Some(effect.remote.as_str())
            || validate_mapping_source(&mapping).is_err()
        {
            return None;
        }
        Some(Self {
            home: tempfile::tempdir().ok()?,
            mapping,
        })
    }

    fn command(
        &self,
        cwd: &std::path::Path,
        effect: &Effect,
        remote: bool,
    ) -> Option<std::process::Command> {
        Git::new(self.home.path(), cwd)
            .ok()?
            .command(remote.then_some((&self.mapping, effect.remote.as_str())))
            .ok()
    }
}

async fn probe(remote: &Remote, effect: &Effect) -> Result<String, ()> {
    let command = remote.command(remote.home.path(), effect, true).ok_or(())?;
    let started = Instant::now();
    publication::run_bounded(
        command,
        &["ls-remote", "--refs", &effect.remote, &effect.target],
        &mut || std::future::ready(started.elapsed() < LIMIT),
    )
    .await
    .map_err(|_| ())
}

fn target_oid(refs: &str, target: &str) -> Result<Option<String>, ()> {
    let mut observed = None;
    for line in refs.lines().filter(|line| !line.is_empty()) {
        let (oid, name) = line.split_once('\t').ok_or(())?;
        if name == target {
            super::validate_revision(oid).map_err(|_| ())?;
            if observed.replace(oid.to_owned()).is_some() {
                return Err(());
            }
        }
    }
    Ok(observed)
}

async fn observe(remote: &Remote, effect: &Effect) -> Result<Option<String>, ()> {
    target_oid(&probe(remote, effect).await?, &effect.target)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Published,
    Finish,
    Conflict,
    Unreachable,
}

fn legacy(parent: &str, objects: &[u8]) -> bool {
    parent.is_empty() && objects.is_empty()
}

pub fn simulate_observation(
    observed: Option<&str>,
    effect: &Effect,
    parent: &str,
    protected: bool,
) -> Recovery {
    match observed {
        Some(oid) if oid == effect.revision => Recovery::Published,
        Some(oid) if protected && oid == parent => Recovery::Finish,
        Some(_) => Recovery::Conflict,
        None if protected => Recovery::Conflict,
        None => Recovery::Finish,
    }
}

fn sealed(effect: &Effect, parent: &str, protected: bool, objects: &[u8]) -> bool {
    if legacy(parent, objects) {
        if super::validate_revision(&effect.revision).is_err() {
            return false;
        }
    } else if objects.is_empty()
        || super::validate_revision(&effect.revision).is_err()
        || super::validate_revision(parent).is_err()
    {
        return false;
    }
    let candidate = publication::is_candidate_target(&effect.target);
    if protected {
        !candidate && publication::protected_target(&effect.target).is_some()
    } else {
        candidate
    }
}

pub async fn inspect(
    effect: &Effect,
    parent: &str,
    protected: bool,
    objects: &[u8],
) -> Recovery {
    if !sealed(effect, parent, protected, objects) {
        return Recovery::Unreachable;
    }
    let Some(remote) = Remote::open(effect) else {
        return Recovery::Unreachable;
    };
    match observe(&remote, effect).await {
        Ok(observed) => resolve_observed(&remote, effect, parent, protected, objects, observed).await,
        Err(()) => Recovery::Unreachable,
    }
}

async fn resolve_observed(
    remote: &Remote,
    effect: &Effect,
    parent: &str,
    protected: bool,
    objects: &[u8],
    observed: Option<String>,
) -> Recovery {
    if legacy(parent, objects) && observed.as_deref() != Some(effect.revision.as_str()) {
        return Recovery::Unreachable;
    }
    let finding = simulate_observation(observed.as_deref(), effect, parent, protected);
    let Some(tip) = observed.as_deref() else {
        return finding;
    };
    if finding != Recovery::Conflict || tip == effect.revision {
        return finding;
    }
    ancestry(remote, effect, parent, objects, tip).await
}

async fn run(
    remote: &Remote,
    repo: &std::path::Path,
    effect: &Effect,
    authenticated: bool,
    limit: Duration,
    args: &[&str],
) -> Result<String, ()> {
    let command = remote.command(repo, effect, authenticated).ok_or(())?;
    let started = Instant::now();
    publication::run_bounded(
        command,
        args,
        &mut || std::future::ready(started.elapsed() < limit),
    )
    .await
    .map_err(|_| ())
}

async fn ancestry(
    remote: &Remote,
    effect: &Effect,
    parent: &str,
    objects: &[u8],
    tip: &str,
) -> Recovery {
    let repo = remote.home.path().join("ancestry");
    if std::fs::create_dir_all(&repo).is_err() {
        return Recovery::Unreachable;
    }
    if run(remote, &repo, effect, false, PREPARE_LIMIT, &["init", "--quiet"])
        .await
        .is_err()
    {
        return Recovery::Unreachable;
    }
    if run(
        remote,
        &repo,
        effect,
        true,
        PREPARE_LIMIT,
        &["fetch", "--no-tags", &effect.remote, tip],
    )
    .await
    .is_err()
    {
        return Recovery::Unreachable;
    }
    let parent_commit = format!("{parent}^{{commit}}");
    if run(
        remote,
        &repo,
        effect,
        false,
        PREPARE_LIMIT,
        &["cat-file", "-e", &parent_commit],
    )
    .await
    .is_err()
        && run(
            remote,
            &repo,
            effect,
            true,
            PREPARE_LIMIT,
            &["fetch", "--no-tags", &effect.remote, parent],
        )
        .await
        .is_err()
    {
        return Recovery::Unreachable;
    }
    for oid in [tip, parent] {
        let revision = format!("{oid}^{{commit}}");
        let fetched = match run(
            remote,
            &repo,
            effect,
            false,
            PREPARE_LIMIT,
            &["rev-parse", "--verify", &revision],
        )
        .await
        {
            Ok(fetched) => fetched,
            Err(()) => return Recovery::Unreachable,
        };
        if fetched.trim() != oid {
            return Recovery::Unreachable;
        }
    }
    let command = match remote.command(&repo, effect, false) {
        Some(command) => command,
        None => return Recovery::Unreachable,
    };
    let started = Instant::now();
    if publication::import_objects(command, objects, &mut || {
        std::future::ready(started.elapsed() < PREPARE_LIMIT)
    })
    .await
    .is_err()
    {
        return Recovery::Unreachable;
    }
    let sealed_parent = match run(
        remote,
        &repo,
        effect,
        false,
        PREPARE_LIMIT,
        &["rev-parse", "--verify", &format!("{}^", effect.revision)],
    )
    .await
    {
        Ok(sealed_parent) => sealed_parent,
        Err(()) => return Recovery::Unreachable,
    };
    if sealed_parent.trim() != parent {
        return Recovery::Conflict;
    }
    let command = match remote.command(&repo, effect, false) {
        Some(command) => command,
        None => return Recovery::Unreachable,
    };
    let started = Instant::now();
    let status = match publication::run_bounded_status(
        command,
        &["merge-base", "--is-ancestor", &effect.revision, tip],
        &mut || std::future::ready(started.elapsed() < PREPARE_LIMIT),
    )
    .await
    {
        Ok((status, _)) => status,
        Err(_) => return Recovery::Unreachable,
    };
    if status.success() {
        Recovery::Published
    } else if status.code() == Some(1) {
        Recovery::Conflict
    } else {
        Recovery::Unreachable
    }
}

async fn prepare(
    remote: &Remote,
    repo: &std::path::Path,
    effect: &Effect,
    parent: &str,
    objects: &[u8],
) -> Result<(), Recovery> {
    run(remote, repo, effect, false, PREPARE_LIMIT, &["init", "--quiet"])
        .await
        .map_err(|_| Recovery::Unreachable)?;
    run(
        remote,
        repo,
        effect,
        true,
        PREPARE_LIMIT,
        &["fetch", "--depth=1", &effect.remote, parent],
    )
    .await
    .map_err(|_| Recovery::Unreachable)?;
    let fetched = run(remote, repo, effect, false, PREPARE_LIMIT, &["rev-parse", "FETCH_HEAD"])
        .await
        .map_err(|_| Recovery::Unreachable)?;
    if fetched.trim() != parent {
        return Err(Recovery::Unreachable);
    }
    let command = remote
        .command(repo, effect, false)
        .ok_or(Recovery::Unreachable)?;
    let started = Instant::now();
    publication::import_objects(
        command,
        objects,
        &mut || std::future::ready(started.elapsed() < PREPARE_LIMIT),
    )
    .await
    .map_err(|_| Recovery::Unreachable)?;
    let revision = format!("{}^", effect.revision);
    let sealed_parent = run(remote, repo, effect, false, PREPARE_LIMIT, &["rev-parse", &revision])
        .await
        .map_err(|_| Recovery::Unreachable)?;
    if sealed_parent.trim() == parent {
        Ok(())
    } else {
        Err(Recovery::Conflict)
    }
}

async fn deliver(
    remote: &Remote,
    repo: &std::path::Path,
    effect: &Effect,
    parent: &str,
    protected: bool,
) -> Result<(), ()> {
    let expected = if protected { parent } else { "" };
    let lease = format!("--force-with-lease={}:{expected}", effect.target);
    let revision = format!("{}:{}", effect.revision, effect.target);
    run(
        remote,
        repo,
        effect,
        true,
        LIMIT * 12,
        &["push", "--porcelain", &lease, &effect.remote, &revision],
    )
    .await
    .map(|_| ())
}

pub async fn finish(effect: &Effect, parent: &str, protected: bool, objects: &[u8]) -> Recovery {
    if !sealed(effect, parent, protected, objects) {
        return Recovery::Unreachable;
    }
    let Some(remote) = Remote::open(effect) else {
        return Recovery::Unreachable;
    };
    let observed = match observe(&remote, effect).await {
        Ok(observed) => observed,
        Err(()) => return Recovery::Unreachable,
    };
    let finding = resolve_observed(&remote, effect, parent, protected, objects, observed).await;
    if finding != Recovery::Finish {
        return finding;
    }
    let repo = remote.home.path().join("repo");
    if std::fs::create_dir_all(&repo).is_err() {
        return Recovery::Unreachable;
    }
    if let Err(finding) = prepare(&remote, &repo, effect, parent, objects).await {
        return finding;
    }
    let _ = deliver(&remote, &repo, effect, parent, protected).await;
    match observe(&remote, effect).await {
        Ok(observed) => {
            let finding = resolve_observed(
                &remote,
                effect,
                parent,
                protected,
                objects,
                observed,
            )
            .await;
            if finding == Recovery::Finish {
                Recovery::Unreachable
            } else {
                finding
            }
        }
        Err(()) => Recovery::Unreachable,
    }
}

