use super::*;
use crate::units::factory_scarlett_api_workspaces::SkillsRegistry;
use axum::{Json, routing::get};

const EDITOR: &str = "/api/editor/builder/registries/skills-sh";
const WORKSPACE: &str = "/api/workspaces/workspace-fixture/skills-sh";

async fn catalogue(uri: axum::http::Uri) -> (StatusCode, Json<Value>) {
    let body = match uri.to_string().as_str() {
        "/api/skills?query=code%20%26%20review&pageSize=3"
        | "/api/skills/top?pageSize=3&page=3" => json!({
            "total":9,"skills":[{"skillId":"audit","name":"Code Review","source":"demo/reviews","installs":32}]
        }),
        "/api/skills/demo/reviews/audit/content" => {
            json!({"instructions":"Check generated output.","raw":"ignored"})
        }
        "/api/skills/demo/reviews/audit/files" => json!({"skillId":"audit","files":[
            {"path":"SKILL.md","encoding":"utf-8","content":"---\nname: Code Review\ndescription: Review output\n---\nCheck generated output."},
            {"path":"references/readme.txt","encoding":"base64","content":"cmVhZCBtZQ=="}
        ]}),
        "/api/skills/demo/reviews/invalid/files" => json!({"skillId":"invalid","files":[
            {"path":"SKILL.md","encoding":"utf-8","content":"Not a valid import"},
            {"path":"references\\..\\wrong","encoding":"utf-8","content":"invalid path"}
        ]}),
        "/api/skills/demo/reviews/broken/content" => {
            return (StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null));
        }
        _ => return (StatusCode::NOT_FOUND, Json(Value::Null)),
    };
    (StatusCode::OK, Json(body))
}

#[tokio::test]
async fn enabled_registry_browses_and_imports_one_complete_draft() -> TestResult {
    let fx = fixture().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server =
        tokio::spawn(
            async move { axum::serve(listener, Router::new().fallback(get(catalogue))).await },
        );
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(SkillsRegistry(base)));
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
        let (status, search) = send(
            &router,
            Method::GET,
            &format!("{root}/search?q=code%20%26%20review&limit=3"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{search}");
        assert_eq!(search["query"], "code & review");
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
            json!({"count":9,"limit":3,"offset":6,"skills":search["skills"]})
        );
        let (status, preview) = send(
            &router,
            Method::GET,
            &format!("{root}/preview?owner=demo&repo=reviews&path=audit"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(preview, json!({"content":"Check generated output."}));
        let (status, _) = send(
            &router,
            Method::GET,
            &format!("{root}/preview?owner=demo&repo=reviews&path=broken"),
            None,
        )
        .await?;
        assert_eq!(
            status,
            if root == EDITOR {
                StatusCode::BAD_GATEWAY
            } else {
                StatusCode::NOT_FOUND
            }
        );
    }
    let install = format!("{EDITOR}/install");
    let input = |name| Some(json!({"owner":"demo","repo":"reviews","skillName":name}));
    let (status, _) = send(&router, Method::POST, &install, input("invalid")).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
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
