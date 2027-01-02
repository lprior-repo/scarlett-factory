use serde_json::json;
use uuid::Uuid;

use crate::e2e_support::{Call, Caller, Stack};

const IGNORED: &str =
    "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL";

fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected status {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

fn has_key(call: &Call, key: &str, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.json.get(key).is_some(),
        "{what}: body is missing key {key}: {}",
        call.text
    );
    Ok(())
}

fn typed(call: &Call, status: u16, what: &str, fields: &[(&str, &str)]) -> anyhow::Result<()> {
    expect(call, status, what)?;
    for (key, want) in fields {
        let ok = match *want {
            "array" => call.json.get(*key).is_some_and(|v| v.is_array()),
            "object" => call.json.get(*key).is_some_and(|v| v.is_object()),
            "string" => call.json.get(*key).is_some_and(|v| v.is_string()),
            "number" => call.json.get(*key).is_some_and(|v| v.is_number()),
            "bool" => call.json.get(*key).is_some_and(|v| v.is_boolean()),
            "null" => call.json.get(*key).is_some_and(|v| v.is_null()),
            _ => call.json.get(*key).is_some(),
        };
        anyhow::ensure!(ok, "{what}: field {key} is not {want}: {}", call.text);
    }
    Ok(())
}
fn error_is(call: &Call, status: u16, error: &str, what: &str) -> anyhow::Result<()> {
    expect(call, status, what)?;
    anyhow::ensure!(
        call.json["error"].as_str() == Some(error),
        "{what}: expected error {error:?}, got {}",
        call.text
    );
    Ok(())
}

fn body_present(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    expect(call, status, what)?;
    anyhow::ensure!(
        !call.json.is_null() && !call.text.is_empty(),
        "{what}: empty or non-JSON body"
    );
    Ok(())
}

fn local() -> Caller {
    Caller::local()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = IGNORED]
