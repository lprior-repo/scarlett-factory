use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

async fn member(stack: &Stack, name: &str) -> anyhow::Result<Caller> {
    let project = stack.project(name).await?;
    let token = stack.token(&[project]).await?;
    Ok(Caller::token(&token, project))
}

fn skill(id: &str) -> Value {
    json!({"id": id, "name": "surface-skill", "description": "first", "instructions": "Do it."})
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_skills_cover_crud_favorites_and_publish() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let stack = Stack::start_with(vec![(
        "SKILLS_BASE_DIR".into(),
        directory.path().display().to_string(),
    )])
    .await?;
    let who = member(&stack, "surface-skills").await?;
    let created = stack.post(&who, "/api/stored/skills", &skill("surface-skill")).await?;
    anyhow::ensure!(created.status == 200, "{}", created.text);
    anyhow::ensure!(created.json["id"] == "surface-skill", "{}", created.text);
    anyhow::ensure!(created.json["description"] == "first", "{}", created.text);

    let listed = stack.get(&who, "/api/stored/skills").await?;
    anyhow::ensure!(listed.status == 200, "{}", listed.text);
    anyhow::ensure!(listed.json["skills"].as_array().is_some_and(|rows| rows.iter().any(|row| row["id"] == "surface-skill")), "{}", listed.text);
    anyhow::ensure!(listed.json["total"].as_u64().unwrap_or(0) >= 1, "{}", listed.text);

    let read = stack.get(&who, "/api/stored/skills/surface-skill?status=draft").await?;
    anyhow::ensure!(read.status == 200, "{}", read.text);
    anyhow::ensure!(read.json["instructions"] == "Do it.", "{}", read.text);

    let patched = stack.call(&who, "PATCH", "/api/stored/skills/surface-skill", Some(&json!({"description": "second"}))).await?;
    anyhow::ensure!(patched.status == 200, "{}", patched.text);
    let reread = stack.get(&who, "/api/stored/skills/surface-skill?status=draft").await?;
    anyhow::ensure!(reread.json["description"] == "second", "{}", reread.text);

    let favorited = stack.put(&who, "/api/stored/skills/surface-skill/favorite", &json!({})).await?;
    anyhow::ensure!(favorited.status == 200, "{}", favorited.text);
    anyhow::ensure!(favorited.json["favorited"] == true, "{}", favorited.text);
    anyhow::ensure!(favorited.json["favoriteCount"] == 1, "{}", favorited.text);
    let after_favorite = stack.get(&who, "/api/stored/skills/surface-skill?status=draft").await?;
    anyhow::ensure!(after_favorite.json["isFavorited"] == true, "{}", after_favorite.text);

    let unfavorited = stack.delete(&who, "/api/stored/skills/surface-skill/favorite").await?;
    anyhow::ensure!(unfavorited.status == 200, "{}", unfavorited.text);
    anyhow::ensure!(unfavorited.json["favorited"] == false, "{}", unfavorited.text);
    anyhow::ensure!(unfavorited.json["favoriteCount"] == 0, "{}", unfavorited.text);

    let missing = stack.get(&who, "/api/stored/skills/surface-no-skill?status=draft").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    anyhow::ensure!(missing.json["error"] == "Stored skill with id surface-no-skill not found", "{}", missing.text);

    let duplicate = stack.post(&who, "/api/stored/skills", &skill("surface-skill")).await?;
    anyhow::ensure!(duplicate.status == 409, "{}", duplicate.text);
    anyhow::ensure!(duplicate.json["error"] == "Skill with id surface-skill already exists", "{}", duplicate.text);

    let invalid = stack.post(&who, "/api/stored/skills", &json!({"id": "surface-bad-skill", "name": "Bad", "instructions": 5})).await?;
    anyhow::ensure!(invalid.status == 400, "{}", invalid.text);

    std::fs::create_dir_all(directory.path().join("surface-published"))?;
    std::fs::write(
        directory.path().join("surface-published/SKILL.md"),
        "---\nname: surface-published\ndescription: Published skill\n---\n\nUse the skill.",
    )?;
    let published = stack
        .post(
            &who,
            "/api/stored/skills/surface-skill/publish",
            &json!({"skillPath": "surface-published"}),
        )
        .await?;
    anyhow::ensure!(published.status == 200, "{}", published.text);
    anyhow::ensure!(published.json["id"] == "surface-skill", "{}", published.text);
    anyhow::ensure!(published.json["status"] == "published", "{}", published.text);

    let outside = stack
        .post(
            &who,
            "/api/stored/skills/surface-skill/publish",
            &json!({"skillPath": "/outside/surface"}),
        )
        .await?;
    anyhow::ensure!(outside.status == 400, "{}", outside.text);

    let missing_path = stack
        .post(
            &who,
            "/api/stored/skills/surface-skill/publish",
            &json!({"skillPath": "surface-missing"}),
        )
        .await?;
    anyhow::ensure!(missing_path.status == 400, "{}", missing_path.text);

    let removed = stack.delete(&who, "/api/stored/skills/surface-skill").await?;
    anyhow::ensure!(removed.status == 200, "{}", removed.text);
    anyhow::ensure!(removed.json["success"] == true, "{}", removed.text);
    anyhow::ensure!(removed.json["message"] == "Skill surface-skill deleted successfully", "{}", removed.text);
    let gone = stack.get(&who, "/api/stored/skills/surface-skill?status=draft").await?;
    anyhow::ensure!(gone.status == 404, "{}", gone.text);
    Ok(())
}
