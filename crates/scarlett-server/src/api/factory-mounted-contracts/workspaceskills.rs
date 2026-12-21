use super::*;

#[tokio::test]
async fn mounted_workspace_lists_and_reads_discovered_skills_and_references() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let skill_dir = fixture.checkout.join(".agents/skills/demo-skill");
    fs::create_dir_all(skill_dir.join("references"))?;
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: A fixture skill for mounted reads\nlicense: Apache-2.0\n---\n\nUse the tungsten workflow for local examples.\n",
    )?;
    fs::write(
        skill_dir.join("references/guide.md"),
        "The zirconium reference explains the fixture-specific procedure.\n",
    )?;

    let (status, workspace) = fixture.send(Method::GET, &format!("/{KEY}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{workspace}");
    assert_eq!(workspace["capabilities"]["hasSkills"], true);
    let (status, catalog) = fixture.request(Method::GET, PREFIX, None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    assert_eq!(catalog["workspaces"][0]["capabilities"]["hasSkills"], true);
    let (status, listed) = fixture
        .send(Method::GET, &format!("/{KEY}/skills"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["isSkillsConfigured"], true);
    let skills = listed["skills"]
        .as_array()
        .ok_or("skills list is not an array")?;
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0]["name"], "demo-skill");
    assert_eq!(
        skills[0]["description"],
        "A fixture skill for mounted reads"
    );
    assert_eq!(skills[0]["license"], "Apache-2.0");
    assert_eq!(skills[0]["path"], ".agents/skills/demo-skill");

    let (status, detail) = fixture
        .send(Method::GET, &format!("/{KEY}/skills/demo-skill"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["name"], "demo-skill");
    assert_eq!(detail["description"], "A fixture skill for mounted reads");
    assert_eq!(detail["license"], "Apache-2.0");
    assert_eq!(detail["path"], ".agents/skills/demo-skill");
    assert_eq!(detail["source"]["type"], "local");
    assert_eq!(detail["source"]["projectPath"], ".agents/skills/demo-skill");
    assert_eq!(
        detail["instructions"],
        "Use the tungsten workflow for local examples."
    );
    assert_eq!(detail["references"], json!(["guide.md"]));
    assert_eq!(detail["scripts"], json!([]));
    let (status, agent) = fixture.request(Method::POST, "/api/stored/agents", Some(json!({
        "id":"skill-reader","name":"Skill reader","instructions":"Read assigned workspace skills",
        "model":{"provider":"openai","name":"gpt-4o-mini"},
        "workspace":{"type":"id","workspaceId":KEY},"autoPublish":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    let (status, assigned) = fixture
        .request(
            Method::GET,
            "/api/agents/skill-reader/skills/demo-skill",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{assigned}");
    assert_eq!(assigned, detail);
    assert_eq!(detail["assets"], json!([]));

    let (status, references) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/demo-skill/references"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{references}");
    assert_eq!(references["skillName"], "demo-skill");
    assert_eq!(references["references"], json!(["guide.md"]));

    let (status, reference) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/demo-skill/references/guide.md"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{reference}");
    assert_eq!(reference["skillName"], "demo-skill");
    assert_eq!(reference["referencePath"], "guide.md");
    assert_eq!(
        reference["content"],
        "The zirconium reference explains the fixture-specific procedure.\n"
    );

    assert_eq!(
        fixture
            .send(Method::GET, &format!("/{KEY}/skills/missing-skill"), None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .send(
                Method::GET,
                &format!("/{KEY}/skills/demo-skill/references/missing.md"),
                None,
            )
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    Ok(())
}

#[tokio::test]
async fn explicit_workspace_skill_assignments_hide_unassigned_skills() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let assigned = "assigned-skill";
    let unassigned = "unassigned-skill";
    for name in [assigned, unassigned] {
        let root = fixture.checkout.join(".agents/skills").join(name);
        fs::create_dir_all(&root)?;
        fs::write(
            root.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: {name} description\n---\nInstructions for {name}.\n"
            ),
        )?;
    }

    let (status, created) = fixture
        .request(
            Method::POST,
            "/api/stored/agents",
            Some(json!({
                "id":"workspace-skill-restricted-reader",
                "name":"Workspace skill restricted reader",
                "instructions":"Read explicitly assigned workspace skills",
                "model":{"provider":"openai","name":"gpt-4o-mini"},
                "workspace":{"type":"id","workspaceId":KEY},
                "skills":{(assigned):{"description":"Assigned skill description"}},
                "autoPublish":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let (status, detail) = fixture
        .request(
            Method::GET,
            &format!("/api/agents/workspace-skill-restricted-reader/skills/{assigned}"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["description"], "Assigned skill description");
    assert_eq!(
        detail["instructions"],
        format!("Instructions for {assigned}.")
    );

    let (status, hidden) = fixture
        .request(
            Method::GET,
            &format!("/api/agents/workspace-skill-restricted-reader/skills/{unassigned}"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    assert_eq!(
        hidden,
        json!({"error":format!("Skill \"{unassigned}\" not found")})
    );

    let (status, empty_assignments) = fixture
        .request(
            Method::POST,
            "/api/stored/agents",
            Some(json!({
                "id":"workspace-skill-empty-reader",
                "name":"Workspace skill empty reader",
                "instructions":"An explicitly empty skill assignment set",
                "model":{"provider":"openai","name":"gpt-4o-mini"},
                "workspace":{"type":"id","workspaceId":KEY},
                "skills":{},
                "autoPublish":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{empty_assignments}");
    let (status, hidden) = fixture
        .request(
            Method::GET,
            &format!("/api/agents/workspace-skill-empty-reader/skills/{assigned}"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    assert_eq!(
        hidden,
        json!({"error":format!("Skill \"{assigned}\" not found")})
    );
    Ok(())
}

#[tokio::test]
async fn duplicate_workspace_skill_names_require_the_requested_path() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    for dir in ["first", "second"] {
        let root = fixture.checkout.join(".agents/skills").join(dir);
        fs::create_dir_all(root.join("references/nested"))?;
        fs::write(
            root.join("SKILL.md"),
            format!("---\nname: shared\ndescription: {dir}\n---\nActivate {dir}"),
        )?;
        fs::write(
            root.join("references/nested/guide.md"),
            format!("Guide for {dir}"),
        )?;
    }
    let endpoint = format!("/{KEY}/skills/shared");
    for suffix in ["", "/references", "/references/nested%2Fguide.md"] {
        let (status, error) = fixture
            .send(Method::GET, &format!("{endpoint}{suffix}"), None)
            .await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{error}");
        assert_eq!(
            error["error"],
            "Multiple local skills share this name; specify the skill path"
        );
    }
    for dir in ["first", "second"] {
        let path = format!("?path=.agents%2Fskills%2F{dir}%2FSKILL.md");
        let (status, detail) = fixture
            .send(Method::GET, &format!("{endpoint}{path}"), None)
            .await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["instructions"], format!("Activate {dir}"));
        let (status, reference) = fixture
            .send(
                Method::GET,
                &format!("{endpoint}/references/nested%2Fguide.md{path}"),
                None,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{reference}");
        assert_eq!(reference["content"], format!("Guide for {dir}"));
    }
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_search_finds_skill_and_reference_content_with_filters() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let skill_dir = fixture.checkout.join(".agents/skills/demo-skill");
    fs::create_dir_all(skill_dir.join("references"))?;
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Mounted search fixture\n---\n\nUse the tungsten procedure for sample work.\n",
    )?;
    fs::write(
        skill_dir.join("references/guide.md"),
        "The zirconium protocol only exists in this reference file.\n",
    )?;

    let (status, search) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=zirconium&skillNames=demo-skill"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{search}");
    assert_eq!(search["query"], "zirconium");
    let results = search["results"]
        .as_array()
        .ok_or("search results are not an array")?;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["skillName"], "demo-skill");
    assert_eq!(results[0]["skillPath"], ".agents/skills/demo-skill");
    assert_eq!(results[0]["source"], "references/guide.md");
    assert!(
        results[0]["content"]
            .as_str()
            .is_some_and(|content| content.contains("zirconium protocol"))
    );
    assert!(
        results[0]["score"]
            .as_f64()
            .is_some_and(|score| score > 0.0)
    );

    let (status, filtered) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=zirconium&includeReferences=false"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(filtered["results"], json!([]));

    let (status, instructions) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=tungsten&includeReferences=false"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{instructions}");
    let results = instructions["results"]
        .as_array()
        .ok_or("instruction results are not an array")?;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["skillName"], "demo-skill");
    assert_eq!(results[0]["source"], "SKILL.md");
    assert!(
        results[0]["content"]
            .as_str()
            .is_some_and(|content| content.contains("tungsten procedure"))
    );

    let (status, bad_traversal) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/demo-skill/references/..%2F..%2Foutside"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_traversal}");
    Ok(())
}
