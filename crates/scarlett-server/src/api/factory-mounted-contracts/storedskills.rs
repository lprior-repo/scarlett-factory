use super::*;
use std::fs;
use std::path::PathBuf;

struct SkillDirectory(PathBuf);

impl Drop for SkillDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn skill_directory() -> TestResult<SkillDirectory> {
    let root = PathBuf::from(std::env::var_os("SKILLS_BASE_DIR").ok_or("missing SKILLS_BASE_DIR")?);
    let path = tempfile::Builder::new()
        .prefix("stored-skill-")
        .tempdir_in(root)?
        .keep();
    Ok(SkillDirectory(path))
}

async fn run_with_skills_base(name: &str) -> TestResult {
    let (_, module) = module_path!()
        .split_once("::")
        .ok_or("missing module path")?;
    let test = format!("{module}::{name}");
    let base = tempfile::Builder::new().prefix("skills-base-").tempdir()?;
    let output = tokio::process::Command::new(std::env::current_exe()?)
        .args(["--exact", &test, "--nocapture"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").ok_or("missing PATH")?)
        .env("SKILLS_BASE_DIR", base.path())
        .env("SCARLETT_STORED_SKILLS_CONTRACT", name)
        .env("SCARLETT_SKIP_DOTENV", "true")
        .env("SCARLETT_OFFLINE", "true")
        .output()
        .await?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
    Ok(())
}

fn skill_input(id: &str, name: &str, author_id: &str, visibility: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "description": format!("{name} description"),
        "instructions": format!("{name} instructions"),
        "authorId": author_id,
        "visibility": visibility,
        "metadata": {"workspace": "alpha"}
    })
}

