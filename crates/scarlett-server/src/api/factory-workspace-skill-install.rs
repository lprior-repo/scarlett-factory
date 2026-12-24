use super::super::skill_bundle::{Bundle, download_github, valid_name};
use super::*;
use rustix::io::Errno;
use scarlett_runtime::session_runtime::{
    workspace_fs::WorkspaceWriter, workspace_registration::WorkspaceRegistration,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex as StdMutex, Weak},
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

struct Session<'a> {
    entry: Arc<WorkspaceRegistration>,
    storage: &'a ProjectReads,
    auth: &'a RequestAuth,
    parts: &'a Parts,
}

impl Session<'_> {
    async fn lock_skill(&self, name: &str) -> OwnedMutexGuard<()> {
        static LOCKS: LazyLock<StdMutex<HashMap<String, Weak<AsyncMutex<()>>>>> =
            LazyLock::new(|| StdMutex::new(HashMap::new()));
        let key = format!("{}:{name}", self.entry.binding().key());
        let lock = {
            let mut locks = LOCKS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            locks.retain(|_, lock| lock.strong_count() > 0);
            let entry = locks.entry(key).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let lock = Arc::new(AsyncMutex::new(()));
                *entry = Arc::downgrade(&lock);
                lock
            })
        };
        lock.lock_owned().await
    }

    async fn write<T: Send + 'static>(
        &self,
        op: impl FnOnce(WorkspaceWriter<'_>) -> Result<T, FsError> + Send + 'static,
    ) -> Result<T, Response> {
        match self
            .entry
            .clone()
            .run_mutation(
                &self.storage.pool,
                self.storage.integrations,
                &self.auth.org_id,
                &self.auth.user_id,
                op,
            )
            .await
        {
            Ok(Some(Ok(value))) => Ok(value),
            Ok(Some(Err(error))) => Err(failure(error, SKILLS_ROOT, &self.parts.headers)),
            Ok(None) => Err(error_parts(
                self.parts,
                StatusCode::NOT_FOUND,
                "Workspace not found",
            )),
            Err(error) => Err(registrations::unavailable(&self.parts.headers, error)),
        }
    }
}

