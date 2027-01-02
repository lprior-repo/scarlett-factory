use super::*;
use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::postgres::PgPool;
use std::time::Duration;
use tokio::time::timeout;

fn pairs(query: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect()
}

fn parsed_for(query: &str) -> ParsedQuery {
    let mut issues = Vec::new();
    parse_query(&pairs(query), &mut issues, "log")
}

fn issues_for(query: &str) -> Vec<(String, String)> {
    let mut issues = Vec::new();
    parse_query(&pairs(query), &mut issues, "log");
    issues
}

const QUERY_TIMEOUT: Duration = Duration::from_secs(5);

/// Mirrors `observability_store::ensure_schema` so the disposable database
/// exercises the same table the native app reads.
const SCHEMA_SQL: &str = "CREATE TABLE IF NOT EXISTS scarlett_observability_events (
    kind text NOT NULL CHECK (kind IN ('metric','log','score','feedback')),
    id text NOT NULL,
    payload jsonb NOT NULL CHECK (jsonb_typeof(payload)='object'),
    timestamp timestamptz NOT NULL DEFAULT now(),
    project_id uuid NOT NULL,
    PRIMARY KEY(kind, id)
)";

/// Seeds one row per scope shape: explicit-local, Verification orphan (no
/// organizationId/userId at all), explicit JSON null owner, plain local, and a
/// foreign tenant. Logs carry EQ-filter fields for containment checks.
const SEED_SQL: &str = r#"
INSERT INTO scarlett_observability_events(kind,id,payload,"timestamp",project_id) VALUES
 ('metric','ev-local-explicit','{"id":"ev-local-explicit","organizationId":"local","userId":"local","name":"smoke-local","traceId":"t-explicit","tags":["alpha","beta"]}','2026-01-01T00:00:00Z','00000000-0000-4000-8000-000000000001'),
 ('metric','ev-local-orphan','{"id":"ev-local-orphan","name":"smoke-orphan","traceId":"t-orphan","tags":["alpha"]}','2026-01-02T00:00:00Z','00000000-0000-4000-8000-000000000001'),
 ('metric','ev-local-null-org','{"id":"ev-local-null-org","organizationId":null,"userId":null,"name":"smoke-null-org","traceId":"t-null","tags":["beta"]}','2026-01-03T00:00:00Z','00000000-0000-4000-8000-000000000001'),
 ('metric','ev-local-target','{"id":"ev-local-target","organizationId":"local","userId":"local","name":"smoke-target","traceId":"t-target","tags":["gamma"]}','2026-01-04T00:00:00Z','00000000-0000-4000-8000-000000000001'),
 ('metric','ev-foreign','{"id":"ev-foreign","organizationId":"other-org","userId":"other-user","name":"smoke-foreign","traceId":"t-foreign","tags":["alpha"]}','2026-01-05T00:00:00Z','00000000-0000-4000-8000-000000000001'),
 ('log','ev-log-err','{"id":"ev-log-err","organizationId":"local","userId":"local","level":"ERROR","environment":"prod","traceId":"t-err"}','2026-01-01T00:00:00Z','00000000-0000-4000-8000-000000000001'),
 ('log','ev-log-ok','{"id":"ev-log-ok","organizationId":"local","userId":"local","level":"INFO","environment":"staging","traceId":"t-ok"}','2026-01-02T00:00:00Z','00000000-0000-4000-8000-000000000001');
"#;

struct Fixture {
    pool: PgPool,
    _db: ReplayDb,
}

async fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    db.apply(SCHEMA_SQL).await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    sqlx::raw_sql(SEED_SQL).execute(&pool).await?;
    Ok(Fixture { pool, _db: db })
}

async fn read_timed(
    pool: &PgPool,
    path: &str,
    query: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let scope = ObservabilityScope::new(
        &super::super::contract::ProjectScope::new(
            "local",
            crate::units::observability_store::FIXTURE_PROJECT,
        ),
        "local",
    );
    let result = timeout(QUERY_TIMEOUT, super::read_scoped(pool, &scope, path, query))
        .await
        .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    result.map_err(|error| -> Box<dyn std::error::Error> { error.into() })
}

