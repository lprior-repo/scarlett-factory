use super::*;

#[tokio::test]
async fn mounted_workspace_skill_search_returns_closed_empty_body_when_unconfigured() -> TestResult
{
    let fixture = Fixture::new().await?;
    fixture.publish().await?;

    let (status, search) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=missing"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{search}");
    assert_eq!(search, json!({"results": [], "query": "missing"}));

    let (status, unknown_workspace) = fixture
        .send(
            Method::GET,
            "/unregistered-workspace/skills/search?query=missing",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{unknown_workspace}");
    assert_eq!(
        unknown_workspace,
        json!({"results": [], "query": "missing"})
    );
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_search_rejects_oversized_reference_with_resource_limit() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let skill_dir = fixture.checkout.join(".agents/skills/bounded-skill");
    fs::create_dir_all(skill_dir.join("references"))?;
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: bounded-skill\ndescription: bounded search fixture\n---\nInstructions.\n",
    )?;
    fs::write(
        skill_dir.join("references/oversized.md"),
        vec![b'x'; 4 * 1024 * 1024 + 1],
    )?;

    let (status, response) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=bounded"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{response}");
    assert_eq!(
        response["error"],
        "Workspace skill search resource limit exceeded"
    );
    Ok(())
}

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
async fn mounted_workspace_search_ranks_skill_name_and_description_without_rewriting_content()
-> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let skill_dir = fixture.checkout.join(".agents/skills/metadata-skill");
    fs::create_dir_all(&skill_dir)?;
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: metadata-skill\ndescription: quartz description marker\n---\n\nThe body contains only ordinary guidance.\n",
    )?;
    fs::create_dir_all(fixture.checkout.join(".agents/skills/excluded-skill"))?;
    fs::write(
        fixture
            .checkout
            .join(".agents/skills/excluded-skill/SKILL.md"),
        "---\nname: excluded-skill\ndescription: quartz description marker\n---\n\nAnother body.\n",
    )?;

    for query in ["metadata", "quartz"] {
        let (status, response) = fixture
            .send(
                Method::GET,
                &format!("/{KEY}/skills/search?query={query}&skillNames=metadata-skill"),
                None,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{response}");
        let results = response["results"]
            .as_array()
            .ok_or("results is not an array")?;
        assert_eq!(results.len(), 1, "{query}: {results:?}");
        assert_eq!(results[0]["skillName"], "metadata-skill");
        assert_eq!(results[0]["source"], "SKILL.md");
        assert_eq!(
            results[0]["content"],
            "The body contains only ordinary guidance."
        );
        assert!(
            results[0]["score"]
                .as_f64()
                .is_some_and(|score| score > 0.0),
            "{results:?}"
        );
        assert!(results[0].get("lineRange").is_none(), "{results:?}");
        let result = results[0].as_object().ok_or("result is not an object")?;
        assert_eq!(result.len(), 6, "{results:?}");
        assert!(!result.contains_key("mode"), "{results:?}");
    }
    let (status, excluded) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=quartz&skillNames=missing"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{excluded}");
    assert_eq!(excluded["results"], json!([]));

    let (status, unrelated) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=unrelatedtoken&skillNames=metadata-skill"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{unrelated}");
    assert_eq!(unrelated["results"], json!([]));
    assert_eq!(unrelated["query"], "unrelatedtoken");

    for (query, count) in [
        ("quartz", 2),
        ("quartz&topK=1", 1),
        ("quartz&minScore=100", 0),
    ] {
        let (status, response) = fixture
            .send(
                Method::GET,
                &format!("/{KEY}/skills/search?query={query}"),
                None,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(
            response["results"].as_array().map(Vec::len),
            Some(count),
            "{response}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_search_ranks_skill_metadata_and_preserves_content_with_filters()
-> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let skill_dir = fixture.checkout.join(".agents/skills/demo-skill");
    fs::create_dir_all(skill_dir.join("references"))?;
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Mounted orchid search fixture\n---\n\nUse the tungsten procedure for sample work.\n",
    )?;
    fs::write(
        skill_dir.join("references/guide.md"),
        "The zirconium protocol only exists in this reference file.\n",
    )?;
    fs::write(
        skill_dir.join("references/malformed.md"),
        [vec![0xff], b"invalidutfmarker".to_vec()].concat(),
    )?;

    let (status, search) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=zirconium&skillNames=demo-skill"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{search}");
    let response = search
        .as_object()
        .ok_or("search response is not an object")?;
    assert_eq!(response.len(), 2);
    assert!(response.contains_key("query"));
    assert!(response.contains_key("results"));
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
    let result = results[0]
        .as_object()
        .ok_or("search result is not an object")?;
    assert!(!result.contains_key("mode"), "{search}");
    assert_eq!(result["lineRange"], json!({"start":1,"end":1}), "{search}");
    assert_eq!(result.len(), 7, "{search}");

    let (status, malformed_utf8) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=invalidutfmarker&skillNames=demo-skill"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{malformed_utf8}");
    assert_eq!(malformed_utf8["results"], json!([]));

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
    assert_eq!(results[0]["lineRange"], json!({"start": 1, "end": 1}));

    for query in ["orchid", "demo"] {
        let (status, metadata) = fixture
            .send(
                Method::GET,
                &format!("/{KEY}/skills/search?query={query}&includeReferences=false"),
                None,
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{metadata}");
        let results = metadata["results"]
            .as_array()
            .ok_or("metadata results are not an array")?;
        assert_eq!(results.len(), 1, "{metadata}");
        assert_eq!(results[0]["skillName"], "demo-skill");
        assert_eq!(
            results[0]["content"],
            "Use the tungsten procedure for sample work."
        );
        assert!(results[0].get("lineRange").is_none(), "{metadata}");
    }
    let (status, description) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/search?query=Mounted&includeReferences=false"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{description}");
    assert_eq!(
        description["results"][0]["content"],
        "Use the tungsten procedure for sample work."
    );
    assert!(
        description["results"][0].get("lineRange").is_none(),
        "{description}"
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

#[tokio::test]
async fn workspace_skills_path_query_rejects_escape() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let (status, response) = fixture
        .send(
            Method::GET,
            &format!("/{KEY}/skills/demo?path=../secret"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    Ok(())
}

#[tokio::test]
async fn workspace_skills_directory_where_file_expected_is_missing() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let skill_dir = fixture.checkout.join(".agents/skills/dir-skill");
    fs::create_dir_all(skill_dir.join("SKILL.md"))?;
    let (status, response) = fixture
        .send(Method::GET, &format!("/{KEY}/skills/dir-skill"), None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
    Ok(())
}

#[tokio::test]
async fn workspace_skills_other_tenant_is_not_found() -> TestResult {
    let fixture = Fixture::for_owner("other").await?;
    fixture.publish().await?;
    let skill = fixture.checkout.join(".agents/skills/private");
    fs::create_dir_all(&skill)?;
    fs::write(skill.join("SKILL.md"), "---\nname: private\n---\nsecret")?;
    let (status, response) = fixture
        .send(Method::GET, &format!("/{KEY}/skills/private"), None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
    assert!(!response.to_string().contains("secret"));
    Ok(())
}
