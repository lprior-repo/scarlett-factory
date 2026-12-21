use super::*;
use std::path::PathBuf;

#[tokio::test]
async fn mounted_agent_skill_read_returns_only_assigned_published_skill_content() -> TestResult {
    let name = "mounted_agent_skill_read_returns_only_assigned_published_skill_content";
    if std::env::var("SCARLETT_ASSIGNED_SKILL_CONTRACT").as_deref() != Ok(name) {
        let (_, module) = module_path!()
            .split_once("::")
            .ok_or("missing module path")?;
        let test = format!("{module}::{name}");
        let base = tempfile::Builder::new()
            .prefix("assigned-skills-base-")
            .tempdir()?;
        let output = tokio::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &test, "--nocapture"])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").ok_or("missing PATH")?)
            .env("SKILLS_BASE_DIR", base.path())
            .env("SCARLETT_ASSIGNED_SKILL_CONTRACT", name)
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
        return Ok(());
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let assigned_id = "mounted-agentread-assigned";
    let unassigned_id = "mounted-agentread-unassigned";
    let base = PathBuf::from(std::env::var_os("SKILLS_BASE_DIR").ok_or("missing SKILLS_BASE_DIR")?);
    let temp = tempfile::Builder::new()
        .prefix("assigned-skills-")
        .tempdir_in(base)?;
    let skill_root = temp.path();
    let assigned_path = skill_root.join(assigned_id);
    let unassigned_path = skill_root.join(unassigned_id);
    std::fs::create_dir_all(assigned_path.join("references"))?;
    std::fs::create_dir_all(assigned_path.join("scripts"))?;
    std::fs::create_dir_all(assigned_path.join("assets"))?;
    std::fs::write(
        assigned_path.join("SKILL.md"),
        format!(
            "---\nname: {assigned_id}\ndescription: Stored assigned skill\n---\nInstructions actually assigned to this agent.\n"
        ),
    )?;
    std::fs::write(
        assigned_path.join("references/guide.md"),
        "Reference material\n",
    )?;
    std::fs::write(assigned_path.join("scripts/run.sh"), "#!/bin/sh\n")?;
    std::fs::write(assigned_path.join("assets/diagram.svg"), "<svg/>\n")?;
    std::fs::create_dir_all(&unassigned_path)?;
    std::fs::write(
        unassigned_path.join("SKILL.md"),
        format!(
            "---\nname: {unassigned_id}\ndescription: Unassigned skill\n---\nInstructions that must not leak to the agent.\n"
        ),
    )?;

    let mut first_version = String::new();
    for id in [assigned_id, unassigned_id] {
        let (status, skill) = send(
            &router,
            Method::POST,
            "/api/stored/skills",
            Some(json!({
                "id": id,
                "name": id,
                "description": format!("{id} description"),
                "instructions": "Initial draft instructions",
                "source": {"type":"local","projectPath":format!("skills/{id}")}
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{skill}");
        let (status, published) = send(
            &router,
            Method::POST,
            &format!("/api/stored/skills/{id}/publish"),
            Some(json!({"skillPath": skill_root.join(id).to_string_lossy()})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{published}");
        if id == assigned_id {
            first_version = published["activeVersionId"]
                .as_str()
                .ok_or("missing published version")?
                .to_owned();
        }
    }

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id": "mounted-agentread-agent",
            "name": "Assigned skill reader",
            "instructions": "Read assigned skills only.",
            "model": {"provider":"openai","name":"gpt-4o-mini"},
            "skills": {
                (assigned_id): {"description":"Agent-scoped description", "strategy":"latest"}
            },
            "autoPublish": true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let (status, skill) = send(
        &router,
        Method::GET,
        &format!("/api/agents/mounted-agentread-agent/skills/{assigned_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{skill}");
    assert_eq!(skill["name"], assigned_id);
    assert_eq!(skill["description"], "Agent-scoped description");
    assert_eq!(
        skill["instructions"],
        "Instructions actually assigned to this agent."
    );
    assert_eq!(skill["path"], assigned_id);
    assert_eq!(
        skill["source"],
        json!({"type":"local","projectPath":assigned_id})
    );
    assert_eq!(skill["references"], json!(["guide.md"]));
    assert_eq!(skill["scripts"], json!(["run.sh"]));
    assert_eq!(skill["assets"], json!(["diagram.svg"]));

    let (status, unassigned) = send(
        &router,
        Method::GET,
        &format!("/api/agents/mounted-agentread-agent/skills/{unassigned_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unassigned}");
    assert_eq!(
        unassigned,
        json!({"error":format!("Skill \"{unassigned_id}\" not found")})
    );

    let (status, path_lookup) = send(
        &router,
        Method::GET,
        &format!(
            "/api/agents/mounted-agentread-agent/skills/ignored?path={assigned_id}%2FSKILL.md"
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{path_lookup}");
    assert_eq!(
        path_lookup["instructions"],
        "Instructions actually assigned to this agent."
    );
    let (status, pinned) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":"pinned-agent","name":"Pinned agent","instructions":"Use the saved version",
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "skills":{(assigned_id):{"pin":first_version}},"autoPublish":true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{pinned}");
    std::fs::write(
        assigned_path.join("SKILL.md"),
        format!(
            "---\nname: {assigned_id}\ndescription: New description\n---\nSecond published version.\n"
        ),
    )?;
    let (status, changed) = send(
        &router,
        Method::POST,
        &format!("/api/stored/skills/{assigned_id}/publish"),
        Some(json!({"skillPath":assigned_path})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{changed}");
    let latest_path = format!("/api/agents/mounted-agentread-agent/skills/{assigned_id}");
    let pinned_path = format!("/api/agents/pinned-agent/skills/{assigned_id}");
    let (status, latest) = send(&router, Method::GET, &latest_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{latest}");
    assert_eq!(latest["instructions"], "Second published version.");
    let (status, old) = send(&router, Method::GET, &pinned_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{old}");
    assert_eq!(
        old["instructions"],
        "Instructions actually assigned to this agent."
    );
    sqlx::query(
        r#"UPDATE scarlett_skills SET "authorId"='another',visibility='private' WHERE id=$1"#,
    )
    .bind(assigned_id)
    .execute(&fx.pool)
    .await?;
    for path in [latest_path, pinned_path] {
        let (status, hidden) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
        assert_eq!(
            hidden["error"],
            format!("Skill \"{assigned_id}\" not found")
        );
    }
    Ok(())
}