fn ids_of(value: &Value, key: &str) -> Vec<String> {
    value[key]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn total_of(value: &Value) -> i64 {
    value["pagination"]["total"].as_i64().unwrap_or(-1)
}

fn has_more_of(value: &Value) -> bool {
    value["pagination"]["hasMore"].as_bool().unwrap_or(false)
}

#[test]
fn collection_paths_map_to_kinds() {
    assert_eq!(kind_for("metrics").unwrap(), "metric");
    assert_eq!(kind_for("logs").unwrap(), "log");
    assert_eq!(kind_for("scores").unwrap(), "score");
    assert_eq!(kind_for("feedback").unwrap(), "feedback");
    assert!(kind_for("traces").is_err());
    assert_eq!(response_key("metric"), "metrics");
    assert_eq!(response_key("log"), "logs");
    assert_eq!(response_key("score"), "scores");
    assert_eq!(response_key("feedback"), "feedback");
}

#[test]
fn detail_response_keys_follow_kind() {
    assert_eq!(
        detail_response("score", Some(json!({"a":1}))),
        json!({"score":{"a":1}})
    );
    assert_eq!(detail_response("metric", None), json!({"record":null}));
    assert_eq!(
        detail_response("feedback", Some(json!(1))),
        json!({"feedback":1})
    );
}

#[test]
fn validation_body_matches_router_shape() {
    let issues = vec![("mode".to_owned(), MODE_ENUM.to_owned())];
    assert_eq!(
        validation_body(&issues),
        json!({"error":"Invalid query parameters","issues":[{"field":"mode","message":MODE_ENUM}]})
    );
}

#[test]
fn mode_validation_is_exact() {
    assert!(issues_for("mode=page").is_empty());
    assert!(issues_for("mode=delta").is_empty());
    assert_eq!(
        issues_for("mode=sideways"),
        vec![("mode".to_owned(), MODE_ENUM.to_owned())]
    );
    assert_eq!(
        issues_for("mode=PAGE"),
        vec![("mode".to_owned(), MODE_ENUM.to_owned())]
    );
    // Repeated mode is not "exactly one value", so no mode issue is emitted.
    assert!(issues_for("mode=page&mode=delta").is_empty());
}

#[test]
fn direction_validation_is_exact() {
    assert_eq!(parsed_for("direction=ASC").order_dir, "ASC");
    assert_eq!(parsed_for("direction=DESC").order_dir, "DESC");
    assert_eq!(parsed_for("").order_dir, "DESC");
    assert_eq!(
        issues_for("direction=sideways"),
        vec![("direction".to_owned(), DIRECTION_ENUM.to_owned())]
    );
}

#[test]
fn after_requires_delta_and_nonempty() {
    // Non-empty cursor without delta: delta-gating issue only.
    assert_eq!(
        issues_for("after=abc"),
        vec![("after".to_owned(), AFTER_DELTA_ONLY.to_owned())]
    );
    // Empty cursor without delta: length issue AND delta-gating issue
    // (primary logs-query emits both).
    assert_eq!(
        issues_for("after="),
        vec![
            ("after".to_owned(), AFTER_MIN.to_owned()),
            ("after".to_owned(), AFTER_DELTA_ONLY.to_owned()),
        ]
    );
    // Delta mode permits the cursor; a valid one passes cleanly.
    assert!(issues_for("after=abc&mode=delta").is_empty());
    // Empty cursor under delta still fails the length rule only.
    assert_eq!(
        issues_for("mode=delta&after="),
        vec![("after".to_owned(), AFTER_MIN.to_owned())]
    );
}

#[test]
fn limit_requires_delta() {
    assert_eq!(
        issues_for("limit=5"),
        vec![("limit".to_owned(), LIMIT_DELTA_ONLY.to_owned())]
    );
    assert!(issues_for("limit=5&mode=delta").is_empty());
    // Repeated limit is not a single value, so no issue is emitted.
    assert!(issues_for("limit=5&limit=6").is_empty());
}

#[test]
fn scope_keys_parse_exact() {
    assert_eq!(
        parsed_for("userId=peer&organizationId=acme").scope,
        vec![
            ("userId", "peer".to_owned()),
            ("organizationId", "acme".to_owned())
        ]
    );
}

#[test]
fn repeated_scope_key_is_rejected() {
    assert_eq!(
        issues_for("userId=a&userId=b"),
        vec![("userId".to_owned(), STRING_ARRAY.to_owned())]
    );
    assert_eq!(
        issues_for("organizationId=a&organizationId=b"),
        vec![("organizationId".to_owned(), STRING_ARRAY.to_owned())]
    );
}

#[test]
fn eq_filters_parse_exact_and_repeats_rejected() {
    let parsed = parsed_for("traceId=t1&environment=prod&level=error");
    assert_eq!(parsed.filters.len(), 3);
    assert_eq!(parsed.filters.get("traceId"), Some(&json!("t1")));
    assert_eq!(parsed.filters.get("environment"), Some(&json!("prod")));
    assert_eq!(parsed.filters.get("level"), Some(&json!("error")));
    assert_eq!(
        issues_for("traceId=a&traceId=b"),
        vec![("traceId".to_owned(), STRING_ARRAY.to_owned())]
    );
}

#[test]
fn name_tags_scalar_and_array_semantics() {
    // Native scalar compatibility: a bare value is a single-item filter.
    assert!(issues_for("name=smoke-foreign").is_empty());
    assert_eq!(
        parsed_for("name=smoke-foreign").names,
        Some(vec!["smoke-foreign".to_owned()])
    );
    // JSON arrays keep the strict contract.
    assert_eq!(
        parsed_for("name=%5B%22a%22%2C%22b%22%5D").names,
        Some(vec!["a".to_owned(), "b".to_owned()])
    );
    assert_eq!(
        issues_for("name=%5B%5D"),
        vec![("name".to_owned(), ARRAY_NONEMPTY.to_owned())]
    );
    assert_eq!(
        issues_for("name=%5B%22a%22%2C5%5D"),
        vec![(
            "name".to_owned(),
            "Invalid input: expected string, received number".to_owned()
        )]
    );
    // Non-array JSON and malformed JSON are scalar literals, not issues.
    assert_eq!(parsed_for("name=5").names, Some(vec!["5".to_owned()]));
    assert_eq!(parsed_for("name=null").names, Some(vec!["null".to_owned()]));
    assert_eq!(parsed_for("name={bad").names, Some(vec!["{bad".to_owned()]));
    assert_eq!(
        parsed_for("name=%7B%22k%22%3A%22v%22%7D").names,
        Some(vec![r#"{"k":"v"}"#.to_owned()])
    );
    // Repeated name keys remain a multi-value filter.
    assert_eq!(
        parsed_for("name=a&name=b").names,
        Some(vec!["a".to_owned(), "b".to_owned()])
    );
    // Tags follow the same scalar/array contract.
    assert_eq!(parsed_for("tags=x").tags, Some(vec!["x".to_owned()]));
    assert_eq!(
        parsed_for("tags=%5B%22x%22%2C%22y%22%5D").tags,
        Some(vec!["x".to_owned(), "y".to_owned()])
    );
    assert_eq!(
        issues_for("tags=%5B5%5D"),
        vec![(
            "tags".to_owned(),
            "Invalid input: expected string, received number".to_owned()
        )]
    );
    assert_eq!(
        parsed_for("tags=x&tags=y").tags,
        Some(vec!["x".to_owned(), "y".to_owned()])
    );
    // Labels stay object-only.
    assert_eq!(
        parsed_for("labels=%7B%22k%22%3A%22v%22%7D").labels,
        Some(json!({"k":"v"}))
    );
    assert_eq!(
        issues_for("labels=5"),
        vec![(
            "labels".to_owned(),
            "Invalid input: expected object, received number".to_owned()
        )]
    );
    assert_eq!(
        issues_for("labels=%7B%22k%22%3A5%7D"),
        vec![(
            "labels".to_owned(),
            "Invalid input: expected string, received number".to_owned()
        )]
    );
    assert_eq!(
        issues_for("labels=a&labels=b"),
        vec![("labels".to_owned(), STRING_ARRAY.to_owned())]
    );
}

#[test]
fn scalar_json_shapes_are_literal_names() {
    // Values that parse as JSON but are not arrays become the literal string,
    // matching the native scalar contract instead of an array-type issue.
    assert!(issues_for("name=[bad").is_empty());
    assert_eq!(parsed_for("name=[bad").names, Some(vec!["[bad".to_owned()]));
    assert!(issues_for("name=5").is_empty());
    assert!(issues_for("name=true").is_empty());
    assert_eq!(parsed_for("name=true").names, Some(vec!["true".to_owned()]));
}

#[test]
fn pagination_defaults_and_clamps() {
    let parsed = parsed_for("");
    assert_eq!(parsed.page, 0);
    assert_eq!(parsed.per_page, 10);
    assert_eq!(parsed_for("perPage=1000").per_page, 500);
    assert_eq!(parsed_for("page=-3").page, 0);
}

#[test]
fn json_type_names_cover_all_shapes() {
    assert_eq!(json_type_name(&json!(null)), "null");
    assert_eq!(json_type_name(&json!(true)), "boolean");
    assert_eq!(json_type_name(&json!(1)), "number");
    assert_eq!(json_type_name(&json!("s")), "string");
    assert_eq!(json_type_name(&json!([])), "array");
    assert_eq!(json_type_name(&json!({})), "object");
}

#[tokio::test]
async fn span_scope_excludes_missing_owners() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let scope = ObservabilityScope::new(
        &super::super::contract::ProjectScope::new("local", crate::units::observability_store::FIXTURE_PROJECT),
        "local",
    );
    let query = format!(r#"SELECT count(*) FROM (VALUES
        ('local'::text,'local'::text,$1::uuid),
        (NULL::text,'local'::text,$1::uuid),
        ('local'::text,NULL::text,$1::uuid)) s("organizationId","userId",project_id)
        WHERE {}"#, scope.span_predicate("s."));
    let visible: i64 = sqlx::query_scalar(&query)
        .bind(crate::units::observability_store::FIXTURE_PROJECT)
        .fetch_one(&fixture.pool).await?;
    assert_eq!(visible, 1);
    Ok(())
}

#[tokio::test]
async fn local_baseline_visible_and_foreign_excluded() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let (status, body) = read_timed(&fixture.pool, "/api/observability/metrics", "").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(total_of(&body), 2);
    assert_eq!(
        ids_of(&body, "metrics"),
        vec![
            "ev-local-target".to_owned(),
            "ev-local-explicit".to_owned(),
        ]
    );
    assert!(!has_more_of(&body));
    Ok(())
}

#[tokio::test]
async fn orphan_scope_row_is_excluded_by_default()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let (_, default_body) = read_timed(&fixture.pool, "/api/observability/metrics", "").await?;
    assert!(!ids_of(&default_body, "metrics").contains(&"ev-local-orphan".to_owned()));
    assert!(!ids_of(&default_body, "metrics").contains(&"ev-local-null-org".to_owned()));
    let (status, scoped) =
        read_timed(&fixture.pool, "/api/observability/metrics", "userId=local").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(total_of(&scoped), 2);
    assert_eq!(
        ids_of(&scoped, "metrics"),
        vec!["ev-local-target".to_owned(), "ev-local-explicit".to_owned()]
    );
    // Explicit organizationId scope keeps explicit-local rows only; the null
    // owner row does not satisfy payload->>'organizationId'='local'.
    let (_, org_scoped) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "organizationId=local",
    )
    .await?;
    assert_eq!(
        ids_of(&org_scoped, "metrics"),
        vec!["ev-local-target".to_owned(), "ev-local-explicit".to_owned()]
    );
    Ok(())
}