async fn config_writes_before_reads() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();
    let id = Uuid::new_v4();
    let provider = "scripted";
    let session = Uuid::new_v4();

    let start = stack
        .post(
            &caller,
            &format!("/web/config/providers/{provider}/oauth/start"),
            &json!({"provider": provider}),
        )
        .await?;
    error_is(&start, 404, "oauth_not_supported", "oauth start")?;

    let poll = stack
        .post(
            &caller,
            &format!("/web/config/providers/{provider}/oauth/poll"),
            &json!({"provider": provider, "sessionId": session.to_string()}),
        )
        .await?;
    error_is(&poll, 404, "oauth_not_supported", "oauth poll")?;

    let complete = stack
        .post(
            &caller,
            &format!("/web/config/providers/{provider}/oauth/complete"),
            &json!({"sessionId": session.to_string(), "code": "unused"}),
        )
        .await?;
    error_is(&complete, 404, "oauth_not_supported", "oauth complete")?;

    let cancel = stack
        .delete(
            &caller,
            &format!("/web/config/providers/{provider}/oauth/session/{session}"),
        )
        .await?;
    expect(&cancel, 200, "oauth session delete")?;
    anyhow::ensure!(
        cancel.json["ok"] == json!(true),
        "oauth session delete body: {}",
        cancel.text
    );

    let delete_oauth = stack
        .delete(&caller, &format!("/web/config/providers/{provider}/oauth"))
        .await?;
    expect(&delete_oauth, 200, "oauth delete")?;
    anyhow::ensure!(
        delete_oauth.json["ok"] == json!(true),
        "oauth delete body: {}",
        delete_oauth.text
    );

    let key = stack
        .delete(&caller, &format!("/web/config/providers/{provider}/key"))
        .await?;
    expect(&key, 200, "provider key delete")?;
    anyhow::ensure!(
        key.json["ok"] == json!(true),
        "provider key delete body: {}",
        key.text
    );

    let removed = stack
        .delete(&caller, &format!("/web/config/custom-providers/{id}"))
        .await?;
    expect(&removed, 404, "custom provider delete of unknown id")?;
    has_key(&removed, "error", "custom provider delete")?;

    let custom = stack.get(&caller, "/web/config/custom-providers").await?;
    typed(
        &custom,
        200,
        "/web/config/custom-providers",
        &[("providers", "array")],
    )?;
    let default_model = stack.get(&caller, "/web/config/default-model").await?;
    typed(
        &default_model,
        200,
        "/web/config/default-model",
        &[
            ("modelId", "any"),
            ("modelPacks", "array"),
            ("defaultModelPackId", "any"),
        ],
    )?;
    let features = stack.get(&caller, "/web/config/features").await?;
    typed(
        &features,
        200,
        "/web/config/features",
        &[("knowledge", "bool"), ("mcp", "bool")],
    )?;
    let models = stack.get(&caller, "/web/config/models").await?;
    typed(&models, 200, "/web/config/models", &[("models", "array")])?;
    let om = stack.get(&caller, "/web/config/om").await?;
    typed(&om, 200, "/web/config/om", &[("config", "object")])?;
    let providers = stack.get(&caller, "/web/config/providers").await?;
    typed(
        &providers,
        200,
        "/web/config/providers",
        &[("providers", "array")],
    )?;
    let versions = stack.get(&caller, "/web/config/versions").await?;
    typed(
        &versions,
        200,
        "/web/config/versions",
        &[("packages", "array")],
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = IGNORED]
async fn factory_project_writes_before_reads() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();
    let pid = stack.project("web-surface").await?;
    let work_item = Uuid::new_v4();
    let build = Uuid::new_v4();
    let route = Uuid::new_v4();
    let repository = Uuid::new_v4();
    let connection = Uuid::new_v4();

    let settings_post = stack
        .post(
            &caller,
            &format!("/web/source-control/projects/{pid}/settings"),
            &json!({}),
        )
        .await?;
    body_present(&settings_post, 200, "source-control settings post")?;
    let session_post = stack
        .post(
            &caller,
            &format!("/web/source-control/projects/{pid}/sessions"),
            &json!({}),
        )
        .await?;
    body_present(&session_post, 200, "source-control session post")?;
    let settings = stack
        .get(
            &caller,
            &format!("/web/source-control/projects/{pid}/settings"),
        )
        .await?;
    body_present(&settings, 200, "source-control settings get")?;
    let sessions = stack
        .get(
            &caller,
            &format!("/web/source-control/projects/{pid}/sessions"),
        )
        .await?;
    body_present(&sessions, 200, "source-control sessions get")?;

    let projects = stack.get(&caller, "/web/factory/projects").await?;
    body_present(&projects, 200, "/web/factory/projects")?;
    let project = stack
        .get(&caller, &format!("/web/factory/projects/{pid}"))
        .await?;
    body_present(&project, 200, "project get")?;
    for (path, what) in [
        (
            format!("/web/factory/projects/{pid}/attention"),
            "attention",
        ),
        (format!("/web/factory/projects/{pid}/audit"), "audit"),
        (format!("/web/factory/projects/{pid}/boards"), "boards"),
        (format!("/web/factory/projects/{pid}/boards/main"), "board"),
        (
            format!("/web/factory/projects/{pid}/boards/main/phases"),
            "board phases",
        ),
        (format!("/web/factory/projects/{pid}/daily"), "daily"),
        (
            format!("/web/factory/projects/{pid}/decisions"),
            "decisions",
        ),
        (
            format!("/web/factory/projects/{pid}/environment"),
            "environment",
        ),
        (
            format!("/web/factory/projects/{pid}/environment/builds"),
            "builds",
        ),
        (
            format!("/web/factory/projects/{pid}/feed-events"),
            "feed events",
        ),
        (format!("/web/factory/projects/{pid}/goals"), "goals"),
        (
            format!("/web/factory/projects/{pid}/health/thresholds"),
            "health thresholds",
        ),
        (
            format!("/web/factory/projects/{pid}/intake-order"),
            "intake order",
        ),
        (
            format!("/web/factory/projects/{pid}/intake-routes"),
            "intake routes",
        ),
        (
            format!("/web/factory/projects/{pid}/intake-routes/reroute"),
            "intake reroute",
        ),
        (
            format!("/web/factory/projects/{pid}/intake/not-routed"),
            "intake not routed",
        ),
        (
            format!("/web/factory/projects/{pid}/intake/skipped"),
            "intake skipped",
        ),
        (format!("/web/factory/projects/{pid}/metrics"), "metrics"),
        (
            format!("/web/factory/projects/{pid}/run-queue"),
            "run queue",
        ),
        (
            format!("/web/factory/projects/{pid}/sandbox-envs"),
            "sandbox envs",
        ),
        (
            format!("/web/factory/projects/{pid}/session-activity"),
            "session activity",
        ),
        (
            format!("/web/factory/projects/{pid}/session-rows"),
            "session rows",
        ),
        (format!("/web/factory/projects/{pid}/sessions"), "sessions"),
        (
            format!("/web/factory/projects/{pid}/source-control-connections"),
            "source-control connections",
        ),
        (
            format!("/web/factory/projects/{pid}/work-items"),
            "work items",
        ),
        (
            format!("/web/factory/projects/{pid}/work-items/activity"),
            "work item activity",
        ),
        (
            format!("/web/factory/projects/{pid}/work-items/filter-options"),
            "work item filter options",
        ),
        (
            format!("/web/factory/projects/{pid}/work-items/starters"),
            "work item starters",
        ),
    ] {
        let call = stack.get(&caller, &path).await?;
        body_present(&call, 200, what)?;
    }
    let build_one = stack
        .get(
            &caller,
            &format!("/web/factory/projects/{pid}/environment/builds/{build}"),
        )
        .await?;
    body_present(&build_one, 200, "build")?;
    let route_one = stack
        .get(
            &caller,
            &format!("/web/factory/projects/{pid}/intake-routes/{route}"),
        )
        .await?;
    body_present(&route_one, 200, "intake route")?;
    let session_repo = stack
        .get(
            &caller,
            &format!("/web/factory/projects/{pid}/work-items/{work_item}/session-repository"),
        )
        .await?;
    body_present(&session_repo, 200, "work item session repository")?;
    let skills = stack.get(&caller, "/web/factory/skills").await?;
    body_present(&skills, 200, "/web/factory/skills")?;

    let board = stack
        .delete(&caller, &format!("/web/factory/projects/{pid}/boards/main"))
        .await?;
    expect(&board, 404, "board delete of unknown board")?;
    has_key(&board, "error", "board delete")?;
    let intake_route = stack
        .delete(
            &caller,
            &format!("/web/factory/projects/{pid}/intake-routes/{route}"),
        )
        .await?;
    expect(&intake_route, 404, "intake route delete of unknown route")?;
    has_key(&intake_route, "error", "intake route delete")?;
    let repo = stack
        .delete(
            &caller,
            &format!("/web/factory/projects/{pid}/repositories/{repository}"),
        )
        .await?;
    expect(&repo, 404, "repository delete of unknown repository")?;
    has_key(&repo, "error", "repository delete")?;
    let sandbox = stack
        .delete(
            &caller,
            &format!("/web/factory/projects/{pid}/sandbox-envs/dev"),
        )
        .await?;
    expect(&sandbox, 404, "sandbox env delete of unknown env")?;
    has_key(&sandbox, "error", "sandbox env delete")?;
    let skill = stack
        .delete(&caller, &format!("/web/factory/projects/{pid}/skills/demo"))
        .await?;
    expect(&skill, 404, "skill delete of unknown skill")?;
    has_key(&skill, "error", "skill delete")?;
    let conn = stack
        .delete(
            &caller,
            &format!("/web/factory/projects/{pid}/source-control-connections/{connection}"),
        )
        .await?;
    expect(
        &conn,
        404,
        "source-control connection delete of unknown connection",
    )?;
    has_key(&conn, "error", "source-control connection delete")?;
    let item = stack
        .delete(&caller, &format!("/web/factory/work-items/{work_item}"))
        .await?;
    expect(&item, 404, "work item delete of unknown work item")?;
    has_key(&item, "error", "work item delete")?;

    let deleted = stack
        .delete(&caller, &format!("/web/factory/projects/{pid}"))
        .await?;
    expect(&deleted, 204, "project delete")?;
    let after = stack.get(&caller, "/web/factory/projects").await?;
    body_present(&after, 200, "projects after delete")?;
    anyhow::ensure!(
        !after.text.contains(&pid.to_string()),
        "deleted project still listed: {}",
        after.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = IGNORED]
