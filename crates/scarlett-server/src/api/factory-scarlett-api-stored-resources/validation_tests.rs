use std::error::Error;

use axum::{
    body::Body,
    http::{Method, StatusCode},
};
use serde_json::{Value, json};

use super::super::factory_scarlett_api_responses::compose::SCOPE_KEY;
use super::contract_tests::{Lab, config, merged, raw};
use super::kind::Kind;
use super::test_support::{OTHER_PROJECT, PROJECT};
use super::validate::{self, Write};
use super::{body, query};
use crate::units::observability_traces::delta_tests::router_for;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const PREVIEW: &str = "/api/stored/agents/preview-instructions";
const SCORER_TYPE_MESSAGE: &str = "Invalid option: expected one of \"llm-judge\"|\"answer-relevancy\"|\"answer-similarity\"|\"bias\"|\"context-precision\"|\"context-relevance\"|\"faithfulness\"|\"hallucination\"|\"noise-sensitivity\"|\"prompt-alignment\"|\"tool-call-accuracy\"|\"toxicity\"";

fn encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

fn create_issues(kind: Kind, body: &Value) -> Vec<(String, String)> {
    validate::config(kind, Write::Create, Some(body))
        .err()
        .into_iter()
        .flatten()
        .map(|issue| (issue.field().to_owned(), issue.message))
        .collect()
}

fn one(field: &str, message: &str) -> Vec<(String, String)> {
    vec![(field.to_owned(), message.to_owned())]
}

fn rules(condition: &Value) -> Value {
    json!({
        "name":"Rules","content":"Hi",
        "rules":{"operator":"AND","conditions":[condition]}
    })
}

#[test]
fn required_fields_are_reported_in_schema_order() {
    let missing = "Invalid input: expected string, received undefined";
    assert_eq!(
        create_issues(Kind::Mcp, &json!({})),
        [
            one("name", missing),
            one(
                "servers",
                "Invalid input: expected record, received undefined"
            )
        ]
        .concat()
    );
    assert_eq!(
        create_issues(Kind::Prompt, &json!({})),
        [one("name", missing), one("content", missing)].concat()
    );
    assert_eq!(
        create_issues(Kind::Scorer, &json!({})),
        [one("name", missing), one("type", SCORER_TYPE_MESSAGE)].concat()
    );
    for kind in Kind::ALL {
        assert_eq!(
            create_issues(kind, &json!([])),
            one("root", "Invalid input: expected object, received array")
        );
        assert!(validate::config(kind, Write::Update, None).is_ok());
    }
}

#[test]
fn nested_fields_are_reported_at_their_path() {
    let server = |server: Value| json!({"name":"Client","servers":{"local":server}});
    assert_eq!(
        create_issues(Kind::Mcp, &server(json!({"type":"sse"}))),
        one(
            "servers.local.type",
            "Invalid option: expected one of \"stdio\"|\"http\""
        )
    );
    assert_eq!(
        create_issues(
            Kind::Mcp,
            &server(json!({"type":"stdio","args":["ok",3],"env":{"KEY":1}}))
        ),
        [
            one(
                "servers.local.args.1",
                "Invalid input: expected string, received number"
            ),
            one(
                "servers.local.env.KEY",
                "Invalid input: expected string, received number"
            )
        ]
        .concat()
    );
    let scorer = |extra: Value| merged(json!({"name":"Judge","type":"bias"}), &[extra]);
    assert_eq!(
        create_issues(Kind::Scorer, &scorer(json!({"scoreRange":{"min":"0"}}))),
        one(
            "scoreRange.min",
            "Invalid input: expected number, received string"
        )
    );
    assert_eq!(
        create_issues(
            Kind::Scorer,
            &scorer(json!({"defaultSampling":{"type":"ratio","rate":2}}))
        ),
        one("defaultSampling.rate", "Too big: expected number to be <=1")
    );
    assert_eq!(
        create_issues(
            Kind::Scorer,
            &scorer(json!({"defaultSampling":{"type":"sometimes"}}))
        ),
        one("defaultSampling", "Invalid input")
    );
}