#[tokio::test]
async fn foreign_scope_intersects_to_empty_list() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let (status, body) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "organizationId=other-org",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(total_of(&body), 0);
    assert_eq!(ids_of(&body, "metrics"), Vec::<String>::new());
    let (_, both) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "organizationId=other-org&userId=other-user",
    )
    .await?;
    assert_eq!(total_of(&both), 0);
    Ok(())
}

#[tokio::test]
async fn scalar_name_filter_matches_native_contract() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    // Bare scalar name is a single-item filter (native smoke shape); the
    // foreign row sharing the name stays excluded by the local baseline.
    let (status, foreign) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "name=smoke-foreign",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(total_of(&foreign), 0);
    assert!(
        !ids_of(&foreign, "metrics")
            .iter()
            .any(|id| id == "ev-foreign")
    );
    let (_, target) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "name=smoke-target",
    )
    .await?;
    assert_eq!(total_of(&target), 1);
    assert_eq!(
        ids_of(&target, "metrics"),
        vec!["ev-local-target".to_owned()]
    );
    // JSON array form keeps working alongside the scalar form.
    let (_, multi) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "name=%5B%22smoke-local%22%2C%22smoke-orphan%22%5D",
    )
    .await?;
    assert_eq!(total_of(&multi), 1);
    assert_eq!(
        ids_of(&multi, "metrics"),
        vec!["ev-local-explicit".to_owned()]
    );
    // Empty array rejects precisely with the pinned router body.
    let (status, invalid) =
        read_timed(&fixture.pool, "/api/observability/metrics", "name=%5B%5D").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid,
        json!({"error":"Invalid query parameters","issues":[{"field":"name","message":ARRAY_NONEMPTY}]})
    );
    Ok(())
}

