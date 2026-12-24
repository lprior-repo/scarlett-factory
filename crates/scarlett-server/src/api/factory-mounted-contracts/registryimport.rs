use super::*;
use crate::units::factory_scarlett_api_workspaces::{SkillsRegistry, SkillsRegistryGitHub};
use axum::{Json, routing::get};

const EDITOR: &str = "/api/editor/builder/registries/skills-sh";
const WORKSPACE: &str = "/api/workspaces/workspace-fixture/skills-sh";
const SHA: &str = "0123456789012345678901234567890123456789";

async fn skills_api(uri: axum::http::Uri) -> (StatusCode, Json<Value>) {
    let body = match uri.to_string().as_str() {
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
        _ => return github_api(uri).await,
    };
    (StatusCode::OK, Json(body))
}

async fn github_api(uri: axum::http::Uri) -> (StatusCode, Json<Value>) {
    if uri.path().starts_with("/repos/demo/unavailable/") || uri.path() == "/repos/demo/unavailable"
    {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null));
    }
    if uri.path() == "/repos/demo/binary" {
        return (StatusCode::OK, Json(json!({"default_branch":"main"})));
    }
    if uri.path() == "/repos/demo/binary/commits/main" {
        return (StatusCode::OK, Json(json!({"sha":SHA})));
    }
    if uri.path() == "/repos/demo/binary/git/trees/0123456789012345678901234567890123456789" {
        return (
            StatusCode::OK,
            Json(json!({"truncated":false,"tree":[
                {"path":"SKILL.md","mode":"100644","type":"blob","size":45},
                {"path":"icon.bin","mode":"100644","type":"blob","size":2}
            ]})),
        );
    }
    let body = match uri.to_string().as_str() {
        "/repos/demo/reviews" => json!({"default_branch":"main"}),
        "/repos/demo/reviews/commits/main" => json!({"sha":SHA}),
        "/repos/demo/reviews/git/trees/0123456789012345678901234567890123456789?recursive=1" => {
            json!({
                "truncated":false,"tree":[
                    {"path":"skills/audit/SKILL.md","mode":"100644","type":"blob","size":94},
                    {"path":"skills/audit/references/readme.txt","mode":"100644","type":"blob","size":7},
                    {"path":"skills/pdf/SKILL.md","mode":"100644","type":"blob","size":45}
                ]
            })
        }
        _ => return (StatusCode::NOT_FOUND, Json(Value::Null)),
    };
    (StatusCode::OK, Json(body))
}

