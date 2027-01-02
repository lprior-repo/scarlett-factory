use axum::body::to_bytes;
use axum::extract::{Extension, Path, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::session_runtime::{
    workspace_fs::publishing::SessionGit, workspace_scope::WorkspaceScope,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::runtime::Handle;

use super::{ProjectRepository, project_repository};
use crate::units::{
    ProjectReads, audit_write, factory_js_text,
    request_auth::{RequestAuth, resolve_request_auth},
    workspaces::registrations,
    source_control_session_create::is_valid_git_ref,
    native_json,
};

pub(crate) async fn ensure_schema(
    pool: &PgPool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS scarlett_session_pull_receipts (
            identity_key jsonb PRIMARY KEY,
            audit_id uuid NOT NULL DEFAULT gen_random_uuid(),
            result jsonb,
            completed boolean NOT NULL DEFAULT false
        )",
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug)]
enum Action {
    Commit(String),
    Push(String),
    Pull {
        branch: String,
        base: String,
        title: String,
        body: Option<String>,
    },
}

impl Action {
    fn parse(path: &str, value: &mut Value, default: &str) -> Result<Self, &'static str> {
        let required = |value: &mut Value, limit: usize, error: &'static str| match value.take() {
            Value::String(s)
                if !s.trim_matches(factory_js_text::is_whitespace).is_empty()
                    && s.encode_utf16().count() <= limit
                    && !s.contains('\0') =>
            {
                Ok(s)
            }
            _ => Err(error),
        };
        let Some(map) = value.as_object_mut() else {
            return Err("Invalid JSON body");
        };
        if path.ends_with("/commit") {
            return required(
                map.get_mut("message").ok_or("Invalid message")?,
                5000,
                "Invalid message",
            )
            .map(Self::Commit);
        }
        let branch = map
            .get("branch")
            .and_then(Value::as_str)
            .filter(|s| is_valid_git_ref(s))
            .ok_or("Invalid branch")?
            .to_owned();
        if path.ends_with("/push") {
            return Ok(Self::Push(branch));
        }
        let base = match map.get("base") {
            None => default,
            Some(value) => value.as_str().ok_or("Invalid base")?,
        };
        if !is_valid_git_ref(base) {
            return Err("Invalid base");
        }
        let base = base.to_owned();
        let title = required(
            map.get_mut("title").ok_or("Invalid title")?,
            256,
            "Invalid title",
        )?;
        let body = match map.remove("body") {
            None => None,
            Some(Value::String(s)) if s.encode_utf16().count() <= 65536 => Some(s),
            _ => return Err("Invalid body"),
        };
        Ok(Self::Pull {
            branch,
            base,
            title,
            body,
        })
    }
}

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path(link): Path<String>,
    request: Request,
) -> Response {
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let provider = if request.uri().path().starts_with("/web/gitlab/") { "gitlab" } else { "github" };
    if provider == "gitlab" && !storage.integrations.contains(&"gitlab") {
        return native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"gitlab_not_configured"}), request.headers());
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let bad = |error: &str| native_json(StatusCode::BAD_REQUEST, json!({"error":error}), headers);
    let project = match project_repository(&storage.pool, &auth.org_id, &link, provider).await {
        Ok(Some(p)) if auth.project_id.is_none_or(|id| p.project_id == id.to_string()) => p,
        Ok(_) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Project repository not found"}),
                headers,
            );
        }
        Err(_) => return super::internal_error(headers),
    };
    if provider == "gitlab" {
        let linked = crate::units::gitlab::approved_push(&storage.pool, &project.project_id, &link, &project.connection_id, &project.slug).await;
        if !matches!(linked, Ok(true)) {
            return native_json(StatusCode::FORBIDDEN, json!({"error":"gitlab_connection_not_approved"}), headers);
        }
    }
    let Ok(bytes) = to_bytes(body, crate::units::router::BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            headers,
        );
    };
    let Ok(mut value) = serde_json::from_slice::<Value>(&bytes) else {
        return bad("Invalid JSON body");
    };
    let action = match Action::parse(parts.uri.path(), &mut value, &project.default_branch) {
        Ok(a) => a,
        Err(error) => return bad(error),
    };
    let Some(Value::String(session)) = value.get_mut("sessionId").map(Value::take) else {
        return bad("Invalid sessionId");
    };
    let Some(entry) = storage.sessions.session_workspace(&session) else {
        return bad("Invalid sessionId");
    };
    let binding = entry.binding();
    if binding.link_id.to_string() != link
        || binding.repository_slug != project.slug
        || binding.repository_id.to_string() != project.repository_id
        || binding.project_id.to_string() != project.project_id
        || binding.owner_id != auth.user_id
        || binding.org_id != auth.org_id
    {
        return bad("Invalid sessionId");
    }
    let context = Context {
        storage,
        project,
        session,
        link,
        auth,
        headers: headers.clone(),
        provider,
    };
    let pool = context.storage.pool.clone();
    let actor = context.auth.clone();
    let scope = WorkspaceScope::new(
        actor.org_id.clone(),
        binding.project_id,
        actor.user_id.clone(),
    );
    match entry
        .run_git(
            &pool,
            &scope,
            if provider == "gitlab" { &["gitlab"] } else { &["github"] },
            move |git, branch, installation, repository, connection, installation_row| {
                if context.project.installation_id != installation
                    || context.project.external_id != repository
                    || context.project.connection_id != connection
                    || context.project.installation_row != installation_row
                {
                    return native_json(
                        StatusCode::CONFLICT,
                        json!({"error":"Repository link changed"}),
                        &context.headers,
                    );
                }
                context.perform(git, branch, action)
            },
        )
        .await
    {
        Ok(Some(response)) => response,
        Ok(None) => bad("Invalid sessionId"),
        Err(e) => registrations::unavailable(headers, e),
    }
}