#[tokio::test]
async fn eq_filters_match_and_miss_precisely() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let (_, matched) =
        read_timed(&fixture.pool, "/api/observability/logs", "traceId=t-err").await?;
    assert_eq!(total_of(&matched), 1);
    assert_eq!(ids_of(&matched, "logs"), vec!["ev-log-err".to_owned()]);
    let (_, missing) =
        read_timed(&fixture.pool, "/api/observability/logs", "traceId=t-nope").await?;
    assert_eq!(total_of(&missing), 0);
    // Combined EQ containment filters intersect: prod matches, staging does not.
    let (_, both) = read_timed(
        &fixture.pool,
        "/api/observability/logs",
        "traceId=t-err&environment=prod",
    )
    .await?;
    assert_eq!(total_of(&both), 1);
    let (_, empty) = read_timed(
        &fixture.pool,
        "/api/observability/logs",
        "traceId=t-err&environment=staging",
    )
    .await?;
    assert_eq!(total_of(&empty), 0);
    Ok(())
}

#[tokio::test]
async fn tags_containment_matches_and_misses() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let (_, alpha) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "tags=%5B%22alpha%22%5D",
    )
    .await?;
    assert_eq!(total_of(&alpha), 1);
    assert_eq!(
        ids_of(&alpha, "metrics"),
        vec!["ev-local-explicit".to_owned()]
    );
    let (_, gamma) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "tags=%5B%22gamma%22%5D",
    )
    .await?;
    assert_eq!(total_of(&gamma), 1);
    assert_eq!(
        ids_of(&gamma, "metrics"),
        vec!["ev-local-target".to_owned()]
    );
    let (_, none) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "tags=%5B%22delta%22%5D",
    )
    .await?;
    assert_eq!(total_of(&none), 0);
    Ok(())
}

