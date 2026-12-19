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
        .env("MASTRA_SKIP_DOTENV", "true")
        .env("MASTRA_OFFLINE", "true")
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
    assert!(created["resolvedVersionId"].is_string());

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
        Some(json!({"description": "Revised description"})),
    )
    .await?;
    assert_eq!(patched_status, StatusCode::OK, "{patched}");
    assert_eq!(patched["description"], "Revised description");
    assert_eq!(patched["metadata"]["workspace"], "alpha");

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
        sqlx::query_scalar::<_, String>("SELECT content FROM mastra_skill_blobs WHERE hash=$1")
            .bind(skill_blob_hash)
            .fetch_one(&fx.pool)
            .await?;
    assert!(skill_blob.contains("Filesystem instructions."));
    let guide_blob_hash = published["tree"]["entries"]["references/guide.md"]["blobHash"]
        .as_str()
        .ok_or("published manifest omitted reference hash")?;
    let guide_blob =
        sqlx::query_scalar::<_, String>("SELECT content FROM mastra_skill_blobs WHERE hash=$1")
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