async fn github_writes_before_reads() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();
    let pid = Uuid::new_v4();

    let posted = stack
        .post(
            &caller,
            "/web/github/pat",
            &json!({"token": "scripted-token"}),
        )
        .await?;
    expect(&posted, 200, "github pat post")?;
    has_key(&posted, "configured", "github pat post")?;
    let current = stack.get(&caller, "/web/github/pat").await?;
    expect(&current, 200, "github pat get")?;
    anyhow::ensure!(
        current.json["configured"] == json!(true),
        "pat not stored: {}",
        current.text
    );

    let commit = stack
        .post(
            &caller,
            &format!("/web/github/projects/{pid}/commit"),
            &json!({"message": "e2e"}),
        )
        .await?;
    expect(&commit, 404, "github commit for unknown project")?;
    has_key(&commit, "error", "github commit")?;
    let pr = stack
        .post(
            &caller,
            &format!("/web/github/projects/{pid}/pr"),
            &json!({"title": "e2e"}),
        )
        .await?;
    expect(&pr, 404, "github pr for unknown project")?;
    has_key(&pr, "error", "github pr")?;
    let push = stack
        .post(
            &caller,
            &format!("/web/github/projects/{pid}/push"),
            &json!({"branch": "main"}),
        )
        .await?;
    expect(&push, 404, "github push for unknown project")?;
    has_key(&push, "error", "github push")?;
    let webhook = stack
        .post(&caller, "/web/github/webhook", &json!({"action": "opened"}))
        .await?;
    expect(&webhook, 200, "github webhook")?;
    has_key(&webhook, "ok", "github webhook")?;

    let removed = stack.delete(&caller, "/web/github/pat").await?;
    expect(&removed, 200, "github pat delete")?;
    let after = stack.get(&caller, "/web/github/pat").await?;
    expect(&after, 200, "github pat get after delete")?;
    anyhow::ensure!(
        after.json["configured"] == json!(false),
        "pat still stored: {}",
        after.text
    );

    let issue = stack
        .get(&caller, &format!("/web/github/projects/{pid}/issues/1"))
        .await?;
    expect(&issue, 404, "github issue for unknown project")?;
    has_key(&issue, "error", "github issue")?;
    let pr_get = stack
        .get(&caller, &format!("/web/github/projects/{pid}/prs/1"))
        .await?;
    expect(&pr_get, 404, "github pr get for unknown project")?;
    has_key(&pr_get, "error", "github pr get")?;
    let repos = stack.get(&caller, "/web/github/repos").await?;
    body_present(&repos, 200, "/web/github/repos")?;
    let status = stack.get(&caller, "/web/github/status").await?;
    expect(&status, 200, "/web/github/status")?;
    anyhow::ensure!(
        status.json["enabled"] == json!(false),
        "github status enabled: {}",
        status.text
    );
    anyhow::ensure!(
        status.json["reason"] == json!("missing_config"),
        "github status reason: {}",
        status.text
    );
    let subs = stack.get(&caller, "/web/github/subscriptions").await?;
    body_present(&subs, 200, "/web/github/subscriptions")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = IGNORED]