struct Context {
    storage: ProjectReads,
    project: ProjectRepository,
    session: String,
    link: String,
    auth: RequestAuth,
    headers: HeaderMap,
    provider: &'static str,
}

impl Context {
    fn push(&self, runtime: &Handle, git: SessionGit<'_>, installation: Option<u64>, branch: &str) -> Result<(), &'static str> {
        let unavailable = "Repository access is not available.";
        let pushed = if self.provider == "gitlab" {
            let access = runtime.block_on(self.storage.gitlab_for(&self.auth.org_id, &self.project.project_id, &self.project.connection_id))
                .ok().flatten().ok_or(unavailable)?;
            git.with_push_source(|dir, oid| access.push_workspace(dir, oid, &self.project.slug, branch))
        } else {
            let access = runtime.block_on(self.storage.github_write_access(&self.auth.org_id, installation, false))
                .ok().flatten().ok_or(unavailable)?;
            git.with_push_source(|dir, oid| access.push(dir, oid, &self.project.slug, branch))
        };
        if matches!(pushed, Ok(true)) { Ok(()) } else { Err("Could not push the session branch.") }
    }
    fn perform(self, git: SessionGit<'_>, session_branch: &str, action: Action) -> Response {
        let runtime = Handle::current();
        let ok = |body| native_json(StatusCode::OK, body, &self.headers);
        let failure = |code: &str, message: &str| {
            native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":code,"message":message}),
                &self.headers,
            )
        };
        let installation = self
            .project
            .installation_id
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0 && *id <= 9_007_199_254_740_991);
        match action {
            Action::Commit(message) => match git.commit(&message) {
                Ok(committed) => {
                    if committed
                        && !runtime.block_on(self.audit(
                            None,
                            "factory.git.commit",
                            json!({"type":"session","id":self.session}),
                            json!({"sessionId":self.session}),
                        ))
                    {
                        return failure(
                            "audit-pending",
                            "Commit succeeded but its audit write failed. Reconcile before retrying.",
                        );
                    }
                    ok(json!({"committed":committed}))
                }
                Err(_) => failure("commit-failed", "Could not commit the session changes."),
            },
            Action::Push(branch) => {
                if branch != session_branch {
                    return native_json(
                        StatusCode::BAD_REQUEST,
                        json!({"error":"Invalid branch"}),
                        &self.headers,
                    );
                }
                if let Err(message) = self.push(&runtime, git, installation, &branch) {
                    return failure("push-failed", message);
                }
                if !runtime.block_on(self.audit(
                    None,
                    "factory.git.push",
                    json!({"type":"branch","id":branch}),
                    json!({"sessionId":self.session,"branch":branch}),
                )) {
                    return failure(
                        "audit-pending",
                        "Push succeeded but its audit write failed. Reconcile before retrying.",
                    );
                }
                ok(json!({"pushed":true,"branch":branch}))
            }
            Action::Pull {
                branch,
                base,
                title,
                body,
            } => {
                if branch != session_branch {
                    return native_json(
                        StatusCode::BAD_REQUEST,
                        json!({"error":"Invalid branch"}),
                        &self.headers,
                    );
                }
                let mut payload = json!({"head":branch,"base":base,"title":title});
                if let Some(body) = body {
                    payload["body"] = Value::String(body)
                }
                let Ok(oid) = git.head_oid() else {
                    return failure("head_unavailable", "Session HEAD unavailable");
                };
                let result = runtime.block_on(self.publish_pull(
                    installation,
                    &oid,
                    &branch,
                    &base,
                    &title,
                    payload,
                ));
                let Some(url) = result else {
                    return failure(
                        "github_pr_reconciliation_pending",
                        "PR state unresolved. Retry the same session, branch and base to reconcile.",
                    );
                };
                ok(json!({"url":url}))
            }
        }
    }

    // Reserve before the remote effect. The atomic posting claim gates POST; replays
    // reconcile through the persisted result or GET, then repair both local records.
    async fn publish_pull(
        &self,
        installation: Option<u64>,
        oid: &str,
        branch: &str,
        base: &str,
        title: &str,
        payload: Value,
    ) -> Option<String> {
        let pool = &self.storage.pool;
        let access = self.storage.github_write_access(&self.auth.org_id, installation, false).await.ok()??;
        let key = json!([
            self.auth.org_id,
            self.auth.user_id,
            self.link,
            self.session,
            self.project.slug,
            branch,
            base,
            oid
        ]);
        let claimed = sqlx::query(
            "INSERT INTO scarlett_session_pull_receipts(identity_key) VALUES($1)
            ON CONFLICT DO NOTHING",
        )
        .bind(&key)
        .execute(pool)
        .await
        .ok()?
        .rows_affected()
            == 1;
        let (id, saved, completed): (String, Option<Value>, bool) = sqlx::query_as(
            "SELECT audit_id::text,result,completed FROM scarlett_session_pull_receipts WHERE identity_key=$1")
            .bind(&key).fetch_one(pool).await.ok()?;
        // Elapsed time cannot establish that a remote write did not happen.
        let (url, number) = if let Some(saved) = saved {
            (saved["url"].as_str()?.to_owned(), saved["number"].as_u64()?)
        } else {
            let created = if claimed {
                access.create_pull(&self.project.slug, &payload, oid).await
            } else {
                None
            };
            let pull = match created {
                Some(pull) => pull,
                // The POST failed or GitHub already has the PR open: reconcile via GET.
                None => {
                    access
                        .existing_pull(&self.project.slug, branch, base, oid)
                        .await?
                }
            };
            (pull.url, pull.number)
        };
        sqlx::query("UPDATE scarlett_session_pull_receipts SET result=$2 WHERE identity_key=$1 AND (result IS NULL OR result=$2)")
            .bind(&key).bind(json!({"url":url,"number":number})).execute(pool).await.ok()
            .filter(|r| r.rows_affected()==1)?;
        if completed {
            return Some(url);
        }
        if !self
            .audit(
                Some(id),
                "factory.git.pr_opened",
                json!({"type":"pull_request","id":url,"name":title}),
                json!({"sessionId":self.session,"branch":branch,"base":base,"head":oid,"url":url}),
            )
            .await
        {
            return None;
        }
        self.subscribe(number).await.ok()?;
        sqlx::query(
            "UPDATE scarlett_session_pull_receipts SET completed=true WHERE identity_key=$1",
        )
        .bind(&key)
        .execute(pool)
        .await
        .ok()?;
        Some(url)
    }

    async fn audit(
        &self,
        id: Option<String>,
        action: &str,
        target: Value,
        metadata: Value,
    ) -> bool {
        let event = audit_write::Event {
            org: &self.auth.org_id,
            actor: &self.auth.user_id,
            project: self.project.project_id.as_str(),
            action,
            targets: json!([target]),
            metadata,
        };
        if let Err(error) = audit_write::record_repository(
            &self.storage.pool,
            event,
            &self.link,
            id,
            &self.headers,
        )
        .await
        {
            tracing::warn!(%error,"Session Git audit could not be recorded");
            return false;
        }
        true
    }

    async fn subscribe(&self, number: u64) -> Result<(), sqlx::Error> {
        let change = number.to_string();
        let target = scarlett_core::contracts::github_subscription_keys::change_request_target_key(
            &self.project.installation_id,
            &self.project.external_id,
            &change,
        );
        let data = json!({"installationExternalId":self.project.installation_id,"projectRepositoryId":self.link,"repositoryExternalId":self.project.external_id,"repositorySlug":self.project.slug,"changeRequestId":change,"ownerId":self.auth.user_id,"source":"factory-pr-create","subscribedByUserId":self.auth.user_id});
        sqlx::query("WITH reopened AS (UPDATE integration_subscriptions SET status='open',updated_at=now() WHERE integration_id='github' AND org_id=$1 AND target_key=$2 AND session_id=$3 AND resource_id=$4 AND thread_id=$3 RETURNING id) INSERT INTO integration_subscriptions(id,integration_id,org_id,target_key,session_id,resource_id,thread_id,status,data,created_at,updated_at) SELECT gen_random_uuid(),'github',$1,$2,$3,$4,$3,'open',$5,now(),now() WHERE NOT EXISTS(SELECT FROM reopened)")
            .bind(&self.auth.org_id).bind(target).bind(&self.session).bind(&self.project.project_id).bind(data).execute(&self.storage.pool).await?;
        Ok(())
    }
}