#[test]
fn element_rules_need_a_strict_group() {
    for operator in ["some", "every"] {
        let group = json!({
            "operator":"OR",
            "conditions":[{"field":"role","operator":"equals","value":"admin"}]
        });
        assert!(
            create_issues(
                Kind::Prompt,
                &rules(&json!({"field":"users","operator":operator,"value":group}))
            )
            .is_empty()
        );
        assert_eq!(
            create_issues(
                Kind::Prompt,
                &rules(&json!({"field":"users","operator":operator,"value":"admin"}))
            ),
            one(
                "rules.conditions.0.value",
                "Invalid input: expected object, received string"
            )
        );
        assert_eq!(
            create_issues(
                Kind::Prompt,
                &rules(&json!({"field":"users","operator":operator,"value":{
                    "operator":"AND",
                    "conditions":[{"field":"role","operator":"exists","extra":1}]
                }}))
            ),
            one(
                "rules.conditions.0.value.conditions.0",
                "Unrecognized key: \"extra\""
            )
        );
    }
}

#[test]
fn rule_groups_nest_three_levels_deep() {
    let leaf = json!({"field":"role","operator":"exists"});
    let group = |inner: &Value| json!({"operator":"AND","conditions":[inner]});
    let second = group(&leaf);
    let third = group(&second);
    assert!(create_issues(Kind::Prompt, &rules(&third)).is_empty());
    assert_eq!(
        create_issues(Kind::Prompt, &rules(&group(&third))),
        one("rules.conditions.0", "Invalid input")
    );
}

#[test]
fn unknown_keys_are_dropped_but_model_settings_are_kept() {
    let parsed = validate::config(
        Kind::Mcp,
        Write::Create,
        Some(&json!({
            "name":"Client","status":"published","projectId":"stolen",
            "servers":{"local":{"type":"http","url":"http://x","token":"drop"}}
        })),
    );
    assert_eq!(
        parsed.ok(),
        Some(json!({
            "name":"Client","servers":{"local":{"type":"http","url":"http://x"}}
        }))
    );
    let scorer = json!({
        "name":"Judge","type":"llm-judge",
        "model":{"provider":"openai","name":"m","temperature":0.2}
    });
    assert_eq!(
        validate::config(Kind::Scorer, Write::Create, Some(&scorer)).ok(),
        Some(scorer)
    );
}

#[test]
fn metadata_filters_are_limited_to_eight_kibibytes() {
    let filter = |size: usize| {
        let value = json!({"k":"a".repeat(size - 8)}).to_string();
        assert_eq!(value.len(), size);
        query::list(Kind::Mcp, Some(&format!("metadata={}", encoded(&value)))).is_ok()
    };
    assert!(filter(8192));
    assert!(!filter(8193));
}