async fn gitlab_writes_before_reads() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();
    let pid = Uuid::new_v4();
    let issue = Uuid::new_v4();

    let registration = stack
        .post(
            &caller,
            "/web/gitlab/projects/registration",
            &json!({"projectId": pid.to_string()}),
        )
        .await?;
    expect(
        &registration,
        404,
        "gitlab registration for unknown project",
    )?;
    has_key(&registration, "error", "gitlab registration")?;
    let webhook = stack
        .post(&caller, "/web/gitlab/webhook", &json!({"event": "test"}))
        .await?;
    expect(&webhook, 200, "gitlab webhook")?;
    has_key(&webhook, "ok", "gitlab webhook")?;

    let issue_get = stack
        .get(&caller, &format!("/web/gitlab/issues/{issue}"))
        .await?;
    expect(&issue_get, 404, "gitlab issue for unknown id")?;
    has_key(&issue_get, "error", "gitlab issue")?;
    let projects = stack.get(&caller, "/web/gitlab/projects").await?;
    body_present(&projects, 200, "/web/gitlab/projects")?;
    let pr = stack
        .get(&caller, &format!("/web/gitlab/projects/{pid}/prs/1"))
        .await?;
    expect(&pr, 404, "gitlab pr for unknown project")?;
    has_key(&pr, "error", "gitlab pr")?;
    let status = stack.get(&caller, "/web/gitlab/status").await?;
    expect(&status, 200, "/web/gitlab/status")?;
    has_key(&status, "enabled", "/web/gitlab/status")?;
    let subs = stack.get(&caller, "/web/gitlab/subscriptions").await?;
    body_present(&subs, 200, "/web/gitlab/subscriptions")?;
    let linear = stack.get(&caller, "/web/linear/status").await?;
    expect(&linear, 200, "linear status")?;
    has_key(&linear, "enabled", "linear status")?;
    let web_status = stack.get(&caller, "/web/status").await?;
    expect(&web_status, 200, "web status")?;
    anyhow::ensure!(
        web_status.json["problems"] == json!([]),
        "web status problems: {}",
        web_status.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = IGNORED]