pub(in crate::units::factory_scarlett_api_workspaces) async fn handle(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    route: &str,
    body: Value,
    parts: &Parts,
) -> Response {
    let Some(entry) = storage.sessions.registered_workspace(id) else {
        return error_parts(parts, StatusCode::NOT_FOUND, "Workspace not found");
    };
    let writable = entry.can_write(&auth.user_id);
    let skill = body.get("skillName").and_then(Value::as_str);
    let updating = route == "skills-sh/update";
    let name = skill.map(str::to_owned);
    let targets = match registrations::read_entry(storage, auth, entry.clone(), move |checkout| {
        if !writable || !updating {
            return Ok(Vec::new());
        }
        let names = match name {
            Some(name) => vec![name],
            None => {
                let Some(root) = skill_root(checkout)? else {
                    return Ok(Vec::new());
                };
                let entries = checkout.list(&root, false)?;
                if entries.len() > MAX_SKILLS {
                    return Err(FsError::Limit);
                }
                entries
                    .into_iter()
                    .filter(|e| e.kind == EntryKind::Directory)
                    .map(|e| e.name)
                    .collect()
            }
        };
        Ok(names
            .into_iter()
            .map(|name| {
                let meta = metadata(checkout, &name);
                (name, meta)
            })
            .collect())
    })
    .await
    {
        Ok(Some(Ok(targets))) => targets,
        Ok(Some(Err(cause))) => return failure(cause, SKILLS_ROOT, &parts.headers),
        Ok(None) => return error_parts(parts, StatusCode::NOT_FOUND, "Workspace not found"),
        Err(cause) => return registrations::unavailable(&parts.headers, cause),
    };
    if !writable {
        return error_parts(parts, StatusCode::FORBIDDEN, "Workspace is read-only");
    }
    if let Some(name) = skill
        && !valid_name(name)
    {
        return error_parts(
            parts,
            StatusCode::BAD_REQUEST,
            format!(
                "Invalid skill name \"{name}\". Names must start with alphanumeric and contain only letters, numbers, hyphens, and underscores."
            ),
        );
    }
    let session = Session {
        entry,
        storage,
        auth,
        parts,
    };
    if route == "skills-sh/remove" {
        let Some(name) = skill.map(str::to_owned) else {
            return error_parts(parts, StatusCode::BAD_REQUEST, "Missing skill name");
        };
        let _skill_lock = session.lock_skill(&name).await;
        let result = session
            .write(move |writer| {
                let path = format!("{SKILLS_ROOT}/{name}");
                metadata(writer.checkout(), &name)?;
                writer.delete(&path, true, false)?;
                Ok(json!({"success":true,"skillName":name,"removedPath":path}))
            })
            .await;
        return match result {
            Ok(value) => ok_parts(value, parts),
            Err(response) if response.status() == StatusCode::NOT_FOUND => {
                let name = skill.unwrap_or_default();
                error_parts(
                    parts,
                    StatusCode::NOT_FOUND,
                    format!("Skill \"{name}\" not found at {SKILLS_ROOT}/{name}"),
                )
            }
            Err(response) => response,
        };
    }
    let api = super::super::skills_github_api(&parts.extensions);
    let raw = super::super::skills_github_raw(&parts.extensions);
    if updating {
        let explicitly_requested = skill.is_some();
        let mut results = Vec::with_capacity(targets.len());
        let mut successes = 0usize;
        let mut upstream_failure = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        for (name, meta) in targets {
            let result = match meta {
                Ok(meta) => update(&session, api, raw, &name, meta, deadline).await,
                Err(_) => Err(UpdateFailure::item("Missing or invalid registry metadata")),
            };
            if explicitly_requested
                && let Err(failure) = &result
                && let Some(status) = failure.upstream_status
            {
                return error_parts(
                    parts,
                    status,
                    format!("GitHub skill update failed: {}", failure.message),
                );
            }
            if let Err(failure) = &result
                && upstream_failure.is_none()
            {
                upstream_failure = failure.upstream_status.map(|_| failure.message.clone());
            }
            results.push(match result {
                Ok(count) => {
                    successes += 1;
                    json!({"skillName":name,"success":true,"filesWritten":count})
                }
                Err(failure) => json!({"skillName":name,"success":false,"error":failure.message}),
            });
        }
        if successes == 0
            && let Some(message) = upstream_failure
        {
            return error_parts(
                parts,
                StatusCode::BAD_GATEWAY,
                format!("GitHub skill update failed: {message}"),
            );
        }
        return ok_parts(json!({"updated":results}), parts);
    }
    let (Some(owner), Some(repo), Some(name)) =
        (body["owner"].as_str(), body["repo"].as_str(), skill)
    else {
        return error_parts(parts, StatusCode::BAD_REQUEST, "Missing skill coordinates");
    };
    let name = name.to_owned();
    let _skill_lock = session.lock_skill(&name).await;
    let bundle = match download_github(api, raw, owner, repo, &name).await {
        Ok(bundle) => bundle,
        Err((status, message)) => return error_parts(parts, status, message),
    };
    if bundle.id != name {
        return error_parts(
            parts,
            StatusCode::BAD_REQUEST,
            "Registry returned a different skill",
        );
    }
    let meta = json!({"skillName":name,"owner":owner,"repo":repo});
    match session.write(move |writer| {
        let path=format!("{SKILLS_ROOT}/{name}");
        let count=apply(writer,&path,bundle,meta,false)?;
        Ok(json!({"success":true,"skillName":path.rsplit('/').next(),"installedPath":path,"filesWritten":count}))
    }).await {
        Ok(result)=>ok_parts(result,parts),
        Err(response)=>response,
    }
}

fn metadata(checkout: &Checkout, name: &str) -> Result<Value, FsError> {
    if !valid_name(name) {
        return Err(FsError::Unsafe);
    }
    let path = WorkspacePath::parse(&format!("{SKILLS_ROOT}/{name}/.meta.json"))?;
    let bytes = checkout.read_bounded(&path, 16 * 1024)?;
    let meta: Value = serde_json::from_slice(&bytes).map_err(|_| FsError::Unsafe)?;
    if meta["skillName"] != name
        || ["owner", "repo"].iter().any(|field| {
            meta[*field]
                .as_str()
                .is_none_or(|s| s.is_empty() || s.len() > 255)
        })
    {
        return Err(FsError::Unsafe);
    }
    Ok(meta)
}

#[derive(Debug)]
struct UpdateFailure {
    message: String,
    upstream_status: Option<StatusCode>,
}

impl UpdateFailure {
    fn item(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            upstream_status: None,
        }
    }

    fn upstream(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            upstream_status: Some(status),
        }
    }
}

async fn update(
    session: &Session<'_>,
    api: &str,
    raw: &str,
    name: &str,
    meta: Value,
    deadline: tokio::time::Instant,
) -> Result<usize, UpdateFailure> {
    let owner = meta["owner"]
        .as_str()
        .ok_or_else(|| UpdateFailure::item("Missing owner"))?;
    let repo = meta["repo"]
        .as_str()
        .ok_or_else(|| UpdateFailure::item("Missing repo"))?;
    let _skill_lock = tokio::time::timeout_at(deadline, session.lock_skill(name))
        .await
        .map_err(|_| {
            UpdateFailure::item("Registry update timed out while waiting for the skill lock")
        })?;
    let bundle = tokio::time::timeout_at(deadline, download_github(api, raw, owner, repo, name))
        .await
        .map_err(|_| UpdateFailure::upstream(StatusCode::BAD_GATEWAY, "Registry update timed out"))?
        .map_err(|(status, message)| UpdateFailure::upstream(status, message))?;
    if bundle.id != name {
        return Err(UpdateFailure::item("Registry returned a different skill"));
    }
    let path = format!("{SKILLS_ROOT}/{name}");
    session
        .write(move |writer| apply(writer, &path, bundle, meta, true))
        .await
        .map_err(|response| {
            UpdateFailure::item(format!("Cannot update skill: {}", response.status()))
        })
}

