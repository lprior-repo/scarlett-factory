use axum::body::to_bytes;
use axum::extract::{Extension, Path, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use dev::session_runtime::workspace_fs::publishing::SessionGit;
use serde_json::{Value, json};
use tokio::runtime::Handle;

use super::{ProjectRepository, project_repository};
use crate::units::{
    ProjectReads, factory_audit_write, factory_js_text,
    factory_mastra_api_workspaces::registrations,
    factory_request_auth::{RequestAuth, resolve_request_auth},
    factory_source_control_session_create::is_valid_git_ref,
    native_json,
};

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
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let bad = |error: &str| native_json(StatusCode::BAD_REQUEST, json!({"error":error}), headers);
    let project = match project_repository(&storage.pool, &auth.org_id, &link).await {
        Ok(Some(p)) => p,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Project repository not found"}),
                headers,
            );
        }
        Err(_) => return super::internal_error(headers),
    };
    let Ok(bytes) = to_bytes(body, crate::units::factory_router::BODY_LIMIT).await else {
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
    };
    let pool = context.storage.pool.clone();
    let actor = context.auth.clone();
    match entry
        .run_git(
            &pool,
            &actor.org_id,
            &actor.user_id,
            move |git, branch, installation, repository| {
                if context.project.installation_id != installation
                    || context.project.external_id != repository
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
}

impl Context {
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
                    if committed {
                        runtime.block_on(self.audit(
                            "factory.git.commit",
                            json!({"type":"session","id":self.session}),
                            json!({"sessionId":self.session}),
                        ));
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
                let Some(access) = runtime.block_on(self.storage.github_write_access(installation))
                else {
                    return failure("push-failed", "Repository access is not available.");
                };
                if !matches!(
                    git.with_push_source(|dir, oid| access.push(
                        dir,
                        oid,
                        &self.project.slug,
                        &branch
                    )),
                    Ok(true)
                ) {
                    return failure("push-failed", "Could not push the session branch.");
                }
                runtime.block_on(self.audit(
                    "factory.git.push",
                    json!({"type":"branch","id":branch}),
                    json!({"sessionId":self.session,"branch":branch}),
                ));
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
                let result = runtime.block_on(async {
                    self.storage
                        .github_write_access(installation)
                        .await?
                        .create_pull(&self.project.slug, &payload)
                        .await
                });
                let Some((url, number)) = result else {
                    return failure(
                        "github_pr_create_failed",
                        "GitHub could not open the pull request.",
                    );
                };
                runtime.block_on(async {
                    self.audit("factory.git.pr_opened",json!({"type":"pull_request","id":url,"name":title}),json!({"branch":branch,"base":base,"url":url})).await;
                    if let Err(error)=self.subscribe(number).await {tracing::warn!(%error,"Pull request created but subscription could not be recorded");}
                });
                ok(json!({"url":url}))
            }
        }
    }

    async fn audit(&self, action: &str, target: Value, metadata: Value) {
        let event = factory_audit_write::Event {
            org: &self.auth.org_id,
            actor: &self.auth.user_id,
            project: self.project.project_id.as_str(),
            action,
            targets: json!([target]),
            metadata,
        };
        if let Err(error) = factory_audit_write::record_repository(
            &self.storage.pool,
            event,
            &self.link,
            &self.headers,
        )
        .await
        {
            tracing::warn!(%error,"Session Git audit could not be recorded");
        }
    }

    async fn subscribe(&self, number: u64) -> Result<(), sqlx::Error> {
        let change = number.to_string();
        let target = mastra_contracts::github_subscription_keys::change_request_target_key(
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