async fn intake_writes_before_reads() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();

    let config_put = stack.put(&caller, "/web/intake/config", &json!({})).await?;
    expect(&config_put, 200, "intake config put")?;
    let config = stack.get(&caller, "/web/intake/config").await?;
    expect(&config, 200, "/web/intake/config")?;
    has_key(&config, "config", "/web/intake/config")?;

    let bindings_put = stack
        .put(
            &caller,
            "/web/intake/bindings",
            &json!({"github": {"enabled": true, "sourceIds": []}}),
        )
        .await?;
    expect(&bindings_put, 200, "intake bindings put")?;
    let bindings = stack.get(&caller, "/web/intake/bindings").await?;
    body_present(&bindings, 200, "/web/intake/bindings")?;

    let removed = stack.delete(&caller, "/web/intake/bindings").await?;
    expect(&removed, 200, "intake bindings delete")?;
    let after = stack.get(&caller, "/web/intake/bindings").await?;
    body_present(&after, 200, "/web/intake/bindings after delete")?;

    let label_routes = stack
        .put(&caller, "/web/intake/label-routes", &json!({}))
        .await?;
    error_is(
        &label_routes,
        410,
        "label_routes_removed",
        "intake label routes put",
    )?;
    let label_get = stack.get(&caller, "/web/intake/label-routes").await?;
    error_is(
        &label_get,
        410,
        "label_routes_removed",
        "intake label routes get",
    )?;

    let items = stack.get(&caller, "/web/intake/items").await?;
    body_present(&items, 200, "/web/intake/items")?;
    let sources = stack.get(&caller, "/web/intake/sources").await?;
    body_present(&sources, 200, "/web/intake/sources")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = IGNORED]
async fn voice_and_user_session_writes_before_reads() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();
    let session = Uuid::new_v4();

    let settings_put = stack
        .put(&caller, "/web/voice/settings", &json!({"provider": null}))
        .await?;
    expect(&settings_put, 200, "voice settings put")?;
    has_key(&settings_put, "selected", "voice settings put")?;
    let settings = stack.get(&caller, "/web/voice/settings").await?;
    expect(&settings, 200, "voice settings get")?;
    anyhow::ensure!(
        settings.json["selected"].is_null(),
        "voice selection not stored as cleared: {}",
        settings.text
    );
    has_key(&settings, "models", "voice settings get")?;

    let transcribe = stack
        .post(&caller, "/web/voice/transcribe", &json!({}))
        .await?;
    error_is(
        &transcribe,
        415,
        "Expected an audio recording.",
        "voice transcribe",
    )?;
    let live = stack
        .post(&caller, "/web/voice/live-session", &json!({}))
        .await?;
    body_present(&live, 200, "voice live session")?;
    has_key(&live, "mode", "voice live session")?;

    let visibility = stack
        .put(
            &caller,
            &format!("/web/user-sessions/{session}/visibility"),
            &json!({"visibility": "private"}),
        )
        .await?;
    expect(
        &visibility,
        404,
        "user session visibility for unknown session",
    )?;
    has_key(&visibility, "error", "user session visibility")?;
    let session_get = stack
        .get(&caller, &format!("/web/user-sessions/{session}"))
        .await?;
    expect(&session_get, 404, "user session get for unknown session")?;
    has_key(&session_get, "error", "user session get")?;
    let deleted = stack
        .delete(&caller, &format!("/web/user-sessions/{session}"))
        .await?;
    expect(&deleted, 404, "user session delete for unknown session")?;
    has_key(&deleted, "error", "user session delete")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = IGNORED]
async fn workspace_tree_and_files_are_called() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();
    let session = Uuid::new_v4();

    let tree = stack
        .get(
            &caller,
            &format!("/web/workspace/tree?workspacePath={session}"),
        )
        .await?;
    error_is(
        &tree,
        403,
        "Session workspace is not available",
        "workspace tree",
    )?;
    let files = stack
        .get(
            &caller,
            &format!("/web/workspace/files?workspacePath={session}"),
        )
        .await?;
    error_is(
        &files,
        403,
        "Session workspace is not available",
        "workspace files",
    )?;
    Ok(())
}