#[tokio::test]
async fn refused_bodies_write_nothing() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        let root = kind.root();
        let post = async |path: &str, body: Vec<u8>| {
            raw(&lab.router, Method::POST, path, Some(PROJECT), body).await
        };
        let (status, malformed) = post(root, b"{".to_vec()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed}");
        assert_eq!(malformed["error"], "Invalid request body");
        assert_eq!(malformed["issues"][0]["field"], "body");

        assert_eq!(
            post(root, Vec::new()).await?,
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[
                    {"field":"root","message":"Invalid input: expected object, received undefined"}
                ]})
            )
        );

        let (status, large) = post(root, vec![b' '; body::BODY_LIMIT + 1]).await?;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{large}");

        for poisoned in [
            json!({"description":"a\u{0}b"}),
            json!({"metadata":{"a\u{0}":1}}),
        ] {
            let body = merged(config(kind, "Poisoned", "First"), &[poisoned]);
            let (status, refused) = post(root, body.to_string().into_bytes()).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
            assert_eq!(
                refused["issues"][0]["message"],
                "Invalid input: NUL characters are not supported"
            );
        }

        let noun = match kind {
            Kind::Mcp => "MCP client",
            Kind::Prompt => "prompt block",
            Kind::Scorer => "scorer definition",
        };
        assert_eq!(
            post(root, config(kind, "!!!", "x").to_string().into_bytes()).await?,
            (
                StatusCode::BAD_REQUEST,
                json!({"error":format!("Could not derive {noun} ID from name. Please provide an explicit id.")})
            )
        );

        let named = lab
            .ok(
                Method::POST,
                root,
                Some(config(kind, "My Cool  Name!", "x")),
            )
            .await?;
        assert_eq!(named["id"], "my-cool-name");
        let (status, duplicate) = lab
            .send(
                Method::POST,
                root,
                Some(config(kind, "My Cool  Name!", "other")),
            )
            .await?;
        assert_eq!(status, StatusCode::CONFLICT, "{duplicate}");

        let versions = format!("{root}/my-cool-name/versions");
        let message = |size: usize| {
            json!({"changeMessage":"x".repeat(size)})
                .to_string()
                .into_bytes()
        };
        assert_eq!(
            post(&versions, message(501)).await?,
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{
                    "field":"changeMessage",
                    "message":"Too big: expected string to have <=500 characters"
                }]})
            )
        );
        let listed = lab
            .ok(Method::GET, &format!("{root}?status=draft"), None)
            .await?;
        assert_eq!(listed["total"], 1, "{listed}");
        assert_eq!(lab.ok(Method::GET, &versions, None).await?["total"], 1);
        let (status, accepted) = post(&versions, message(500)).await?;
        assert_eq!(status, StatusCode::OK, "{accepted}");
    }
    Ok(())
}

#[tokio::test]
async fn refused_queries_name_the_parameter() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        let root = kind.root();
        for (query, field, message) in [
            ("page=-1", "page", "Too small: expected number to be >=0"),
            (
                "perPage=1.5",
                "perPage",
                "Invalid input: expected int, received number",
            ),
            (
                "page=x",
                "page",
                "Invalid input: expected number, received NaN",
            ),
            (
                "status=live",
                "status",
                "Invalid option: expected one of \"draft\"|\"published\"|\"archived\"",
            ),
            (
                "orderBy%5Bfield%5D=name",
                "orderBy.field",
                "Invalid option: expected one of \"createdAt\"|\"updatedAt\"",
            ),
            (
                "orderBy%5Bdirection%5D=asc",
                "orderBy.direction",
                "Invalid option: expected one of \"ASC\"|\"DESC\"",
            ),
            (
                "metadata=%5B%5D",
                "metadata",
                "Invalid input: expected record, received array",
            ),
            (
                "authorId=a%00b",
                "authorId",
                "Invalid input: NUL characters are not supported",
            ),
            (
                "metadata=%7B%22k%22%3A%22%5Cu0000%22%7D",
                "metadata",
                "Invalid input: NUL characters are not supported",
            ),
        ] {
            assert_eq!(
                lab.send(Method::GET, &format!("{root}?{query}"), None)
                    .await?,
                (
                    StatusCode::BAD_REQUEST,
                    json!({
                        "error":"Invalid query parameters",
                        "issues":[{"field":field,"message":message}]
                    })
                ),
                "{query}"
            );
        }
        assert_eq!(
            lab.send(
                Method::GET,
                &format!("{root}?page=9007199254740991&perPage=100"),
                None
            )
            .await?,
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"page value too large"})
            )
        );
    }
    Ok(())
}