#[tokio::test]
async fn direction_and_page_snapshot_is_exact() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let (_, asc_first) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "direction=ASC&perPage=2&page=0",
    )
    .await?;
    assert_eq!(total_of(&asc_first), 2);
    assert!(!has_more_of(&asc_first));
    assert_eq!(
        ids_of(&asc_first, "metrics"),
        vec!["ev-local-explicit".to_owned(), "ev-local-target".to_owned()]
    );
    let (_, asc_second) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "direction=ASC&perPage=2&page=1",
    )
    .await?;
    assert_eq!(total_of(&asc_second), 2);
    assert!(!has_more_of(&asc_second));
    assert_eq!(
        ids_of(&asc_second, "metrics"),
        Vec::<String>::new()
    );
    let (_, desc_first) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "direction=DESC&perPage=2&page=0",
    )
    .await?;
    assert_eq!(
        ids_of(&desc_first, "metrics"),
        vec!["ev-local-target".to_owned(), "ev-local-explicit".to_owned()]
    );
    Ok(())
}

#[tokio::test]
async fn detail_route_scope_and_missing_ids() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let (status, local) = read_timed(
        &fixture.pool,
        "/api/observability/metrics/ev-local-orphan",
        "",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(local["record"], Value::Null);
    let (_, foreign) =
        read_timed(&fixture.pool, "/api/observability/metrics/ev-foreign", "").await?;
    assert_eq!(foreign["record"], Value::Null);
    let (_, scoped_out) = read_timed(
        &fixture.pool,
        "/api/observability/metrics/ev-local-orphan",
        "userId=other-user",
    )
    .await?;
    assert_eq!(scoped_out["record"], Value::Null);
    let (_, missing) =
        read_timed(&fixture.pool, "/api/observability/metrics/ev-missing", "").await?;
    assert_eq!(missing["record"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn unknown_resource_returns_not_found() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let (status, body) = read_timed(&fixture.pool, "/api/observability/bogus", "").await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Not found"}));
    Ok(())
}

#[tokio::test]
async fn combined_filters_single_row_snapshot() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = fixture().await?;
    let (status, body) = read_timed(
        &fixture.pool,
        "/api/observability/metrics",
        "name=smoke-local&traceId=t-explicit&userId=local&organizationId=local&tags=%5B%22alpha%22%5D&direction=ASC",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(total_of(&body), 1);
    let rows = body["metrics"].as_array().expect("metrics array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!("ev-local-explicit"));
    assert_eq!(rows[0]["name"], json!("smoke-local"));
    Ok(())
}
