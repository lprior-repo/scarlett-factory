use serde_json::json;
use uuid::Uuid;

use crate::e2e_support::{Call, Caller, Stack};

fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected status {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

fn disabled(call: &Call, what: &str) -> anyhow::Result<()> {
    expect(call, 404, what)?;
    assert_eq!(call.text, "404 Not Found", "{what}");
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

fn local() -> Caller {
    Caller::local()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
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
    error_is(&removed, 404, "custom_provider_not_found", "custom provider delete")?;
    let custom = stack.get(&caller, "/web/config/custom-providers").await?;
    expect(&custom, 200, "custom providers")?;
    assert_eq!(custom.json["providers"], json!([]));
    let model = stack.get(&caller, "/web/config/default-model").await?;
    expect(&model, 200, "default model")?;
    for field in ["modelId", "defaultModelPackId"] {
        assert_eq!(model.json.get(field), Some(&serde_json::Value::Null), "{field}");
    }
    assert_eq!(model.json["modelPacks"], json!([]));
    let features = stack.get(&caller, "/web/config/features").await?;
    expect(&features, 200, "features")?;
    assert_eq!(features.json["knowledge"], true);
    assert_eq!(features.json["mcp"], false);
    sqlx::query(
        "INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at)          VALUES ($1, 'local', 'local', 'offline-fixture', 'Offline fixture', 'http://127.0.0.1:9', $2, now(), now())",
    )
    .bind(id)
    .bind(json!(["synthetic-model"]))
    .execute(stack.pool())
    .await?;
    let models = stack.get(&caller, "/web/config/models?scope=org").await?;
    expect(&models, 200, "models")?;
    assert!(models.json["models"].as_array().is_some_and(|rows| rows.iter().any(|row| {
        row["id"] == "offline-fixture/synthetic-model" && row["provider"] == "offline-fixture"
    })));
    let om = stack.get(&caller, "/web/config/om").await?;
    expect(&om, 200, "observation config")?;
    assert_eq!(om.json["config"]["observeAttachments"], false);
    let providers = stack.get(&caller, "/web/config/providers").await?;
    expect(&providers, 200, "providers")?;
    assert!(providers.json["providers"].as_array().is_some_and(|rows| rows.iter().any(|row| {
        row["provider"] == "offline-fixture" && row["custom"] == true && row["source"] == "none"
    })));
    let versions = stack.get(&caller, "/web/config/versions").await?;
    expect(&versions, 200, "versions")?;
    assert_eq!(versions.json["packages"][0]["name"], "@scarlett/code-sdk");
    for call in [&cancel, &delete_oauth, &key, &custom, &model, &features, &models, &om, &providers, &versions] {
        call.confirm();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn factory_project_writes_before_reads() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();
    let work_item = Uuid::new_v4();
    let build = Uuid::new_v4();
    let route = Uuid::new_v4();
    let repository = Uuid::new_v4();
    let connection = Uuid::new_v4();

    sqlx::raw_sql(include_str!("../../fixtures/sql/web-project-source-control-fixtures.sql"))
        .execute(stack.pool())
        .await?;
    let pid = stack.project("web-surface").await?;
    let link = "5c000000-0000-4000-8000-0000000000e1";
    let base = format!("/web/source-control/projects/{link}");
    let path = format!("{base}/settings");
    let desired = json!({"setupCommand":"make verify","teardownCommand":null});
    let saved = stack.post(&caller, &path, &desired).await?;
    let loaded = stack.get(&caller, &path).await?;
    for call in [&saved, &loaded] {
        expect(call, 200, "source-control settings")?;
        assert_eq!(call.json, desired);
    }
    let path = format!("{base}/sessions");
    let sid = Uuid::new_v4().to_string();
    let input = json!({"sessionId":sid,"branch":"feature/e2e","baseBranch":"main",
        "title":"Web surface session","visibility":"org"});
    let created = stack.post(&caller, &path, &input).await?;
    expect(&created, 200, "source-control session create")?;
    let sessions = stack.get(&caller, &path).await?;
    expect(&sessions, 200, "source-control sessions")?;
    let persisted = sessions.json["sessions"].as_array()
        .and_then(|rows| rows.iter().find(|row| row["sessionId"] == input["sessionId"]))
        .ok_or_else(|| anyhow::anyhow!("session {sid} not persisted"))?;
    let created_id = created.json["session"]["id"].as_str()
        .ok_or_else(|| anyhow::anyhow!("missing generated source-control session ID"))?;
    let session_id = Uuid::parse_str(created_id)?;
    assert!(!session_id.is_nil());
    for row in [&created.json["session"], persisted] {
        assert_eq!(row["id"], created_id);
        assert_eq!(row["factoryProjectId"], "5c000000-0000-4000-8000-0000000000c1");
        assert_eq!(row["projectRepositoryId"], link);
        for field in ["sessionId", "branch", "baseBranch", "title", "visibility"] {
            assert_eq!(row[field], input[field], "session {field}");
        }
    }
    let projects = stack.get(&caller, "/web/factory/projects").await?;
    expect(&projects, 200, "projects")?;
    let project = stack.get(&caller, &format!("/web/factory/projects/{pid}")).await?;
    expect(&project, 200, "project get")?;
    let id = pid.to_string();
    let listed = projects.json["projects"].as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
        .ok_or_else(|| anyhow::anyhow!("missing project {pid}"))?;
    for row in [listed, &project.json["project"]] {
        assert_eq!(row["id"], id);
        assert_eq!(row["name"], "web-surface");
        assert_eq!(row["orgId"], "local");
    }
    let root = format!("/web/factory/projects/{pid}");
    for (suffix, pointer, expected) in [
        ("attention", "/items", json!([])),
        ("audit", "/events", json!([])),
        ("boards", "/boards/0/id", json!("work")),
        ("boards/work", "/board/key", json!("work")),
        ("boards/work/phases?cards=true", "/boardTotal", json!(0)),
        ("daily?date=2026-01-02", "/date", json!("2026-01-02")),
        ("decisions", "/decisions", json!([])),
        ("environment", "/environment/sandbox/provider", json!("local")),
        ("goals", "/goals", json!([])),
        ("health/thresholds", "/thresholds", json!([14400,86400,259200])),
        ("intake-order", "/canEdit", json!(true)),
        ("intake-routes", "/intakeRoutes", json!([])),
        ("intake-routes/reroute", "/total", json!(0)),
        ("intake/not-routed", "/notRouted", json!([])),
        ("intake/skipped", "/skipped", json!([])),
        ("metrics", "/metrics/wipTotal", json!(0)),
        ("run-queue", "/queuedCount", json!(0)),
        ("sandbox-envs", "/envs", json!([])),
        ("session-activity", "/runningSessionIds", json!([])),
        ("session-rows", "/total", json!(0)),
        ("sessions", "/sessions", json!([])),
        ("source-control-connections", "/connections", json!([])),
        ("work-items", "/workItems", json!([])),
        ("work-items/activity?since=2026-01-01T00:00:00Z", "/total", json!(0)),
        ("work-items/filter-options", "/labels", json!([])),
        ("work-items/starters", "/review/count", json!(0)),
    ] {
        let call = stack.get(&caller, &format!("{root}/{suffix}")).await?;
        expect(&call, 200, suffix)?;
        assert_eq!(call.json.pointer(pointer), Some(&expected), "{suffix}: {}", call.text);
        call.confirm();
    }
    let feed_path = format!("{root}/feed-events");
    let response = stack.stream_response(&caller, "GET", &feed_path, None).await?;
    let feed = stack.bounded_response("GET", &feed_path, response, true).await?;
    expect(&feed, 200, "feed events")?;
    assert_eq!(feed.headers["content-type"], "text/event-stream");
    assert_eq!(feed.text, ": ping\n\n");
    feed.confirm();
    for (suffix, error) in [
        ("boards/main".to_owned(), "board_not_found"),
        ("boards/main/phases".to_owned(), "board_not_found"),
        ("environment/builds".to_owned(), "no_builds"),
        (format!("environment/builds/{build}"), "no_builds"),
        (format!("intake-routes/{route}"), "intake_route_not_found"),
        (format!("work-items/{work_item}/session-repository"), "Work item not found"),
    ] {
        let call = stack.get(&caller, &format!("{root}/{suffix}")).await?;
        error_is(&call, 404, error, &suffix)?;
    }
    let skills = stack.get(&caller, "/web/factory/skills").await?;
    expect(&skills, 200, "factory skills")?;
    assert!(skills.json["skills"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| row["name"] == "factory-plan" && row["origin"] == "bundled")
    }));

    let board = stack
        .delete(&caller, &format!("/web/factory/projects/{pid}/boards/main?expectedRevision=1"))
        .await?;
    expect(&board, 404, "board delete of unknown board")?;
    assert_eq!(board.json["error"], "board_not_found", "board delete");
    let intake_route = stack
        .delete(
            &caller,
            &format!("/web/factory/projects/{pid}/intake-routes/{route}?expectedRevision=1"),
        )
        .await?;
    expect(&intake_route, 404, "intake route delete of unknown route")?;
    assert_eq!(intake_route.json["error"], "intake_route_not_found", "intake route delete");
    let repo = stack
        .delete(
            &caller,
            &format!("/web/factory/projects/{pid}/repositories/{repository}"),
        )
        .await?;
    expect(&repo, 404, "repository delete of unknown repository")?;
    assert_eq!(repo.json["error"], "Project repository not found", "repository delete");
    let sandbox = stack
        .delete(
            &caller,
            &format!("/web/factory/projects/{pid}/sandbox-envs/E2E_MISSING"),
        )
        .await?;
    expect(&sandbox, 404, "sandbox env delete of unknown env")?;
    assert_eq!(sandbox.json["error"], "Variable not found", "sandbox env delete");
    let skill = stack
        .delete(&caller, &format!("/web/factory/projects/{pid}/skills/demo"))
        .await?;
    expect(&skill, 404, "skill delete of unknown skill")?;
    assert_eq!(skill.json["error"], "not_found", "skill delete");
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
    assert_eq!(conn.json["error"], "Source-control connection not found", "source-control connection delete");
    let item = stack
        .delete(&caller, &format!("/web/factory/work-items/{work_item}"))
        .await?;
    expect(&item, 404, "work item delete of unknown work item")?;
    assert_eq!(item.json["error"], "Work item not found", "work item delete");

    let deleted = stack
        .delete(&caller, &format!("/web/factory/projects/{pid}"))
        .await?;
    expect(&deleted, 204, "project delete")?;
    let after = stack.get(&caller, "/web/factory/projects").await?;
    expect(&after, 200, "projects after delete")?;
    let remaining = after.json["projects"].as_array()
        .ok_or_else(|| anyhow::anyhow!("missing projects after delete"))?;
    assert!(remaining.iter().all(|row| row["id"] != id));
    assert!(remaining.iter().any(|row| row["id"] == "5c000000-0000-4000-8000-0000000000c1"));
    let missing = stack.get(&caller, &format!("/web/factory/projects/{pid}")).await?;
    error_is(&missing, 404, "Project not found", "deleted project")?;
    for call in [&saved, &loaded, &created, &sessions, &projects, &project, &skills, &deleted, &after] {
        call.confirm();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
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
    assert_eq!(posted.json["configured"], true);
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
    assert_eq!(commit.json["error"], "Project repository not found", "github commit");
    let pr = stack
        .post(
            &caller,
            &format!("/web/github/projects/{pid}/pr"),
            &json!({"title": "e2e"}),
        )
        .await?;
    expect(&pr, 404, "github pr for unknown project")?;
    assert_eq!(pr.json["error"], "Project repository not found", "github pr");
    let push = stack
        .post(
            &caller,
            &format!("/web/github/projects/{pid}/push"),
            &json!({"branch": "main"}),
        )
        .await?;
    expect(&push, 404, "github push for unknown project")?;
    assert_eq!(push.json["error"], "Project repository not found", "github push");
    let webhook = stack
        .post(&caller, "/web/github/webhook", &json!({"action": "opened"}))
        .await?;
    disabled(&webhook, "unconfigured github webhook")?;

    let removed = stack.delete(&caller, "/web/github/pat").await?;
    expect(&removed, 200, "github pat delete")?;
    assert_eq!(removed.json["configured"], false);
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
    error_is(&issue, 503, "github_not_configured", "github issue")?;
    let pr_get = stack
        .get(&caller, &format!("/web/github/projects/{pid}/prs/1"))
        .await?;
    error_is(&pr_get, 503, "github_not_configured", "github pr")?;
    let repos = stack.get(&caller, "/web/github/repos").await?;
    expect(&repos, 200, "github repos")?;
    assert_eq!(repos.json["repos"], json!([]));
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
    let subs = stack.get(&caller, "/web/github/subscriptions?sessionId=e2e&threadId=thread").await?;
    expect(&subs, 200, "github subscriptions")?;
    assert_eq!(subs.json["subscriptions"], json!([]));
    for call in [&posted, &current, &removed, &after, &repos, &status, &subs] {
        call.confirm();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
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
    disabled(&registration, "gitlab registration")?;
    let webhook = stack.post(&caller, "/web/gitlab/webhook", &json!({"event":"test"})).await?;
    error_is(&webhook, 401, "unauthorized", "gitlab webhook")?;
    assert_eq!(webhook.json["message"], "GitLab webhook secret is not configured");
    for path in [
        format!("/web/gitlab/issues/{issue}"),
        "/web/gitlab/projects".to_owned(),
        format!("/web/gitlab/projects/{pid}/prs/1"),
        "/web/gitlab/status".to_owned(),
        "/web/gitlab/subscriptions".to_owned(),
    ] {
        let call = stack.get(&caller, &path).await?;
        disabled(&call, &path)?;
    }
    let linear = stack.get(&caller, "/web/linear/status").await?;
    expect(&linear, 200, "linear status")?;
    assert_eq!(linear.json["enabled"], false);
    assert_eq!(linear.json["connected"], false);
    assert_eq!(linear.json["reason"], "missing_config");
    let web_status = stack.get(&caller, "/web/status").await?;
    expect(&web_status, 200, "web status")?;
    anyhow::ensure!(
        web_status.json["problems"] == json!([]),
        "web status problems: {}",
        web_status.text
    );
    for call in [&linear, &web_status] {
        call.confirm();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn intake_writes_before_reads() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();

    let pid = stack.project("intake-target").await?.to_string();
    let source = Uuid::new_v4().to_string();
    let config = json!({"github":{"enabled":true,"sourceIds":[source]}});
    let saved = stack.put(&caller, "/web/intake/config", &config).await?;
    let loaded = stack.get(&caller, "/web/intake/config").await?;
    for call in [&saved, &loaded] {
        expect(call, 200, "intake config")?;
        assert_eq!(call.json["config"]["github"], config["github"]);
    }
    saved.confirm();
    loaded.confirm();
    let path = "/web/intake/bindings";
    let binding = json!({"integrationId":"github","sourceId":source,"factoryProjectId":pid});
    let saved = stack.put(&caller, path, &binding).await?;
    let loaded = stack.get(&caller, path).await?;
    for call in [&saved, &loaded] {
        expect(call, 200, "intake binding")?;
        assert_eq!(call.json["bindings"].as_array().map(Vec::len), Some(1));
        let row = &call.json["bindings"][0];
        assert_eq!(row["integrationId"], "github");
        assert_eq!(row["sourceId"], source);
        assert_eq!(row["factoryProjectId"], pid);
    }
    let target = format!("{path}?integrationId=github&sourceId={source}&factoryProjectId={pid}");
    let removed = stack.delete(&caller, &target).await?;
    let after = stack.get(&caller, path).await?;
    for call in [&removed, &after] {
        expect(call, 200, "intake binding removal")?;
        assert_eq!(call.json["bindings"], json!([]));
    }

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
    expect(&items, 200, "intake items")?;
    assert_eq!(items.json["items"], json!([]));
    let sources = stack.get(&caller, "/web/intake/sources").await?;
    expect(&sources, 200, "intake sources")?;
    assert_eq!(sources.json["sources"], json!([]));
    for call in [&saved, &loaded, &removed, &after, &items, &sources] {
        call.confirm();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn voice_and_user_session_writes_before_reads() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = local();
    let session = Uuid::new_v4();

    let choice = json!({"provider":"groq","model":"whisper-large-v3"});
    let clear = json!({"provider":null});
    for (input, selected) in [(&choice, &choice), (&clear, &serde_json::Value::Null)] {
        let put = stack.put(&caller, "/web/voice/settings", input).await?;
        let get = stack.get(&caller, "/web/voice/settings").await?;
        for call in [&put, &get] {
            expect(call, 200, "voice settings")?;
            assert_eq!(call.json.get("selected"), Some(selected));
            assert!(call.json["models"].as_array().is_some_and(|models| {
                models.iter().any(|m| m["provider"] == "groq" && m["model"] == "whisper-large-v3")
            }));
        }
        put.confirm();
        get.confirm();
    }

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
    expect(&live, 200, "voice live session")?;
    assert_eq!(live.json["mode"], "batch");
    live.confirm();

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
    assert_eq!(visibility.json["error"], "Session not found", "user session visibility");
    let session_get = stack
        .get(&caller, &format!("/web/user-sessions/{session}"))
        .await?;
    expect(&session_get, 404, "user session get for unknown session")?;
    assert_eq!(session_get.json["error"], "Session not found", "user session get");
    let deleted = stack
        .delete(&caller, &format!("/web/user-sessions/{session}"))
        .await?;
    expect(&deleted, 404, "user session delete for unknown session")?;
    assert_eq!(deleted.json["error"], "Session not found", "user session delete");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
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
