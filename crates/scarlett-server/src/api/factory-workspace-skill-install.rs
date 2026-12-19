use super::super::{
    SKILLS_SH_API_URL, SkillsRegistry,
    skill_bundle::{Bundle, download, valid_name},
};
use super::*;
use rustix::io::Errno;
use scarlett_runtime::session_runtime::{
    workspace_fs::WorkspaceWriter, workspace_registration::WorkspaceRegistration,
};
use std::{sync::Arc, time::Duration};

struct Session<'a> {
    entry: Arc<WorkspaceRegistration>,
    storage: &'a ProjectReads,
    auth: &'a RequestAuth,
    parts: &'a Parts,
}

impl Session<'_> {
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

pub(in crate::units::factory_mastra_api_workspaces) async fn handle(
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
    let base = parts
        .extensions
        .get::<SkillsRegistry>()
        .map_or(SKILLS_SH_API_URL, |registry| registry.0.as_str());
    if updating {
        let mut results = Vec::with_capacity(targets.len());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        for (name, meta) in targets {
            let result = match meta {
                Ok(meta) => update(&session, base, &name, meta, deadline).await,
                Err(_) => Err("Missing or invalid registry metadata".to_owned()),
            };
            results.push(match result {
                Ok(count) => json!({"skillName":name,"success":true,"filesWritten":count}),
                Err(message) => json!({"skillName":name,"success":false,"error":message}),
            });
        }
        return ok_parts(json!({"updated":results}), parts);
    }
    let (Some(owner), Some(repo), Some(name)) =
        (body["owner"].as_str(), body["repo"].as_str(), skill)
    else {
        return error_parts(parts, StatusCode::BAD_REQUEST, "Missing skill coordinates");
    };
    let bundle = match download(base, owner, repo, name).await {
        Ok(bundle) => bundle,
        Err((status, message)) => return error_parts(parts, status, message),
    };
    let meta = json!({"skillName":bundle.id,"owner":owner,"repo":repo});
    match session.write(move |writer| {
        let path=format!("{SKILLS_ROOT}/{}",bundle.id);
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

async fn update(
    session: &Session<'_>,
    base: &str,
    name: &str,
    meta: Value,
    deadline: tokio::time::Instant,
) -> Result<usize, String> {
    let owner = meta["owner"].as_str().ok_or("Missing owner")?;
    let repo = meta["repo"].as_str().ok_or("Missing repo")?;
    let bundle = tokio::time::timeout_at(deadline, download(base, owner, repo, name))
        .await
        .map_err(|_| "Registry update timed out")?
        .map_err(|(_, message)| message)?;
    if bundle.id != name {
        return Err("Registry returned a different skill".into());
    }
    let path = format!("{SKILLS_ROOT}/{name}");
    session
        .write(move |writer| apply(writer, &path, bundle, meta, true))
        .await
        .map_err(|response| format!("Cannot update skill: {}", response.status()))
}

fn apply(
    writer: WorkspaceWriter<'_>,
    path: &str,
    bundle: Bundle,
    mut meta: Value,
    updating: bool,
) -> Result<usize, FsError> {
    if updating {
        if metadata(writer.checkout(), &bundle.id)? != meta {
            return Err(FsError::Changed);
        }
    } else {
        match writer.checkout().stat(&WorkspacePath::parse(path)?) {
            Err(FsError::System(Errno::NOENT)) => (),
            Ok(_) => return Err(FsError::Changed),
            Err(error) => return Err(error),
        }
    }
    if bundle.files.len() > MAX_SKILL_FILES
        || !bundle.files.iter().any(|(file, _)| file == "SKILL.md")
    {
        return Err(FsError::Unsafe);
    }
    let mut files = Vec::with_capacity(bundle.files.len() + 1);
    for (file, bytes) in bundle.files {
        if file == ".meta.json" || file.starts_with(".meta.json/") || !safe_relative_path(&file) {
            return Err(FsError::Unsafe);
        }
        if bytes.len() > 3 * 1024 * 1024 {
            return Err(FsError::Limit);
        }
        let target = format!("{path}/{file}");
        let checked = WorkspacePath::parse(&target)?;
        match writer.checkout().stat(&checked) {
            Ok(stat) if stat.kind == EntryKind::File => (),
            Ok(_) => return Err(FsError::Changed),
            Err(FsError::System(Errno::NOENT)) => (),
            Err(error) => return Err(error),
        }
        files.push((target, bytes));
    }
    meta["branch"] = json!(bundle.branch);
    meta["installedAt"] =
        json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    let metadata = serde_json::to_vec_pretty(&meta).map_err(|_| FsError::Unsafe)?;
    if metadata.len() > 16 * 1024 {
        return Err(FsError::Limit);
    }
    files.push((format!("{path}/.meta.json"), metadata));
    for (file, bytes) in &files {
        writer.write_file(file, bytes, true)?;
    }
    Ok(files.len())
}