fn apply(
    writer: WorkspaceWriter<'_>,
    path: &str,
    bundle: Bundle,
    mut meta: Value,
    updating: bool,
) -> Result<usize, FsError> {
    let existing_meta = if updating {
        let existing = metadata(writer.checkout(), &bundle.id)?;
        if existing["skillName"] != meta["skillName"]
            || existing["owner"] != meta["owner"]
            || existing["repo"] != meta["repo"]
        {
            return Err(FsError::Changed);
        }
        meta = existing.clone();
        Some(existing)
    } else {
        match writer.checkout().stat(&WorkspacePath::parse(path)?) {
            Err(FsError::System(Errno::NOENT)) => None,
            Ok(_) => {
                let existing = metadata(writer.checkout(), &bundle.id)?;
                if existing["owner"] != meta["owner"] || existing["repo"] != meta["repo"] {
                    return Err(FsError::Changed);
                }
                Some(existing)
            }
            Err(error) => return Err(error),
        }
    };
    if bundle.files.len() > MAX_SKILL_FILES
        || !bundle.files.iter().any(|(file, _)| file == "SKILL.md")
    {
        return Err(FsError::Unsafe);
    }
    let bundle_file_count = bundle.files.len();
    let mut bundle_files = Vec::with_capacity(bundle_file_count);
    let mut unchanged_files = 0;
    for (file, bytes) in bundle.files {
        if file == ".meta.json" || file.starts_with(".meta.json/") || !safe_relative_path(&file) {
            return Err(FsError::Unsafe);
        }
        if bytes.len() > 3 * 1024 * 1024 {
            return Err(FsError::Limit);
        }
        let checked = WorkspacePath::parse(&format!("{path}/{file}"))?;
        let unchanged = if existing_meta.is_some() {
            match writer.checkout().stat(&checked) {
                Ok(stat) if stat.kind == EntryKind::File => {
                    usize::try_from(stat.size).ok() == Some(bytes.len())
                        && writer.checkout().read_bounded(&checked, bytes.len())? == bytes
                }
                Ok(_) => return Err(FsError::Changed),
                Err(FsError::System(Errno::NOENT)) => false,
                Err(error) => return Err(error),
            }
        } else {
            false
        };
        if unchanged {
            unchanged_files += 1;
        }
        bundle_files.push((file, bytes));
    }
    let existing_files = if !updating && existing_meta.is_some() {
        writer
            .checkout()
            .list(&WorkspacePath::parse(path)?, true)?
            .into_iter()
            .filter(|entry| entry.kind == EntryKind::File && entry.name != ".meta.json")
            .map(|entry| entry.name)
            .collect::<HashSet<_>>()
    } else {
        HashSet::new()
    };
    let files_match = unchanged_files == bundle_file_count;
    let bundle_paths = bundle_files
        .iter()
        .map(|(file, _)| file.as_str())
        .collect::<HashSet<_>>();
    meta["branch"] = json!(bundle.branch);
    if existing_meta.is_some() {
        let metadata_matches = existing_meta.as_ref().is_some_and(|existing| {
            let mut existing = existing.clone();
            if let Some(fields) = existing.as_object_mut() {
                fields.remove("installedAt");
            }
            existing == meta
        });
        if files_match
            && (updating
                || (existing_files.len() == bundle_paths.len()
                    && existing_files
                        .iter()
                        .all(|existing| bundle_paths.contains(existing.as_str()))))
            && metadata_matches
        {
            return Ok(bundle_file_count + 1);
        }
        if !updating {
            return Err(FsError::Changed);
        }
    } else {
        meta["installedAt"] =
            json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    let metadata = serde_json::to_vec_pretty(&meta).map_err(|_| FsError::Unsafe)?;
    if metadata.len() > 16 * 1024 {
        return Err(FsError::Limit);
    }
    if existing_meta.is_some() {
        let included = bundle_files
            .iter()
            .map(|(file, _)| file.clone())
            .collect::<HashSet<_>>();
        for entry in writer.checkout().list(&WorkspacePath::parse(path)?, true)? {
            if entry.kind != EntryKind::File
                || entry.name == ".meta.json"
                || included.contains(&entry.name)
            {
                continue;
            }
            let existing = WorkspacePath::parse(&format!("{path}/{}", entry.name))?;
            bundle_files.push((entry.name, writer.checkout().read(&existing)?));
        }
    }
    bundle_files.push((".meta.json".to_owned(), metadata));
    writer.replace_directory(path, &bundle_files)?;
    Ok(bundle_file_count + 1)
}