#[tokio::test]
async fn stored_skill_crud_filters_visibility_and_survives_router_reload() -> TestResult {
    let name = "stored_skill_crud_filters_visibility_and_survives_router_reload";
    if std::env::var("SCARLETT_STORED_SKILLS_CONTRACT").as_deref() != Ok(name) {
        return run_with_skills_base(name).await;
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (created_status, created) = send(
        &router,
        Method::POST,
        "/api/stored/skills",
        Some(skill_input(
            "private-owned",
            "Owned Skill",
            "forged-owner",
            "private",
        )),
    )
    .await?;
    assert_eq!(created_status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], "private-owned");
    assert_eq!(created["status"], "draft");
    assert_eq!(created["metadata"]["workspace"], "alpha");
    assert_eq!(created["authorId"], "local");
    assert_eq!(created["visibility"], "private");
    assert!(created.get("resolvedVersionId").is_none());
    assert!(created.get("activeVersionId").is_none());
    assert!(created.get("license").is_none());

    let (public_status, public) = send(
        &router,
        Method::POST,
        "/api/stored/skills",
        Some(skill_input(
            "public-peer",
            "Peer Skill",
            "forged-owner",
            "public",
        )),
    )
    .await?;
    assert_eq!(public_status, StatusCode::OK, "{public}");
    assert_eq!(public["authorId"], "local");

    let (draft_status, drafts) = send(
        &router,
        Method::GET,
        "/api/stored/skills?status=draft",
        None,
    )
    .await?;
    assert_eq!(draft_status, StatusCode::OK, "{drafts}");
    assert_eq!(drafts["total"], 2, "{drafts}");
    assert_eq!(drafts["skills"].as_array().map(Vec::len), Some(2));
    assert!(
        drafts["skills"]
            .as_array()
            .is_some_and(|skills| { skills.iter().all(|skill| skill["status"] == json!("draft")) })
    );
    let (published_status, published) = send(
        &router,
        Method::GET,
        "/api/stored/skills?status=published",
        None,
    )
    .await?;
    assert_eq!(published_status, StatusCode::OK, "{published}");
    assert_eq!(published["total"], 0, "{published}");
    assert_eq!(published["skills"], json!([]));

    for (visibility, expected_id) in [("private", "private-owned"), ("public", "public-peer")] {
        let path = format!("/api/stored/skills?visibility={visibility}");
        let (status, body) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], 1, "{visibility}: {body}");
        assert_eq!(body["skills"][0]["id"], expected_id);
    }
    let (scoped_status, scoped) = send(
        &router,
        Method::GET,
        "/api/stored/skills?authorId=forged-owner&visibility=private&status=draft",
        None,
    )
    .await?;
    assert_eq!(scoped_status, StatusCode::OK, "{scoped}");
    assert_eq!(scoped["total"], 0);
    assert_eq!(scoped["skills"], json!([]));
    let (foreign_owner_status, foreign_owner) = send(
        &router,
        Method::GET,
        "/api/stored/skills?authorId=someone-else",
        None,
    )
    .await?;
    assert_eq!(foreign_owner_status, StatusCode::OK, "{foreign_owner}");
    assert_eq!(foreign_owner["total"], 0, "{foreign_owner}");
    let (empty_author_status, empty_author) =
        send(&router, Method::GET, "/api/stored/skills?authorId=", None).await?;
    assert_eq!(empty_author_status, StatusCode::OK, "{empty_author}");
    assert_eq!(empty_author["total"], 2, "{empty_author}");
    let (status, filtered) = send(
        &router,
        Method::GET,
        "/api/stored/skills?metadata=%7B%22workspace%22%3A%22beta%22%7D",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(filtered["total"], 0);

    let (patched_status, patched) = send(
        &router,
        Method::PATCH,
        "/api/stored/skills/private-owned",
        Some(json!({"description": "Revised description", "license": "MIT"})),
    )
    .await?;
    assert_eq!(patched_status, StatusCode::OK, "{patched}");
    assert_eq!(patched["description"], "Revised description");
    assert_eq!(patched["metadata"]["workspace"], "alpha");
    assert!(patched.get("resolvedVersionId").is_none());
    assert_eq!(patched["license"], "MIT");
    let patched_active_version = sqlx::query_scalar::<_, String>(
        r#"SELECT "activeVersionId" FROM scarlett_skills WHERE id='private-owned'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(patched["activeVersionId"], patched_active_version);

    let reloaded_router = router_for(&fx).await?;
    let (reloaded_status, reloaded) = send(
        &reloaded_router,
        Method::GET,
        "/api/stored/skills/private-owned",
        None,
    )
    .await?;
    assert_eq!(reloaded_status, StatusCode::OK, "{reloaded}");
    assert_eq!(reloaded["description"], "Revised description");
    assert_eq!(reloaded["resolvedVersionId"], patched["activeVersionId"]);
    assert_eq!(reloaded["license"], "MIT");
    assert_eq!(reloaded["metadata"]["workspace"], "alpha");

    let (deleted_status, deleted) = send(
        &reloaded_router,
        Method::DELETE,
        "/api/stored/skills/private-owned",
        None,
    )
    .await?;
    assert_eq!(deleted_status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["success"], true);
    let (missing_status, missing) = send(
        &reloaded_router,
        Method::GET,
        "/api/stored/skills/private-owned",
        None,
    )
    .await?;
    assert_eq!(missing_status, StatusCode::NOT_FOUND, "{missing}");
    let (peer_status, peer) = send(
        &reloaded_router,
        Method::GET,
        "/api/stored/skills/public-peer",
        None,
    )
    .await?;
    assert_eq!(peer_status, StatusCode::OK, "{peer}");
    assert_eq!(peer["id"], "public-peer");
    Ok(())
}

#[tokio::test]
async fn stored_skill_rejects_malformed_config_without_writes() -> TestResult {
    let name = "stored_skill_rejects_malformed_config_without_writes";
    if std::env::var("SCARLETT_STORED_SKILLS_CONTRACT").as_deref() != Ok(name) {
        return run_with_skills_base(name).await;
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for body in [
        json!({"name":"Extra property","description":"d","instructions":"i","unexpected":true}),
        json!({"name":"Malformed source","description":"d","instructions":"i","source":{"type":"external","packagePath":"pkg","extra":true}}),
        json!({"name":"Malformed references","description":"d","instructions":"i","references":[2]}),
        json!({"name":"Malformed metadata","description":"d","instructions":"i","metadata":[]}),
        json!({"name":"Malformed tree","description":"d","instructions":"i","files":[{"name":"folder","type":"folder","children":[{"name":"nested","type":"file","unexpected":true}]}]}),
    ] {
        let (status, _) = send(&router, Method::POST, "/api/stored/skills", Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let stored_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_skills")
        .fetch_one(&fx.pool)
        .await?;
    let version_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_skill_versions")
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(stored_count, 0);
    assert_eq!(version_count, 0);

    let mut valid_input = skill_input("schema-check", "Schema Check", "forged", "private");
    valid_input["compatibility"] = json!({"runtime": ["custom"]});
    valid_input["license"] = json!("Apache-2.0");
    let (created_status, created) = send(
        &router,
        Method::POST,
        "/api/stored/skills",
        Some(valid_input),
    )
    .await?;
    assert_eq!(created_status, StatusCode::OK, "{created}");
    assert_eq!(created["compatibility"], json!({"runtime": ["custom"]}));
    assert_eq!(created["license"], "Apache-2.0");
    for body in [
        json!({"unexpected":true}),
        json!({"source":{"type":"local","projectPath":"project","extra":true}}),
        json!({"references":["valid",2]}),
        json!({"metadata":[]} ),
        json!({"files":[{"name":"folder","type":"folder","children":[{"name":"nested","type":"file","unexpected":true}]}]}),
    ] {
        let (status, _) = send(
            &router,
            Method::PATCH,
            "/api/stored/skills/schema-check",
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (unchanged_status, unchanged) = send(
        &router,
        Method::GET,
        "/api/stored/skills/schema-check",
        None,
    )
    .await?;
    assert_eq!(unchanged_status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["license"], "Apache-2.0");
    let stored_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_skills")
        .fetch_one(&fx.pool)
        .await?;
    let version_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_skill_versions")
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(stored_count, 1);
    assert_eq!(version_count, 1);
    Ok(())
}

#[tokio::test]
async fn stored_skill_patch_author_and_visibility_transitions_are_authorized_and_atomic()
-> TestResult {
    let name = "stored_skill_patch_author_and_visibility_transitions_are_authorized_and_atomic";
    if std::env::var("SCARLETT_STORED_SKILLS_CONTRACT").as_deref() != Ok(name) {
        return run_with_skills_base(name).await;
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (created_status, created) = send(
        &router,
        Method::POST,
        "/api/stored/skills",
        Some(skill_input(
            "skill-transition",
            "Transition Skill",
            "forged",
            "private",
        )),
    )
    .await?;
    assert_eq!(created_status, StatusCode::OK, "{created}");
    assert_eq!(created["authorId"], "local");
    assert_eq!(created["visibility"], "private");
    sqlx::query("UPDATE scarlett_skills SET \"authorId\"='other-user' WHERE id='skill-transition'")
        .execute(&fx.pool)
        .await?;
    let (foreign_patch_status, _) = send(
        &router,
        Method::PATCH,
        "/api/stored/skills/skill-transition",
        Some(json!({"description":"not authorized"})),
    )
    .await?;
    assert_eq!(foreign_patch_status, StatusCode::NOT_FOUND);
    let foreign_description = sqlx::query_scalar::<_, String>(
        r#"SELECT v.description FROM scarlett_skill_versions v WHERE v."skillId"='skill-transition' ORDER BY v."versionNumber" DESC LIMIT 1"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(foreign_description, "Transition Skill description");
    sqlx::query("UPDATE scarlett_skills SET \"authorId\"='local' WHERE id='skill-transition'")
        .execute(&fx.pool)
        .await?;

    for (body, expected_status) in [
        (json!({"authorId":"forged-owner"}), StatusCode::BAD_REQUEST),
        (json!({"visibility":"unlisted"}), StatusCode::BAD_REQUEST),
    ] {
        let (status, _) = send(
            &router,
            Method::PATCH,
            "/api/stored/skills/skill-transition",
            Some(body),
        )
        .await?;
        assert_eq!(status, expected_status);
    }
    let (status, unchanged) = send(
        &router,
        Method::GET,
        "/api/stored/skills/skill-transition",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["authorId"], "local");
    assert_eq!(unchanged["visibility"], "private");
    assert_eq!(unchanged["description"], created["description"]);
    let timestamp_sql = r#"SELECT to_char("updatedAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US') FROM scarlett_skills WHERE id='skill-transition'"#;
    let unchanged_updated_at: String = sqlx::query_scalar(timestamp_sql)
        .fetch_one(&fx.pool)
        .await?;
    let (replayed_status, replayed) = send(
        &router,
        Method::PATCH,
        "/api/stored/skills/skill-transition",
        Some(json!({"description":"Transition Skill description"})),
    )
    .await?;
    assert_eq!(replayed_status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed, created);
    let replayed_updated_at: String = sqlx::query_scalar(timestamp_sql)
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(replayed_updated_at, unchanged_updated_at);

    let (public_status, public) = send(
        &router,
        Method::PATCH,
        "/api/stored/skills/skill-transition",
        Some(json!({"visibility":"public"})),
    )
    .await?;
    assert_eq!(public_status, StatusCode::OK, "{public}");
    assert_eq!(public["visibility"], "public");
    let public_updated_at: String = sqlx::query_scalar(timestamp_sql)
        .fetch_one(&fx.pool)
        .await?;
    let (unowned_private_status, _) = send(
        &router,
        Method::PATCH,
        "/api/stored/skills/skill-transition",
        Some(json!({"authorId":null,"visibility":"private","description":"must not persist"})),
    )
    .await?;
    assert_eq!(unowned_private_status, StatusCode::BAD_REQUEST);
    let (after_rejected_release_status, after_rejected_release) = send(
        &router,
        Method::GET,
        "/api/stored/skills/skill-transition",
        None,
    )
    .await?;
    assert_eq!(
        after_rejected_release_status,
        StatusCode::OK,
        "{after_rejected_release}"
    );
    assert_eq!(after_rejected_release["authorId"], "local");
    assert_eq!(after_rejected_release["visibility"], "public");
    assert_eq!(
        after_rejected_release["description"],
        "Transition Skill description"
    );
    assert_eq!(
        after_rejected_release["resolvedVersionId"],
        unchanged["resolvedVersionId"]
    );
    let still_unchanged_updated_at: String = sqlx::query_scalar(timestamp_sql)
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(still_unchanged_updated_at, public_updated_at);
    let (unowned_public_status, unowned_public) = send(
        &router,
        Method::PATCH,
        "/api/stored/skills/skill-transition",
        Some(json!({"authorId":null})),
    )
    .await?;
    assert_eq!(unowned_public_status, StatusCode::OK, "{unowned_public}");
    assert!(unowned_public.get("authorId").is_none());
    assert_eq!(unowned_public["visibility"], "public");
    let (reclaimed_status, reclaimed) = send(
        &router,
        Method::PATCH,
        "/api/stored/skills/skill-transition",
        Some(json!({"authorId":"local","visibility":"private"})),
    )
    .await?;
    assert_eq!(reclaimed_status, StatusCode::OK, "{reclaimed}");
    assert_eq!(reclaimed["authorId"], "local");
    assert_eq!(reclaimed["visibility"], "private");
    Ok(())
}

#[tokio::test]
async fn stored_skill_delete_removes_versions_and_all_favorites_together() -> TestResult {
    let name = "stored_skill_delete_removes_versions_and_all_favorites_together";
    if std::env::var("SCARLETT_STORED_SKILLS_CONTRACT").as_deref() != Ok(name) {
        return run_with_skills_base(name).await;
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (created_status, created) = send(
        &router,
        Method::POST,
        "/api/stored/skills",
        Some(skill_input(
            "skill-delete",
            "Delete Skill",
            "forged",
            "private",
        )),
    )
    .await?;
    assert_eq!(created_status, StatusCode::OK, "{created}");
    let (foreign_status, foreign_public) = send(
        &router,
        Method::POST,
        "/api/stored/skills",
        Some(skill_input(
            "foreign-public-skill",
            "Foreign Public",
            "local",
            "public",
        )),
    )
    .await?;
    assert_eq!(foreign_status, StatusCode::OK, "{foreign_public}");
    sqlx::query(
        "UPDATE scarlett_skills SET \"authorId\"='other-user' WHERE id='foreign-public-skill'",
    )
    .execute(&fx.pool)
    .await?;
    let (foreign_read_status, foreign_read) = send(
        &router,
        Method::GET,
        "/api/stored/skills/foreign-public-skill",
        None,
    )
    .await?;
    assert_eq!(foreign_read_status, StatusCode::OK, "{foreign_read}");
    assert_eq!(foreign_read["visibility"], "public");
    let (foreign_patch_status, _) = send(
        &router,
        Method::PATCH,
        "/api/stored/skills/foreign-public-skill",
        Some(json!({"description":"unauthorized mutation"})),
    )
    .await?;
    assert_eq!(foreign_patch_status, StatusCode::NOT_FOUND);
    let (foreign_delete_status, _) = send(
        &router,
        Method::DELETE,
        "/api/stored/skills/foreign-public-skill",
        None,
    )
    .await?;
    assert_eq!(foreign_delete_status, StatusCode::NOT_FOUND);
    let foreign_state = sqlx::query_as::<_, (String, String, i64)>(
        r#"SELECT s."authorId", s.visibility, (SELECT COUNT(*) FROM scarlett_skill_versions v WHERE v."skillId"=s.id) FROM scarlett_skills s WHERE s.id='foreign-public-skill'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        foreign_state,
        ("other-user".to_owned(), "public".to_owned(), 1)
    );

    let (patched_status, patched) = send(
        &router,
        Method::PATCH,
        "/api/stored/skills/skill-delete",
        Some(json!({"description":"Second version"})),
    )
    .await?;
    assert_eq!(patched_status, StatusCode::OK, "{patched}");
    assert!(patched["activeVersionId"].is_string());
    assert_eq!(patched["description"], "Second version");
    let (favorite_status, favorite) = send(
        &router,
        Method::PUT,
        "/api/stored/skills/skill-delete/favorite",
        None,
    )
    .await?;
    assert_eq!(favorite_status, StatusCode::OK, "{favorite}");
    assert_eq!(favorite["favoriteCount"], 1);
    sqlx::query(
        r#"INSERT INTO scarlett_favorites ("userId","entityType","entityId","createdAt") VALUES ('other-user','skill','skill-delete',now())"#,
    )
    .execute(&fx.pool)
    .await?;
    let before_versions = sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM scarlett_skill_versions WHERE "skillId"='skill-delete'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(before_versions, 2);
    sqlx::query("UPDATE scarlett_skills SET \"authorId\"='other-user' WHERE id='skill-delete'")
        .execute(&fx.pool)
        .await?;
    let (unauthorized_delete_status, _) = send(
        &router,
        Method::DELETE,
        "/api/stored/skills/skill-delete",
        None,
    )
    .await?;
    assert_eq!(unauthorized_delete_status, StatusCode::NOT_FOUND);
    let preserved = sqlx::query_scalar::<_, i64>(
        r#"SELECT (SELECT COUNT(*) FROM scarlett_skill_versions WHERE "skillId"='skill-delete') + (SELECT COUNT(*) FROM scarlett_favorites WHERE "entityType"='skill' AND "entityId"='skill-delete')"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(preserved, 4);
    sqlx::query("UPDATE scarlett_skills SET \"authorId\"='local' WHERE id='skill-delete'")
        .execute(&fx.pool)
        .await?;

    sqlx::query(
        "CREATE OR REPLACE FUNCTION reject_skill_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected skill deletion failure'; END $$",
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER reject_skill_version_cleanup BEFORE DELETE ON scarlett_skill_versions FOR EACH ROW WHEN (OLD.\"skillId\" = 'skill-delete') EXECUTE FUNCTION reject_skill_delete()",
    )
    .execute(&fx.pool)
    .await?;
    let (failed_delete_status, _) = send(
        &router,
        Method::DELETE,
        "/api/stored/skills/skill-delete",
        None,
    )
    .await?;
    assert_eq!(failed_delete_status, StatusCode::INTERNAL_SERVER_ERROR);
    let rolled_back = sqlx::query_as::<_, (i64, i64, i64)>(
        r#"SELECT (SELECT COUNT(*) FROM scarlett_skills WHERE id='skill-delete'), (SELECT COUNT(*) FROM scarlett_skill_versions WHERE "skillId"='skill-delete'), (SELECT COUNT(*) FROM scarlett_favorites WHERE "entityType"='skill' AND "entityId"='skill-delete')"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(rolled_back, (1, 2, 2));
    sqlx::query("DROP TRIGGER reject_skill_version_cleanup ON scarlett_skill_versions")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP FUNCTION reject_skill_delete()")
        .execute(&fx.pool)
        .await?;

    let (deleted_status, deleted) = send(
        &router,
        Method::DELETE,
        "/api/stored/skills/skill-delete",
        None,
    )
    .await?;
    assert_eq!(deleted_status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["success"], true);
    let skill_count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM scarlett_skills WHERE id='skill-delete'",
    )
    .fetch_one(&fx.pool)
    .await?;
    let version_count = sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM scarlett_skill_versions WHERE "skillId"='skill-delete'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    let favorite_count = sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM scarlett_favorites WHERE "entityType"='skill' AND "entityId"='skill-delete'"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!((skill_count, version_count, favorite_count), (0, 0, 0));
    let (repeat_status, _) = send(
        &router,
        Method::DELETE,
        "/api/stored/skills/skill-delete",
        None,
    )
    .await?;
    assert_eq!(repeat_status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn stored_skill_publish_serializes_with_delete() -> TestResult {
    let name = "stored_skill_publish_serializes_with_delete";
    if std::env::var("SCARLETT_STORED_SKILLS_CONTRACT").as_deref() != Ok(name) {
        return run_with_skills_base(name).await;
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (created_status, created) = send(
        &router,
        Method::POST,
        "/api/stored/skills",
        Some(skill_input(
            "publish-delete-race",
            "Race Skill",
            "local",
            "private",
        )),
    )
    .await?;
    assert_eq!(created_status, StatusCode::OK, "{created}");
    let directory = skill_directory()?;
    fs::write(
        directory.0.join("SKILL.md"),
        "---\nname: Race Skill\ndescription: published race\n---\nRace instructions.",
    )?;

    let mut blocker = fx.pool.begin().await?;
    sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM scarlett_skills WHERE id='publish-delete-race' FOR UPDATE"#,
    )
    .fetch_one(&mut *blocker)
    .await?;
    let delete_router = router.clone();
    let delete = tokio::spawn(async move {
        send(
            &delete_router,
            Method::DELETE,
            "/api/stored/skills/publish-delete-race",
            None,
        )
        .await
        .map_err(|error| error.to_string())
    });
    let wait_for_lockers = async {
        loop {
            let blocked: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE '%scarlett_skills%' AND query LIKE '%FOR UPDATE%'"#,
            )
            .fetch_one(&fx.pool)
            .await?;
            if blocked >= 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        Ok::<_, sqlx::Error>(())
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), wait_for_lockers).await??;

    let publish_router = router.clone();
    let skill_path = directory.0.to_string_lossy().into_owned();
    let publish = tokio::spawn(async move {
        send(
            &publish_router,
            Method::POST,
            "/api/stored/skills/publish-delete-race/publish",
            Some(json!({"skillPath":skill_path})),
        )
        .await
        .map_err(|error| error.to_string())
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let blocked: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM pg_stat_activity WHERE wait_event_type='Lock' AND query LIKE '%scarlett_skills%' AND query LIKE '%FOR UPDATE%'"#,
            )
            .fetch_one(&fx.pool)
            .await?;
            if blocked >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await??;
    blocker.commit().await?;

    let (delete_status, delete_body) = delete
        .await
        .map_err(std::io::Error::other)?
        .map_err(std::io::Error::other)?;
    assert_eq!(delete_status, StatusCode::OK, "{delete_body}");
    let (publish_status, publish_body) = publish
        .await
        .map_err(std::io::Error::other)?
        .map_err(std::io::Error::other)?;
    assert_eq!(publish_status, StatusCode::NOT_FOUND, "{publish_body}");
    let remaining = sqlx::query_as::<_, (i64, i64)>(
        r#"SELECT (SELECT COUNT(*) FROM scarlett_skills WHERE id='publish-delete-race'), (SELECT COUNT(*) FROM scarlett_skill_versions WHERE "skillId"='publish-delete-race')"#,
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(remaining, (0, 0));
    Ok(())
}

#[tokio::test]
async fn stored_skill_publish_snapshots_files_and_favorite_toggles_are_idempotent() -> TestResult {
    let name = "stored_skill_publish_snapshots_files_and_favorite_toggles_are_idempotent";
    if std::env::var("SCARLETT_STORED_SKILLS_CONTRACT").as_deref() != Ok(name) {
        return run_with_skills_base(name).await;
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (created_status, created) = send(
        &router,
        Method::POST,
        "/api/stored/skills",
        Some(skill_input(
            "published-skill",
            "Draft Skill",
            "local",
            "private",
        )),
    )
    .await?;
    assert_eq!(created_status, StatusCode::OK, "{created}");

    let directory = skill_directory()?;
    fs::write(
        directory.0.join("SKILL.md"),
        "---\nname: Published Skill\ndescription: Filesystem description\n---\nFilesystem instructions.",
    )?;
    fs::create_dir(directory.0.join("references"))?;
    fs::write(
        directory.0.join("references/guide.md"),
        "Reference content from the published directory.",
    )?;
    let (publish_status, published) = send(
        &router,
        Method::POST,
        "/api/stored/skills/published-skill/publish",
        Some(json!({"skillPath": directory.0.to_string_lossy()})),
    )
    .await?;
    assert_eq!(publish_status, StatusCode::OK, "{published}");
    assert_eq!(published["status"], "published");
    assert_eq!(published["name"], "Published Skill");
    assert_eq!(published["description"], "Filesystem description");
    assert_eq!(published["instructions"], "Filesystem instructions.");
    assert_eq!(published["references"], json!(["guide.md"]));
    assert!(published["resolvedVersionId"].is_string());
    let skill_blob_hash = published["tree"]["entries"]["SKILL.md"]["blobHash"]
        .as_str()
        .ok_or("published manifest omitted SKILL.md hash")?;
    let skill_blob =
        sqlx::query_scalar::<_, String>("SELECT content FROM scarlett_skill_blobs WHERE hash=$1")
            .bind(skill_blob_hash)
            .fetch_one(&fx.pool)
            .await?;
    assert!(skill_blob.contains("Filesystem instructions."));
    let guide_blob_hash = published["tree"]["entries"]["references/guide.md"]["blobHash"]
        .as_str()
        .ok_or("published manifest omitted reference hash")?;
    let guide_blob =
        sqlx::query_scalar::<_, String>("SELECT content FROM scarlett_skill_blobs WHERE hash=$1")
            .bind(guide_blob_hash)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(
        guide_blob,
        "Reference content from the published directory."
    );

    let reloaded_router = router_for(&fx).await?;
    let (reload_status, reloaded) = send(
        &reloaded_router,
        Method::GET,
        "/api/stored/skills/published-skill",
        None,
    )
    .await?;
    assert_eq!(reload_status, StatusCode::OK, "{reloaded}");
    assert_eq!(reloaded["status"], "published");
    assert_eq!(
        reloaded["tree"]["entries"]["references/guide.md"]["blobHash"],
        guide_blob_hash
    );

    let (favorite_status, favorite) = send(
        &reloaded_router,
        Method::PUT,
        "/api/stored/skills/published-skill/favorite",
        None,
    )
    .await?;
    assert_eq!(favorite_status, StatusCode::OK, "{favorite}");
    assert_eq!(favorite["favorited"], true);
    assert_eq!(favorite["favoriteCount"], 1);
    let (favorited_list_status, favorited_list) = send(
        &reloaded_router,
        Method::GET,
        "/api/stored/skills?favoritedOnly=true&status=published",
        None,
    )
    .await?;
    assert_eq!(favorited_list_status, StatusCode::OK, "{favorited_list}");
    assert_eq!(favorited_list["total"], 1);
    assert_eq!(favorited_list["skills"][0]["id"], "published-skill");
    assert_eq!(favorited_list["skills"][0]["isFavorited"], true);
    let (repeat_status, repeated) = send(
        &reloaded_router,
        Method::PUT,
        "/api/stored/skills/published-skill/favorite",
        None,
    )
    .await?;
    assert_eq!(repeat_status, StatusCode::OK, "{repeated}");
    assert_eq!(repeated, favorite);
    let (unfavorite_status, unfavorite) = send(
        &reloaded_router,
        Method::DELETE,
        "/api/stored/skills/published-skill/favorite",
        None,
    )
    .await?;
    assert_eq!(unfavorite_status, StatusCode::OK, "{unfavorite}");
    assert_eq!(unfavorite["favorited"], false);
    assert_eq!(unfavorite["favoriteCount"], 0);
    Ok(())
}