#[tokio::test]
async fn lists_filter_by_metadata_and_break_ties_by_id() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        let root = kind.root();
        for (id, extra) in [
            (
                "b",
                json!({"metadata":{"team":"red","deep":{"x":[1],"y":2}},"authorId":"ada"}),
            ),
            ("c", json!({"metadata":{"team":"blue"}})),
            ("a", json!({})),
        ] {
            lab.ok(
                Method::POST,
                root,
                Some(merged(config(kind, id, "x"), &[json!({"id":id}), extra])),
            )
            .await?;
        }
        sqlx::query(&format!(
            r#"UPDATE {} SET "createdAt"='2026-01-01',"createdAtZ"='2026-01-01Z',
               "updatedAt"='2026-01-01',"updatedAtZ"='2026-01-01Z'"#,
            kind.table()
        ))
        .execute(&lab.fx.pool)
        .await?;
        let all: &[&str] = &["a", "b", "c"];
        let cases: [(String, &[&str]); 10] = [
            (format!("metadata={}", encoded("{}")), all),
            (format!("metadata={}", encoded(r#"{"team":"red"}"#)), &["b"]),
            (
                format!("metadata={}", encoded(r#"{"deep":{"y":2,"x":[1]}}"#)),
                &["b"],
            ),
            (format!("metadata={}", encoded(r#"{"deep":{"y":2}}"#)), &[]),
            (
                format!("metadata={}", encoded(r#"{"team":"red","none":1}"#)),
                &[],
            ),
            ("authorId=ada".to_owned(), &["b"]),
            (
                "orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=ASC".to_owned(),
                all,
            ),
            (
                "orderBy%5Bfield%5D=updatedAt&orderBy%5Bdirection%5D=DESC".to_owned(),
                all,
            ),
            (
                format!("orderBy={}", encoded(r#"{"direction":"ASC"}"#)),
                all,
            ),
            ("perPage=2&page=1".to_owned(), &["c"]),
        ];
        for (query, expected) in cases {
            let listed = lab
                .ok(Method::GET, &format!("{root}?status=draft&{query}"), None)
                .await?;
            let ids = listed[kind.collection_key()]
                .as_array()
                .ok_or("no list")?
                .iter()
                .filter_map(|row| row["id"].as_str())
                .collect::<Vec<_>>();
            assert_eq!(ids, expected, "{kind:?} {query}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_unfiltered_list_resolves_each_prompt_row_by_its_status() -> TestResult {
    let lab = Lab::start().await?;
    let root = Kind::Prompt.root();
    let mut published_active = None;
    let mut draft = None;
    for id in ["published-parent", "draft-parent"] {
        let item = format!("{root}/{id}");
        let created = lab
            .ok(
                Method::POST,
                root,
                Some(json!({"id":id,"name":id,"content":"active"})),
            )
            .await?;
        let first = created["resolvedVersionId"]
            .as_str()
            .ok_or("no version")?
            .to_owned();
        lab.ok(
            Method::POST,
            &format!("{item}/versions/{first}/activate"),
            None,
        )
        .await?;
        let updated = lab
            .ok(Method::PATCH, &item, Some(json!({"content":"latest"})))
            .await?;
        let second = updated["resolvedVersionId"]
            .as_str()
            .ok_or("no version")?
            .to_owned();
        assert_ne!(first, second);
        if id == "draft-parent" {
            // PATCH intentionally leaves the parent status alone (contract 1.4), so set up
            // the legacy/directly-edited state this regression is about: a draft row that
            // still points at its active version while a newer draft version exists.
            sqlx::query(r#"UPDATE scarlett_prompt_blocks SET status='draft' WHERE id=$1"#)
                .bind(id)
                .execute(&lab.fx.pool)
                .await?;
            draft = Some((first, second));
        } else {
            published_active = Some(first);
        }
    }
    let published_active = published_active.ok_or("no published version")?;
    let (draft_active, draft_latest) = draft.ok_or("no draft versions")?;

    let listed = lab.ok(Method::GET, root, None).await?;
    assert_eq!(listed["total"], 2, "{listed}");
    let rows = listed["promptBlocks"].as_array().ok_or("no list")?;
    assert_eq!(rows.len(), 2);
    for row in rows {
        match row["id"].as_str() {
            Some("published-parent") => {
                assert_eq!(row["status"], "published");
                assert_eq!(row["content"], "active", "{row}");
                assert_eq!(row["resolvedVersionId"], json!(published_active));
            }
            Some("draft-parent") => {
                assert_eq!(row["status"], "draft");
                assert_eq!(row["content"], "latest", "{row}");
                assert_eq!(row["resolvedVersionId"], json!(draft_latest));
                assert_eq!(row["activeVersionId"], json!(draft_active));
                assert_eq!(row["hasDraft"], true);
            }
            other => panic!("unexpected row {other:?}"),
        }
    }

    // The explicit-filter fast path is unchanged.
    let drafts = lab.ok(Method::GET, &format!("{root}?status=draft"), None).await?;
    assert_eq!(drafts["total"], 1);
    assert_eq!(drafts["promptBlocks"][0]["id"], "draft-parent");
    assert_eq!(drafts["promptBlocks"][0]["content"], "latest");
    Ok(())
}

#[tokio::test]
async fn a_snapshot_missing_required_fields_is_refused_without_writes() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        let root = kind.root();
        let missing = "Invalid input: expected string, received undefined";
        let issues = match kind {
            Kind::Mcp => json!([
                {"field":"name","message":missing},
                {"field":"servers","message":"Invalid input: expected record, received undefined"}
            ]),
            Kind::Prompt => json!([
                {"field":"name","message":missing},
                {"field":"content","message":missing}
            ]),
            Kind::Scorer => json!([
                {"field":"name","message":missing},
                {"field":"type","message":SCORER_TYPE_MESSAGE}
            ]),
        };
        let expected = (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
        );
        let count = |id: &str| {
            let sql = format!(
                r#"SELECT count(*) FROM {} WHERE "{}"=$1"#,
                kind.versions(),
                kind.parent_column()
            );
            let pool = lab.fx.pool.clone();
            let id = id.to_owned();
            async move {
                sqlx::query_scalar::<_, i64>(&sql)
                    .bind(id)
                    .fetch_one(&pool)
                    .await
            }
        };

        // A parent with no versions at all used to insert NULL name/content and 500.
        let id = format!("no-versions-{kind:?}");
        lab.ok(
            Method::POST,
            root,
            Some(merged(
                config(kind, "Snapshot", "x"),
                &[json!({"id":id})],
            )),
        )
        .await?;
        sqlx::query(&format!(
            r#"DELETE FROM {} WHERE "{}"=$1"#,
            kind.versions(),
            kind.parent_column()
        ))
        .bind(&id)
        .execute(&lab.fx.pool)
        .await?;
        let versions = format!("{root}/{id}/versions");
        assert_eq!(
            lab.send(Method::POST, &versions, Some(json!({}))).await?,
            expected,
            "{kind:?} without versions"
        );
        assert_eq!(count(&id).await?, 0);

        // An activeVersionId pointing at a deleted version must not fall back to an
        // empty snapshot either; the surviving latest version stays untouched.
        let id = format!("dangling-active-{kind:?}");
        let item = format!("{root}/{id}");
        let created = lab
            .ok(
                Method::POST,
                root,
                Some(merged(
                    config(kind, "Snapshot", "x"),
                    &[json!({"id":id})],
                )),
            )
            .await?;
        let first = created["resolvedVersionId"]
            .as_str()
            .ok_or("no version")?
            .to_owned();
        lab.ok(
            Method::PATCH,
            &item,
            Some(json!({"description":"edited"})),
        )
        .await?;
        lab.ok(
            Method::POST,
            &format!("{item}/versions/{first}/activate"),
            None,
        )
        .await?;
        sqlx::query(&format!(r#"DELETE FROM {} WHERE id=$1"#, kind.versions()))
            .bind(&first)
            .execute(&lab.fx.pool)
            .await?;
        let versions = format!("{item}/versions");
        assert_eq!(
            lab.send(Method::POST, &versions, Some(json!({}))).await?,
            expected,
            "{kind:?} with a dangling activeVersionId"
        );
        assert_eq!(count(&id).await?, 1);
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_version_creation_allocates_distinct_numbers() -> TestResult {
    let lab = Lab::start().await?;
    let root = Kind::Prompt.root();
    lab.ok(
        Method::POST,
        root,
        Some(json!({"id":"concurrent","name":"Concurrent","content":"x"})),
    )
    .await?;
    let versions = format!("{root}/concurrent/versions");
    // Each future owns its router handle and path, so the requests can run
    // concurrently without borrowing `lab` across the join.
    let requests = (0..8).map(|_| {
        let router = lab.router.clone();
        let versions = versions.clone();
        async move {
            raw(
                &router,
                Method::POST,
                &versions,
                Some(PROJECT),
                json!({}).to_string(),
            )
            .await
        }
    });
    let results = futures_util::future::join_all(requests).await;
    let mut numbers = Vec::new();
    for result in results {
        let (status, body) = result?;
        assert_eq!(status, StatusCode::OK, "{body}");
        numbers.push(body["versionNumber"].as_i64().ok_or("no version number")?);
    }
    numbers.sort_unstable();
    assert_eq!(numbers, (2..=9).collect::<Vec<_>>());
    let history = lab.ok(Method::GET, &versions, None).await?;
    assert_eq!(history["total"], 9);
    Ok(())
}

#[tokio::test]
async fn a_preview_uses_prompt_blocks_of_its_project_by_id() -> TestResult {
    let lab = Lab::start().await?;
    let bare = router_for(&lab.fx).await?;
    lab.ok(
        Method::POST,
        Kind::Prompt.root(),
        Some(json!({"id":"shared","name":"Shared block","content":"Secret text"})),
    )
    .await?;
    for (reference, project, expected) in [
        ("shared", Some(PROJECT), "Secret text"),
        ("Shared block", Some(PROJECT), ""),
        ("shared", Some(OTHER_PROJECT), ""),
        ("shared", None, ""),
    ] {
        let body = json!({"blocks":[{"type":"prompt_block_ref","id":reference}]}).to_string();
        assert_eq!(
            raw(&bare, Method::POST, PREVIEW, project, body).await?,
            (StatusCode::OK, json!({"result":expected})),
            "{reference} {project:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn trace_scoring_finds_scorers_of_its_project_only() -> TestResult {
    let lab = Lab::start().await?;
    let bare = router_for(&lab.fx).await?;
    let created = lab
        .ok(
            Method::POST,
            Kind::Scorer.root(),
            Some(json!({
                "id":"project-judge","name":"Project judge","type":"llm-judge",
                "instructions":"Judge it.","model":{"provider":"openai","name":"fixture"}
            })),
        )
        .await?;
    let version = created["resolvedVersionId"].as_str().ok_or("no version")?;
    lab.ok(
        Method::POST,
        &format!(
            "{}/project-judge/versions/{version}/activate",
            Kind::Scorer.root()
        ),
        None,
    )
    .await?;
    let missing = (
        StatusCode::NOT_FOUND,
        json!({"error":"Scorer 'project-judge' not found"}),
    );
    let found = (
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"error":"Trace scorer runtime is unavailable"}),
    );
    for (project, expected) in [
        (None, missing.clone()),
        (Some(OTHER_PROJECT), missing),
        (Some(PROJECT), found),
    ] {
        let body = json!({"scorerName":"project-judge","targets":[{"traceId":"t"}]}).to_string();
        assert_eq!(
            raw(
                &bare,
                Method::POST,
                "/api/observability/traces/score",
                project,
                body
            )
            .await?,
            expected,
            "{project:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_new_dataset_belongs_to_the_requested_project() -> TestResult {
    let lab = Lab::start().await?;
    let created = lab
        .ok(
            Method::POST,
            "/api/datasets",
            Some(json!({"name":"Project dataset"})),
        )
        .await?;
    let project: Option<String> =
        sqlx::query_scalar(r#"SELECT "projectId" FROM scarlett_datasets WHERE id=$1"#)
            .bind(created["id"].as_str().ok_or("no dataset id")?)
            .fetch_one(&lab.fx.pool)
            .await?;
    assert_eq!(project.as_deref(), Some(PROJECT));
    Ok(())
}

#[tokio::test]
async fn saving_what_a_read_returned_keeps_the_prompt_variables() -> TestResult {
    let lab = Lab::start().await?;
    let root = Kind::Prompt.root();
    let item = format!("{root}/greeting");
    let schema = json!({
        "type":"object","required":["name"],
        "properties":{"name":{"type":"string","default":"Ada"},"age":{"type":"number"}}
    });
    let created = lab
        .ok(
            Method::POST,
            root,
            Some(json!({
                "id":"greeting","name":"Greeting","content":"Hello {{name}}",
                "requestContextSchema":schema
            })),
        )
        .await?;
    let version = created["resolvedVersionId"].as_str().ok_or("no version")?;
    lab.ok(
        Method::POST,
        &format!("{item}/versions/{version}/activate"),
        None,
    )
    .await?;
    let read = lab.ok(Method::GET, &item, None).await?;
    assert_eq!(read["requestContextSchema"], schema);

    let saved = lab.ok(Method::PATCH, &item, Some(read.clone())).await?;
    assert_eq!(saved["requestContextSchema"], schema);
    let mut edited = read;
    edited["content"] = json!("Goodbye {{name}}");
    let saved = lab.ok(Method::PATCH, &item, Some(edited)).await?;
    let latest = saved["resolvedVersionId"].as_str().ok_or("no version")?;

    for status in ["draft", "published"] {
        let read = lab
            .ok(Method::GET, &format!("{item}?status={status}"), None)
            .await?;
        assert_eq!(read["requestContextSchema"], schema, "{status}");
    }
    let listed = lab.ok(Method::GET, root, None).await?;
    assert_eq!(listed["promptBlocks"][0]["requestContextSchema"], schema);
    let history = lab
        .ok(Method::GET, &format!("{item}/versions"), None)
        .await?;
    assert_eq!(history["total"], 2, "an unchanged save adds no version");
    for stored in history["versions"].as_array().ok_or("no versions")? {
        assert_eq!(stored["requestContextSchema"], schema);
    }
    let stored = lab
        .ok(Method::GET, &format!("{item}/versions/{latest}"), None)
        .await?;
    assert_eq!(stored["requestContextSchema"], schema);
    assert_eq!(stored["changedFields"], json!(["content"]));
    Ok(())
}

#[tokio::test]
async fn unactivated_versions_are_never_resolved_as_published() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        let root = kind.root();
        let id = format!("published-gate-{kind:?}");
        let item = format!("{root}/{id}");
        let created = lab
            .ok(
                Method::POST,
                root,
                Some(merged(config(kind, &id, "active"), &[json!({"id":id})])),
            )
            .await?;
        assert_eq!(created["hasDraft"], true, "{kind:?} {created}");
        let first = created["resolvedVersionId"]
            .as_str()
            .ok_or("no initial version")?
            .to_owned();

        let (status, leaked) = lab
            .send(Method::GET, &format!("{item}?status=published"), None)
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{kind:?} {leaked}");
        let published = lab
            .ok(Method::GET, &format!("{root}?status=published"), None)
            .await?;
        assert_eq!(published["total"], 0, "{kind:?} {published}");

        lab.ok(
            Method::POST,
            &format!("{item}/versions/{first}/activate"),
            None,
        )
        .await?;
        let updated = lab
            .ok(Method::PATCH, &item, Some(json!({"description":"draft"})))
            .await?;
        let second = updated["resolvedVersionId"]
            .as_str()
            .ok_or("no draft version")?;
        assert_ne!(second, first);
        assert_eq!(updated["hasDraft"], true, "{kind:?} {updated}");

        let published = lab
            .ok(Method::GET, &format!("{item}?status=published"), None)
            .await?;
        assert_eq!(published["resolvedVersionId"], json!(first));
        assert_eq!(published["description"], "active", "{kind:?} {published}");
        assert_eq!(published["hasDraft"], true, "{kind:?} {published}");
        let draft = lab
            .ok(Method::GET, &format!("{item}?status=draft"), None)
            .await?;
        assert_eq!(draft["resolvedVersionId"], json!(second));
        assert_eq!(draft["description"], "draft", "{kind:?} {draft}");

        let listed = lab
            .ok(Method::GET, &format!("{root}?status=published"), None)
            .await?;
        let row = listed[kind.collection_key()]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == json!(id)))
            .ok_or("published row missing")?;
        assert_eq!(row["resolvedVersionId"], json!(first));
        assert_eq!(row["description"], "active", "{kind:?} {row}");
        assert_eq!(row["hasDraft"], true, "{kind:?} {row}");
    }
    Ok(())
}

#[tokio::test]
async fn prompt_updates_cannot_move_their_conversation_tenancy() -> TestResult {
    let lab = Lab::start().await?;
    let scope_a = lab.router.clone().layer(axum::Extension(
        super::super::factory_scarlett_api_conversations::ConversationScope("scope-a".to_owned()),
    ));
    let scope_b = lab.router.clone().layer(axum::Extension(
        super::super::factory_scarlett_api_conversations::ConversationScope("scope-b".to_owned()),
    ));
    let root = Kind::Prompt.root();
    let item = format!("{root}/tenancy-update");
    let (status, created) = raw(
        &scope_a,
        Method::POST,
        root,
        Some(PROJECT),
        json!({"id":"tenancy-update","name":"Tenancy","content":"original","metadata":{"owner":"a"}})
            .to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["metadata"][SCOPE_KEY], "scope-a");

    let (status, hidden) = raw(
        &scope_b,
        Method::PATCH,
        &item,
        Some(PROJECT),
        json!({"description":"moved"}).to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    let (status, retained) = raw(
        &scope_a,
        Method::GET,
        &format!("{item}?status=draft"),
        Some(PROJECT),
        Body::empty(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(retained["description"], Value::Null);
    assert_eq!(retained["content"], "original");
    assert_eq!(retained["metadata"][SCOPE_KEY], "scope-a");

    let (status, updated) = raw(
        &scope_a,
        Method::PATCH,
        &item,
        Some(PROJECT),
        json!({"metadata":{"reviewed":true,SCOPE_KEY:"scope-b"}}).to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["metadata"][SCOPE_KEY], "scope-a", "{updated}");
    assert_eq!(updated["metadata"]["reviewed"], true);
    assert_eq!(updated["metadata"]["owner"], "a");
    let tenancy: String = sqlx::query_scalar(
        "SELECT metadata ->> $2 FROM scarlett_prompt_blocks WHERE id=$1",
    )
    .bind("tenancy-update")
    .bind(SCOPE_KEY)
    .fetch_one(&lab.fx.pool)
    .await?;
    assert_eq!(tenancy, "scope-a");
    Ok(())
}

#[tokio::test]
async fn version_pruning_keeps_only_the_newest_fifty() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        let root = kind.root();
        let id = format!("bounded-versions-{kind:?}");
        let item = format!("{root}/{id}");
        let created = lab
            .ok(
                Method::POST,
                root,
                Some(merged(config(kind, &id, "bounded"), &[json!({"id":id})])),
            )
            .await?;
        let first = created["resolvedVersionId"]
            .as_str()
            .ok_or("no initial version")?;
        lab.ok(
            Method::POST,
            &format!("{item}/versions/{first}/activate"),
            None,
        )
        .await?;
        for number in 2..=51 {
            let created = lab
                .ok(
                    Method::POST,
                    &format!("{item}/versions"),
                    Some(json!({"changeMessage":format!("version {number}")})),
                )
                .await?;
            assert_eq!(created["versionNumber"], number, "{kind:?} {created}");
        }
        let sql = format!(
            r#"SELECT count(*),min("versionNumber"),max("versionNumber") FROM {} WHERE "{}"=$1"#,
            kind.versions(),
            kind.parent_column()
        );
        let (count, minimum, maximum): (i64, i64, i64) = sqlx::query_as(&sql)
            .bind(&id)
            .fetch_one(&lab.fx.pool)
            .await?;
        assert_eq!((count, minimum, maximum), (50, 2, 51), "{kind:?}");
    }
    Ok(())
}
