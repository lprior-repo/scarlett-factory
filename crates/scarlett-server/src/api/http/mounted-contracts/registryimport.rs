use super::*;
use crate::units::workspaces::SkillsRegistry;
use axum::response::{IntoResponse, Response};

const EDITOR: &str = "/api/editor/builder/registries/skills-sh";
async fn registry_read(router: &Router, path: &str, project: &str) -> TestResult<(StatusCode, Value)> {
    let (status, _, bytes) = raw_project(router, Method::GET, path, Some(project), None).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn skills_api(uri: axum::http::Uri) -> Response {
    let path = uri.to_string();
    let body = match path.as_str() {
        "/api/search?q=code%20%26%20review&limit=3" => json!({
            "count":1,"skills":[{"id":"audit","source":"demo/reviews","skillId":"audit","name":"Code Review","installs":32}]
        }),
        "/api/skills/all-time/0" => json!({
            "total":9,"hasMore":true,"page":0,"skills":[
                {"source":"demo/reviews","skillId":"one","name":"One","installs":90},
                {"source":"demo/reviews","skillId":"two","name":"Two","installs":80},
                {"source":"demo/reviews","skillId":"three","name":"Three","installs":70},
                {"source":"demo/reviews","skillId":"four","name":"Four","installs":60},
                {"source":"demo/reviews","skillId":"five","name":"Five","installs":50},
                {"source":"demo/reviews","skillId":"six","name":"Six","installs":40},
                {"source":"demo/reviews","skillId":"audit","name":"Code Review","installs":32}
            ]
        }),
        "/api/download/demo/reviews/audit" => json!({"files":[
            {"path":"SKILL.md","contents":"---\nname: Code Review\ndescription: Review output\n---\nCheck generated output."},
            {"path":"references/readme.txt","contents":"read me"}
        ]}),
        "/api/download/demo/reviews/skills%2Fpdf" => json!({"files":[
            {"path":"SKILL.md","contents":"---\nname: pdf\ndescription: PDF tools\n---\nExtract text."}
        ]}),
        "/api/download/demo/reviews/empty" => json!({"files":[]}),
        "/api/download/demo/reviews/blank" => json!({"files":[{"path":"SKILL.md","contents":""}]}),
        "/api/download/demo/reviews/bad.name" => {
            json!({"files":[{"path":"SKILL.md","contents":"Instructions"}]})
        },
        "/api/download/demo/reviews/traversal" => {
            json!({"files":[{"path":"../secret","contents":"secret"}]})
        }
        "/api/download/demo/reviews/absolute" => {
            json!({"files":[{"path":"/tmp/secret","contents":"secret"}]})
        }
        "/api/download/demo/unavailable/audit" => {
            return (StatusCode::SERVICE_UNAVAILABLE, "unavailable").into_response();
        }
        _ => return (StatusCode::NOT_FOUND, "not found").into_response(),
    };
    (StatusCode::OK, axum::Json(body)).into_response()
}

async fn skill_counts(fx: &Fixture) -> TestResult<(i64, i64)> {
    Ok(sqlx::query_as::<_, (i64, i64)>(
        "SELECT (SELECT count(*) FROM scarlett_skills), (SELECT count(*) FROM scarlett_skill_versions)",
    )
    .fetch_one(&fx.pool)
    .await?)
}

#[tokio::test]
async fn enabled_registry_downloads_previews_and_imports_one_complete_draft() -> TestResult {
    let fx = fixture().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let api = format!("http://{}", listener.local_addr()?);
    let service = Router::new().fallback(axum::routing::get(skills_api));
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(SkillsRegistry(api.clone())));

    let (_, infrastructure) = send(
        &router,
        Method::GET,
        "/api/editor/builder/infrastructure",
        None,
    )
    .await?;
    assert_eq!(infrastructure["registries"]["skillsSh"]["enabled"], true);
    let (_, registries) =
        send(&router, Method::GET, "/api/editor/builder/registries", None).await?;
    assert_eq!(registries["registries"][0]["enabled"], true);

    let targets = [(&router, EDITOR, V1_PROJECT)];
    #[cfg(target_os = "linux")]
    let workspace = crate::units::workspaces::mounted_tests::Fixture::new().await?;
    #[cfg(target_os = "linux")]
    let (workspace_router, workspace_root) = {
        use crate::units::workspaces::mounted_tests::KEY;
        workspace.publish().await?;
        (
            workspace.router.clone().layer(axum::Extension(SkillsRegistry(api))),
            format!("/api/workspaces/{KEY}/skills-sh"),
        )
    };
    #[cfg(target_os = "linux")]
    let targets = targets.into_iter().chain([(
        &workspace_router,
        workspace_root.as_str(),
        crate::units::workspaces::mounted_tests::PROJECT,
    )]);
    for (router, root, project) in targets {
        let (status, search) = registry_read(
            router, &format!("{root}/search?q=code%20%26%20review&limit=3"), project,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{search}");
        assert_eq!(search["query"], "code & review");
        assert_eq!(search["count"], 1);
        assert_eq!(search["searchType"], "query");
        assert_eq!(
            search["skills"],
            json!([{"id":"audit","name":"audit","installs":32,"topSource":"demo/reviews"}])
        );

        let (status, popular) = registry_read(
            router, &format!("{root}/popular?limit=3&offset=6"), project,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{popular}");
        assert_eq!(
            popular,
            json!({"count":9,"limit":3,"offset":6,"skills":[{"id":"audit","name":"audit","installs":32,"topSource":"demo/reviews"}]})
        );

        for (path, expected) in [
            ("audit", "Check generated output."),
            ("skills%2Fpdf", "Extract text."),
        ] {
            let (status, preview) = registry_read(
                router, &format!("{root}/preview?owner=demo&repo=reviews&path={path}"), project,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{preview}");
            assert_eq!(preview, json!({"content":expected}));
        }

        let (status, missing) = registry_read(
            router, &format!("{root}/preview?owner=demo&repo=reviews&path=missing"), project,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            missing,
            json!({"error":"Could not find skill \"missing\" for demo/reviews"})
        );

        let (status, blank) = registry_read(
            router, &format!("{root}/preview?owner=demo&repo=reviews&path=blank"), project,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            blank,
            json!({"error":"No content available for skill \"blank\""})
        );

        let (status, unavailable) = registry_read(
            router, &format!("{root}/preview?owner=demo&repo=unavailable&path=audit"), project,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(
            unavailable,
            json!({"error":"Skills API error: 503 Service Unavailable"})
        );
    }

    let install = format!("{EDITOR}/install");
    let input = |name| Some(json!({"owner":"demo","repo":"reviews","skillName":name}));
    let before = skill_counts(&fx).await?;
    for (name, expected) in [
        (
            "missing",
            "Could not find skill \"missing\" in demo/reviews.",
        ),
        ("empty", "Could not find skill \"empty\" in demo/reviews."),
        (
            "bad.name",
            "Invalid skill name \"bad.name\". Names must start with alphanumeric and contain only letters, numbers, hyphens, and underscores.",
        ),
        (
            "traversal",
            "Invalid file path \"../secret\". Path traversal is not allowed.",
        ),
        (
            "absolute",
            "Invalid file path \"/tmp/secret\". Absolute paths are not allowed.",
        ),
    ] {
        let (status, response) = send(&router, Method::POST, &install, input(name)).await?;
        assert_eq!(
            status,
            if name == "missing" || name == "empty" {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            },
            "{name}: {response}"
        );
        assert_eq!(response, json!({"error":expected}), "{name}");
    }
    assert_eq!(skill_counts(&fx).await?, before);

    let (a, b) = tokio::try_join!(
        send(&router, Method::POST, &install, input("audit")),
        send(&router, Method::POST, &install, input("audit"))
    )?;
    let (created, conflict) = if a.0 == StatusCode::OK {
        (a, b)
    } else {
        (b, a)
    };
    assert_eq!(created.0, StatusCode::OK, "{created:?}");
    assert_eq!(
        created.1,
        json!({"storedSkillId":"code-review","name":"Code Review","filesWritten":2})
    );
    assert_eq!(conflict.0, StatusCode::CONFLICT, "{conflict:?}");
    assert_eq!(
        conflict.1,
        json!({"error":"Skill with id \"code-review\" already exists."})
    );

    server.abort();
    let reloaded = router_for(&fx).await?;
    let (status, draft) = send(
        &reloaded,
        Method::GET,
        "/api/stored/skills/code-review",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(draft["visibility"], "private");
    assert_eq!(draft["authorId"], "local");
    assert_eq!(draft["status"], "draft");
    assert_eq!(draft["instructions"], "Check generated output.");
    assert_eq!(draft["description"], "Review output");
    assert_eq!(draft["files"][1]["children"][0]["content"], "read me");
    assert_eq!(
        draft["metadata"]["origin"],
        json!({"type":"skills-sh","owner":"demo","repo":"reviews","skillName":"audit"})
    );
    assert_eq!(skill_counts(&fx).await?, (1, 1));
    Ok(())
}