async fn github_raw(uri: axum::http::Uri) -> axum::response::Response {
    use axum::response::IntoResponse;
    if uri.path() == format!("/demo/binary/{SHA}/SKILL.md") {
        return "---\nname: binary\ndescription: Binary payload\n---\nDo not store binary."
            .into_response();
    }
    if uri.path() == format!("/demo/binary/{SHA}/icon.bin") {
        return vec![0xff, 0x00].into_response();
    }
    match uri.path() {
        "/demo/reviews/0123456789012345678901234567890123456789/skills/audit/SKILL.md" => {
            "---\nname: Code Review\ndescription: Review output\n---\nCheck generated output."
                .into_response()
        }
        "/demo/reviews/0123456789012345678901234567890123456789/skills/audit/references/readme.txt" => {
            "read me".into_response()
        }
        "/demo/reviews/0123456789012345678901234567890123456789/skills/pdf/SKILL.md" => {
            "---\nname: pdf\ndescription: PDF tools\n---\nExtract text.".into_response()
        }
        _ => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

#[tokio::test]
async fn enabled_registry_browses_and_imports_one_complete_draft() -> TestResult {
    let fx = fixture().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let api = format!("http://{}", listener.local_addr()?);
    let raw_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let raw = format!("http://{}", raw_listener.local_addr()?);
    let service = Router::new()
        .route("/api/search", get(skills_api))
        .route("/api/skills/all-time/0", get(skills_api))
        .route("/repos/demo/reviews", get(github_api))
        .route("/repos/demo/reviews/commits/main", get(github_api))
        .route("/repos/demo/reviews/git/trees/{sha}", get(github_api))
        .route("/repos/demo/binary", get(github_api))
        .route("/repos/demo/binary/commits/main", get(github_api))
        .route("/repos/demo/binary/git/trees/{sha}", get(github_api))
        .route("/repos/demo/unavailable", get(github_api))
        .route("/repos/demo/unavailable/commits/main", get(github_api))
        .route("/repos/{owner}/{repo}/commits/{branch}", get(github_api))
        .route("/repos/{owner}/{repo}/git/trees/{sha}", get(github_api));
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let raw_requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let raw_log = raw_requests.clone();
    let raw_service = Router::new().fallback(get(move |uri: axum::http::Uri| {
        let log = raw_log.clone();
        async move {
            log.lock().unwrap().push(uri.path().to_owned());
            github_raw(uri).await
        }
    }));
    let raw_server = tokio::spawn(async move { axum::serve(raw_listener, raw_service).await });
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(SkillsRegistry(api.clone())))
        .layer(axum::Extension(SkillsRegistryGitHub {
            api: api.clone(),
            raw,
        }));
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
    for root in [EDITOR, WORKSPACE] {
        let raw_start = raw_requests.lock().unwrap().len();
        let (status, search) = send(
            &router,
            Method::GET,
            &format!("{root}/search?q=code%20%26%20review&limit=3"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{search}");
        assert_eq!(search["query"], "code & review");
        assert_eq!(search["count"], 1);
        assert_eq!(search["searchType"], "query");
        assert_eq!(
            search["skills"],
            json!([{"id":"audit","name":"Code Review","installs":32,"topSource":"demo/reviews"}])
        );
        let (status, popular) = send(
            &router,
            Method::GET,
            &format!("{root}/popular?limit=3&offset=6"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{popular}");
        assert_eq!(
            popular,
            json!({"count":9,"limit":3,"offset":6,"skills":[{"id":"audit","name":"Code Review","installs":32,"topSource":"demo/reviews"}]}),
        );
        let (status, path_preview) = send(
            &router,
            Method::GET,
            &format!("{root}/preview?owner=demo&repo=reviews&path=skills%2Fpdf"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(path_preview, json!({"content":"Extract text."}));
        let (status, preview) = send(
            &router,
            Method::GET,
            &format!("{root}/preview?owner=demo&repo=reviews&path=audit"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(preview, json!({"content":"Check generated output."}));
        let expected_raw_paths = [
            format!("/demo/reviews/{SHA}/skills/pdf/SKILL.md"),
            format!("/demo/reviews/{SHA}/skills/audit/SKILL.md"),
        ];
        assert_eq!(
            raw_requests.lock().unwrap()[raw_start..],
            expected_raw_paths,
            "preview must fetch only the pinned skill markdown files"
        );
        let (status, _) = send(
            &router,
            Method::GET,
            &format!("{root}/preview?owner=demo&repo=unavailable&path=audit"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
    }
    let binary_before = sqlx::query_as::<_, (i64, i64)>(
        "SELECT (SELECT count(*) FROM scarlett_skills), (SELECT count(*) FROM scarlett_skill_versions)",
    )
    .fetch_one(&fx.pool)
    .await?;
    let (binary_status, _) = send(
        &router,
        Method::POST,
        &format!("{EDITOR}/install"),
        Some(json!({"owner":"demo","repo":"binary","skillName":"binary"})),
    )
    .await?;
    assert_eq!(binary_status, StatusCode::BAD_REQUEST);
    let binary_after = sqlx::query_as::<_, (i64, i64)>(
        "SELECT (SELECT count(*) FROM scarlett_skills), (SELECT count(*) FROM scarlett_skill_versions)",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(binary_after, binary_before);
    let install = format!("{EDITOR}/install");
    let input = |name| Some(json!({"owner":"demo","repo":"reviews","skillName":name}));
    let (status, _) = send(&router, Method::POST, &install, input("invalid")).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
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
    server.abort();
    raw_server.abort();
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
    let counts = sqlx::query_as::<_, (i64, i64)>(
        "SELECT (SELECT count(*) FROM scarlett_skills), (SELECT count(*) FROM scarlett_skill_versions)",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(counts, (1, 1));
    Ok(())
}
