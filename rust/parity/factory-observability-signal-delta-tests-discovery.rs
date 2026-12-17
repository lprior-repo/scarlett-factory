//! Mounted metric-discovery parity tests for the observability discovery API.
//!
//! Every test drives the real axum router against a real PostgreSQL schema
//! installed by `units::observability_store::install`, exactly like the signal
//! delta suite it is mounted into. Rows are written only through synthetic SQL
//! against `public.scarlett_observability_events` with timestamps anchored to
//! `now()`, so the candidate's pinned `timestamp >= now() - INTERVAL '2592000
//! seconds'` lookback and `COALESCE(...,'local')='local'` scope gates are
//! exercised against real clock and real data.
//!
//! Contract pinned here (candidate 9221536b grounded):
//! - metric-names / metric-label-keys / metric-label-values answer 200 with
//!   the route's own response key (`names`/`keys`/`values`) carrying sorted
//!   distinct strings, literal `left(col, length($1)) = $1` prefix matching
//!   (no LIKE wildcards), local org/user scope, and the 30-day window.
//! - Absent limit keeps EVERY row (no inherited LIMIT 1000 cap: 1200 distinct
//!   rows all arrive); explicit limit slices the sorted head via LIMIT $n;
//!   metric-label-keys ignores limit entirely per pinned pickParams.
//! - zod validation order metricName -> labelKey -> prefix -> limit; missing
//!   params report only the missing fields; repeated scalars report
//!   `received array`; limit coercion reproduces js_number/zod messages.
//! - mode=delta rides along untouched: the pinned zod query schema strips it
//!   before pickParams and the store never consumes it, so delta answers the
//!   exact same 200 page as the plain route; validation still precedes the
//!   store gate (invalid limit + delta is 400, not 501).
//! - Without the local storage gate the router declares null capabilities and
//!   answers reads with the domain-unavailable body regardless of limit or
//!   mode, mirroring getObservabilityStore firing after zod validation.
//! - Orphan payload shapes contribute nothing: nameless/empty/null names,
//!   non-object labels, absent label keys, empty-string and null label values,
//!   foreign org/user rows, wrong-kind rows, and out-of-window rows.

use super::*;

type TestResult = Result<(), Box<dyn Error>>;

const NAMES_PATH: &str = "/api/observability/discovery/metric-names";
const KEYS_PATH: &str = "/api/observability/discovery/metric-label-keys";
const VALUES_PATH: &str = "/api/observability/discovery/metric-label-values";
const CAPABILITIES_PATH: &str = "/api/observability/capabilities";

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const INVALID_QUERY: &str = "Invalid query parameters";
const STRING_MISSING: &str = "Invalid input: expected string, received undefined";
const STRING_ARRAY: &str = "Invalid input: expected string, received array";
const LIMIT_NAN: &str = "Invalid input: expected number, received NaN";
const LIMIT_INFINITY: &str = "Invalid input: expected number, received Infinity";
const LIMIT_NEG_INFINITY: &str = "Invalid input: expected number, received -Infinity";
const LIMIT_NOT_INT: &str = "Invalid input: expected int, received number";
const LIMIT_TOO_BIG: &str = "Too big: expected int to be <=9007199254740991";
const LIMIT_TOO_SMALL_INT: &str = "Too small: expected int to be >=-9007199254740991";
const LIMIT_TOO_SMALL_ONE: &str = "Too small: expected number to be >=1";

/// A metric-kind row aged by whole days against the query clock, so the
/// pinned 2592000-second lookback is deterministic without wall-clock sleeps.
async fn insert_metric(
    pool: &PgPool,
    id: &str,
    payload: &Value,
    age_days: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_observability_events (kind,id,payload,"timestamp")
           VALUES ('metric',$1,$2, now() - make_interval(days => $3::int))"#,
    )
    .bind(id)
    .bind(payload)
    .bind(age_days)
    .execute(pool)
    .await?;
    Ok(())
}

/// Same router as `router_for` but WITHOUT the `LocalObservabilityForTest`
/// marker extension, so `local_enabled` falls through to the unset process
/// environment and the storage-domain-unavailable gate governs reads.
async fn router_without_local_extension(fx: &Fixture) -> Result<Router, Box<dyn Error>> {
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&fx.url);
    let pool = storage.pool.clone();
    let (_shutdown, shutdown_rx) = watch::channel(false);
    Ok(crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(pool, shutdown_rx),
    ))
}

async fn discovery(
    router: &Router,
    path: &str,
    query: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let full = if query.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{query}")
    };
    // Mounted fixtures are independent, but share the production admission gate.
    static TEST_ADMISSION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = TEST_ADMISSION.lock().await;
    get_json(router, &full).await
}

fn issues_body(issues: Vec<Value>) -> Value {
    json!({"error": INVALID_QUERY, "issues": issues})
}

fn issue(field: &str, message: &str) -> Value {
    json!({"field": field, "message": message})
}

#[tokio::test]
async fn mounted_metric_names_return_sorted_local_windowed_names_only() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    // Given local metric rows inside the window, plus every orphan shape:
    // foreign org, foreign user, 40-day-old row, empty/null/missing names,
    // and a wrong-kind row carrying the same name.
    insert_metric(
        &fx.pool,
        "m-cpu-usage",
        &json!({"name":"cpu.usage","labels":{"tier":"gold"}}),
        1,
    )
    .await?;
    insert_metric(&fx.pool, "m-cpu-latency", &json!({"name":"cpu.latency"}), 2).await?;
    insert_metric(
        &fx.pool,
        "m-mem-explicit-local",
        &json!({"name":"mem.usage","organizationId":"local","userId":"local"}),
        3,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "m-disk-foreign-org",
        &json!({"name":"disk.io","organizationId":"other-org"}),
        4,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "m-ghost-foreign-user",
        &json!({"name":"ghost.name","userId":"foreign-user"}),
        5,
    )
    .await?;
    insert_metric(&fx.pool, "m-old-window", &json!({"name":"old.metric"}), 40).await?;
    insert_metric(
        &fx.pool,
        "m-fresh-window",
        &json!({"name":"fresh.metric"}),
        29,
    )
    .await?;
    insert_metric(&fx.pool, "m-empty-name", &json!({"name":""}), 6).await?;
    insert_metric(&fx.pool, "m-no-name", &json!({"value":3}), 7).await?;
    insert_metric(&fx.pool, "m-null-name", &json!({"name":null}), 8).await?;
    insert_signal(
        &fx.pool,
        "log",
        "m-log-cpu",
        &json!({"name":"cpu.usage","level":"INFO"}),
        "2026-12-01T00:00:00Z",
    )
    .await?;

    // When the client lists metric names.
    let (status, body) = discovery(&router, NAMES_PATH, "").await?;

    // Then only in-scope, in-window, name-bearing metric rows arrive, sorted.
    assert_eq!(status, StatusCode::OK);
    assert_exact_keys(&body, &["names"]);
    assert_eq!(
        body["names"],
        json!(["cpu.latency", "cpu.usage", "fresh.metric", "mem.usage"]),
        "explicit-local scope rows survive; foreign org/user, out-of-window, \
         empty/null/missing names and wrong-kind rows must not"
    );
    Ok(())
}

#[tokio::test]
async fn mounted_metric_names_prefix_is_literal_case_sensitive_and_empty_keeps_all() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (id, name) in [
        ("p-cpu-usage", "cpu.usage"),
        ("p-cpu-latency", "cpu.latency"),
        ("p-cpuXtra", "cpuXtra"),
        ("p-mem", "mem.usage"),
    ] {
        insert_metric(&fx.pool, id, &json!({"name":name}), 1).await?;
    }

    // Literal prefix: left(name, 3) = 'cpu' keeps cpuXtra too.
    let (status, body) = discovery(&router, NAMES_PATH, "prefix=cpu").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["names"],
        json!(["cpu.latency", "cpu.usage", "cpuXtra"]),
        "literal left() prefix must not interpret % as a wildcard"
    );

    // A percent-sign prefix is literal text, not a LIKE wildcard.
    let (_, body) = discovery(&router, NAMES_PATH, "prefix=cpu%25").await?;
    assert_eq!(
        body["names"],
        json!([]),
        "prefix 'cpu%' must match nothing literally"
    );

    // Full-name prefix behaves as an exact literal match.
    let (_, body) = discovery(&router, NAMES_PATH, "prefix=cpu.usage").await?;
    assert_eq!(body["names"], json!(["cpu.usage"]));

    // Absent prefix keeps every in-scope name.
    let (_, body) = discovery(&router, NAMES_PATH, "").await?;
    assert_eq!(
        body["names"],
        json!(["cpu.latency", "cpu.usage", "cpuXtra", "mem.usage"])
    );
    Ok(())
}

#[tokio::test]
async fn mounted_metric_names_absent_limit_delivers_all_1200_distinct_rows_and_explicit_limit_slices_sorted_head()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    // Given 1200 distinct deterministic names via generate_series, plus a
    // duplicate-name row that DISTINCT must collapse.
    sqlx::query(
        r#"INSERT INTO public.scarlett_observability_events (kind,id,payload,"timestamp")
           SELECT 'metric',
                  'bulk-' || lpad(i::text, 4, '0'),
                  jsonb_build_object('name', 'bulk-' || lpad(i::text, 4, '0')),
                  now() - make_interval(secs => i)
           FROM generate_series(1, 1200) AS i"#,
    )
    .execute(&fx.pool)
    .await?;
    insert_metric(&fx.pool, "bulk-dup", &json!({"name":"bulk-0001"}), 0).await?;
    let expected: Vec<String> = (1..=1200).map(|i| format!("bulk-{i:04}")).collect();

    // When no limit is supplied, the pinned storage slices nothing: every
    // distinct row arrives in sorted order (no inherited LIMIT 1000 cap).
    let (status, body) = discovery(&router, NAMES_PATH, "").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["names"],
        json!(expected),
        "absent limit must keep all 1200 distinct names sorted"
    );

    // An explicit limit slices exactly the sorted head.
    let (_, limited) = discovery(&router, NAMES_PATH, "limit=7").await?;
    assert_eq!(
        limited["names"],
        json!(expected.iter().take(7).collect::<Vec<_>>()),
        "limit=7 must deliver the first seven sorted names"
    );

    // A limit at/above the row count changes nothing.
    let (_, exact) = discovery(&router, NAMES_PATH, "limit=1200").await?;
    assert_eq!(
        exact["names"],
        json!(expected),
        "limit equal to row count keeps all rows"
    );
    let (_, overflow) = discovery(&router, NAMES_PATH, "limit=1201").await?;
    assert_eq!(
        overflow["names"],
        json!(expected),
        "limit above row count keeps all rows"
    );
    Ok(())
}

#[tokio::test]
async fn mounted_metric_label_keys_return_sorted_distinct_keys_ignore_limit_and_unknown_metric_is_empty()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_metric(
        &fx.pool,
        "k-cpu-1",
        &json!({"name":"cpu","labels":{"tier":"gold","region":"us-east"}}),
        1,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "k-cpu-2",
        &json!({"name":"cpu","labels":{"region":"eu-central","zone":"z1"}}),
        2,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "k-cpu-3",
        &json!({"name":"cpu","labels":{"tier":"silver"}}),
        3,
    )
    .await?;
    // Orphan label shapes: non-object labels contribute no keys.
    insert_metric(
        &fx.pool,
        "k-cpu-array",
        &json!({"name":"cpu","labels":["tier","region"]}),
        4,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "k-cpu-string",
        &json!({"name":"cpu","labels":"tier"}),
        5,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "k-cpu-empty-obj",
        &json!({"name":"cpu","labels":{}}),
        6,
    )
    .await?;
    insert_metric(&fx.pool, "k-cpu-no-labels", &json!({"name":"cpu"}), 7).await?;
    // Scope and kind isolation for the same key family.
    insert_metric(
        &fx.pool,
        "k-cpu-foreign",
        &json!({"name":"cpu","organizationId":"other-org","labels":{"tier":"gold"}}),
        8,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "k-mem",
        &json!({"name":"mem","labels":{"region":"us-east"}}),
        9,
    )
    .await?;
    insert_signal(
        &fx.pool,
        "log",
        "k-log-cpu",
        &json!({"name":"cpu","labels":{"tier":"gold"}}),
        "2026-12-02T00:00:00Z",
    )
    .await?;

    // Given the metric, keys arrive distinct and sorted across label objects.
    let (status, body) = discovery(&router, KEYS_PATH, "metricName=cpu").await?;
    assert_eq!(status, StatusCode::OK);
    assert_exact_keys(&body, &["keys"]);
    assert_eq!(body["keys"], json!(["region", "tier", "zone"]));

    // When a limit rides along, label-keys ignores it per pinned pickParams.
    let (_, limited) = discovery(&router, KEYS_PATH, "metricName=cpu&limit=1").await?;
    assert_eq!(
        limited["keys"],
        json!(["region", "tier", "zone"]),
        "label-keys must never apply a limit"
    );

    // Unknown or empty metric names yield empty key sets, not errors.
    let (_, unknown) = discovery(&router, KEYS_PATH, "metricName=gpu").await?;
    assert_eq!(unknown["keys"], json!([]));
    let (_, empty) = discovery(&router, KEYS_PATH, "metricName=").await?;
    assert_eq!(empty["keys"], json!([]));
    Ok(())
}

#[tokio::test]
async fn mounted_metric_label_values_filter_by_key_prefix_limit_and_local_scope() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_metric(
        &fx.pool,
        "v-us-east",
        &json!({"name":"cpu","labels":{"region":"us-east"}}),
        1,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "v-us-west",
        &json!({"name":"cpu","labels":{"region":"us-west"}}),
        2,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "v-eu",
        &json!({"name":"cpu","labels":{"region":"eu-central"}}),
        3,
    )
    .await?;
    // Orphan values: empty string, null, absent key, foreign scope, wrong metric.
    insert_metric(
        &fx.pool,
        "v-empty",
        &json!({"name":"cpu","labels":{"region":""}}),
        4,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "v-null",
        &json!({"name":"cpu","labels":{"region":null}}),
        5,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "v-no-key",
        &json!({"name":"cpu","labels":{"tier":"gold"}}),
        6,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "v-foreign-org",
        &json!({"name":"cpu","organizationId":"other-org","labels":{"region":"us-foreign"}}),
        7,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "v-foreign-user",
        &json!({"name":"cpu","userId":"foreign-user","labels":{"region":"us-user"}}),
        8,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "v-other-metric",
        &json!({"name":"mem","labels":{"region":"us-east"}}),
        9,
    )
    .await?;

    // Without a prefix every non-empty distinct value arrives sorted.
    let (status, body) = discovery(&router, VALUES_PATH, "metricName=cpu&labelKey=region").await?;
    assert_eq!(status, StatusCode::OK);
    assert_exact_keys(&body, &["values"]);
    assert_eq!(body["values"], json!(["eu-central", "us-east", "us-west"]));

    // Literal value prefix slices the sorted set.
    let (_, prefixed) = discovery(
        &router,
        VALUES_PATH,
        "metricName=cpu&labelKey=region&prefix=us",
    )
    .await?;
    assert_eq!(prefixed["values"], json!(["us-east", "us-west"]));

    // Prefix plus limit slices the sorted head of the filtered set.
    let (_, sliced) = discovery(
        &router,
        VALUES_PATH,
        "metricName=cpu&labelKey=region&prefix=us&limit=1",
    )
    .await?;
    assert_eq!(sliced["values"], json!(["us-east"]));

    // Case-sensitive literal prefix matches nothing.
    let (_, upper) = discovery(
        &router,
        VALUES_PATH,
        "metricName=cpu&labelKey=region&prefix=EU",
    )
    .await?;
    assert_eq!(upper["values"], json!([]));
    Ok(())
}

#[tokio::test]
async fn mounted_metric_discovery_rejects_invalid_limit_in_zod_schema_order() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_metric(&fx.pool, "lim-cpu", &json!({"name":"cpu.usage"}), 1).await?;

    // Each limit form reproduces the pinned js_number/zod message exactly.
    let cases: [(&str, Vec<Value>); 9] = [
        ("limit=0", vec![issue("limit", LIMIT_TOO_SMALL_ONE)]),
        ("limit=", vec![issue("limit", LIMIT_TOO_SMALL_ONE)]),
        ("limit=abc", vec![issue("limit", LIMIT_NAN)]),
        ("limit=1.5", vec![issue("limit", LIMIT_NOT_INT)]),
        ("limit=Infinity", vec![issue("limit", LIMIT_INFINITY)]),
        ("limit=-Infinity", vec![issue("limit", LIMIT_NEG_INFINITY)]),
        (
            "limit=9007199254740992",
            vec![issue("limit", LIMIT_TOO_BIG)],
        ),
        (
            "limit=-9007199254740992",
            vec![
                issue("limit", LIMIT_TOO_SMALL_INT),
                issue("limit", LIMIT_TOO_SMALL_ONE),
            ],
        ),
        ("limit=-5", vec![issue("limit", LIMIT_TOO_SMALL_ONE)]),
    ];
    for (query, expected) in cases {
        let (status, body) = discovery(&router, NAMES_PATH, query).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(
            body,
            issues_body(expected),
            "{query} must reproduce the pinned zod issue body"
        );
    }

    // A valid limit is honored against real rows: sorted head slice.
    let (status, body) = discovery(&router, NAMES_PATH, "limit=1").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["names"], json!(["cpu.usage"]));
    Ok(())
}

#[tokio::test]
async fn mounted_metric_discovery_rejects_missing_and_repeated_params_in_schema_order() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    // metricName is required on both label routes; only the missing fields
    // are reported, in schema order metricName -> labelKey.
    let cases: [(&str, &str, Vec<Value>); 4] = [
        (KEYS_PATH, "", vec![issue("metricName", STRING_MISSING)]),
        (
            KEYS_PATH,
            "labelKey=region",
            vec![issue("metricName", STRING_MISSING)],
        ),
        (
            VALUES_PATH,
            "",
            vec![
                issue("metricName", STRING_MISSING),
                issue("labelKey", STRING_MISSING),
            ],
        ),
        // The landing mount routes metric discovery straight to read_metric and
        // dropped the legacy both-issues precheck, so a lone missing labelKey
        // reports only labelKey, exactly as candidate validate_metric does.
        (
            VALUES_PATH,
            "metricName=cpu",
            vec![issue("labelKey", STRING_MISSING)],
        ),
    ];
    for (path, query, expected) in cases {
        let (status, body) = discovery(&router, path, query).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}?{query}");
        assert_eq!(body, issues_body(expected), "{path}?{query}");
    }

    // Repeated scalars report the zod array issue per field, in schema order.
    let repeated: [(&str, &str, Vec<Value>); 4] = [
        (
            KEYS_PATH,
            "metricName=cpu&metricName=mem",
            vec![issue("metricName", STRING_ARRAY)],
        ),
        (
            NAMES_PATH,
            "prefix=a&prefix=b",
            vec![issue("prefix", STRING_ARRAY)],
        ),
        (
            NAMES_PATH,
            "limit=1&limit=2",
            vec![issue("limit", LIMIT_NAN)],
        ),
        (
            VALUES_PATH,
            "metricName=cpu&metricName=mem&labelKey=region&prefix=x&prefix=y&limit=0",
            vec![
                issue("metricName", STRING_ARRAY),
                issue("prefix", STRING_ARRAY),
                issue("limit", LIMIT_TOO_SMALL_ONE),
            ],
        ),
    ];
    for (path, query, expected) in repeated {
        let (status, body) = discovery(&router, path, query).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}?{query}");
        assert_eq!(body, issues_body(expected), "{path}?{query}");
    }
    Ok(())
}

#[tokio::test]
async fn mounted_metric_discovery_mode_is_stripped_and_delta_serves_the_plain_page() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_metric(
        &fx.pool,
        "d-cpu",
        &json!({"name":"cpu.usage","labels":{"region":"us-east"}}),
        1,
    )
    .await?;

    insert_metric(&fx.pool, "d-mem", &json!({"name":"memory.used"}), 1).await?;

    for (path, query, with_mode, expected) in [
        (
            NAMES_PATH,
            "",
            "mode=delta",
            json!({"names":["cpu.usage","memory.used"]}),
        ),
        (
            NAMES_PATH,
            "limit=1",
            "limit=1&mode=page&mode=delta&locale=en&cursor=abc",
            json!({"names":["cpu.usage"]}),
        ),
        (
            KEYS_PATH,
            "metricName=cpu.usage",
            "metricName=cpu.usage&mode=delta",
            json!({"keys":["region"]}),
        ),
        (
            VALUES_PATH,
            "metricName=cpu.usage&labelKey=region&prefix=us",
            "metricName=cpu.usage&labelKey=region&prefix=us&mode=delta",
            json!({"values":["us-east"]}),
        ),
    ] {
        let plain = discovery(&router, path, query).await?;
        assert_eq!(plain, (StatusCode::OK, expected), "{path}?{query}");
        assert_eq!(
            discovery(&router, path, with_mode).await?,
            plain,
            "{path}?{with_mode}"
        );
    }

    // Validation precedes the store gate: an invalid limit still 400s with
    // delta riding along.
    let (status, body) = discovery(&router, NAMES_PATH, "limit=0&mode=delta").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, issues_body(vec![issue("limit", LIMIT_TOO_SMALL_ONE)]));
    Ok(())
}

#[tokio::test]
async fn mounted_metric_discovery_unavailable_router_declares_null_capabilities_and_rejects_reads()
-> TestResult {
    // Given a router without the local storage gate marker.
    let fx = fixture().await?;
    let router = router_without_local_extension(&fx).await?;

    // When clients read capabilities and the metric discovery routes.
    let (status, caps) = get_json(&router, CAPABILITIES_PATH).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(caps["observabilityStorageType"], json!(null));
    assert_eq!(caps["capabilities"]["logs"], json!(false));
    assert_eq!(caps["capabilities"]["traceQueryDiscovery"], json!(false));
    assert_eq!(caps["capabilities"]["metrics"], json!(false));
    assert_eq!(caps["capabilities"]["deltaPolling"], json!(false));
    assert_eq!(caps["capabilities"]["discovery"]["metrics"], json!(false));
    assert_eq!(
        caps["capabilities"]["discovery"]["entityNames"],
        json!(false)
    );

    let (status, body) = discovery(&router, NAMES_PATH, "").await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body, json!({"error": DOMAIN_UNAVAILABLE}));

    // A validated limit rides along on the unavailable domain: the store gate
    // fires after zod validation and reports the domain, never a limit issue.
    let (status, body) = discovery(&router, NAMES_PATH, "limit=5").await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body, json!({"error": DOMAIN_UNAVAILABLE}));

    // mode=delta on the unavailable domain reports the domain as well.
    let (status, body) = discovery(&router, NAMES_PATH, "mode=delta&limit=5").await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body, json!({"error": DOMAIN_UNAVAILABLE}));

    // Label routes obey the same gate, but missing-param validation still
    // fires before the availability gate.
    let (status, body) = discovery(&router, KEYS_PATH, "metricName=cpu").await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body, json!({"error": DOMAIN_UNAVAILABLE}));
    let (status, body) = discovery(&router, VALUES_PATH, "").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        issues_body(vec![
            issue("metricName", STRING_MISSING),
            issue("labelKey", STRING_MISSING)
        ])
    );
    Ok(())
}

#[tokio::test]
async fn mounted_metric_discovery_local_capabilities_declare_pg_storage_and_full_discovery_flags()
-> TestResult {
    // Given the local store gate forced on and records present.
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_metric(
        &fx.pool,
        "cap-cpu",
        &json!({"name":"cpu.usage","labels":{"region":"us-east"}}),
        1,
    )
    .await?;

    // When clients read capabilities and discover dimensions.
    let (status, caps) = get_json(&router, CAPABILITIES_PATH).await?;
    assert_eq!(status, StatusCode::OK);
    let names = discovery(&router, NAMES_PATH, "").await?;
    assert_eq!(names.0, StatusCode::OK);

    // Then local storage is declared, logs/discovery advertise true, and the
    // unsupported analytics families stay false.
    assert_eq!(caps["observabilityStorageType"], json!("pg"));
    assert_eq!(caps["capabilities"]["logs"], json!(true));
    assert_eq!(caps["capabilities"]["traceQueryDiscovery"], json!(true));
    assert_eq!(caps["capabilities"]["metrics"], json!(false));
    assert_eq!(caps["capabilities"]["feedback"], json!(false));
    assert_eq!(caps["capabilities"]["deltaPolling"], json!(false));
    assert_eq!(
        caps["capabilities"]["discovery"],
        json!({
            "entityNames": true, "entityTypes": true, "environments": true,
            "metrics": true, "serviceNames": true, "tags": true
        }),
        "local storage declares the full discovery family"
    );
    assert_eq!(names.1["names"], json!(["cpu.usage"]));
    Ok(())
}

#[tokio::test]
async fn mounted_metric_discovery_rejects_oversized_json_without_truncating() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    // The strings are under the byte budget before serialization. JSON escaping
    // doubles the backslashes and takes the complete response over the budget.
    let labels = "\\".repeat(350_000);
    for id in 0..13 {
        insert_metric(
            &fx.pool,
            &format!("budget-{id}"),
            &json!({"name":"large-metric","labels":{"key":format!("{id:02}{labels}")}}),
            1,
        )
        .await?;
    }
    let (status, body) =
        discovery(&router, VALUES_PATH, "metricName=large-metric&labelKey=key").await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({"error":"Metric discovery response exceeded budget"})
    );
    let (status, body) = discovery(&router, NAMES_PATH, "limit=1").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"names":["large-metric"]}));
    Ok(())
}

#[tokio::test]
async fn mounted_metric_discovery_orphan_payload_shapes_contribute_no_names_or_labels() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    // Given one live metric plus nameless, empty-named, null-named, wrong-kind
    // and out-of-window orphans.
    insert_metric(&fx.pool, "o-live", &json!({"name":"orphan.live"}), 1).await?;
    insert_metric(&fx.pool, "o-no-name", &json!({"value":1}), 2).await?;
    insert_metric(&fx.pool, "o-empty-name", &json!({"name":""}), 3).await?;
    insert_metric(&fx.pool, "o-null-name", &json!({"name":null}), 4).await?;
    insert_metric(&fx.pool, "o-old", &json!({"name":"orphan.old"}), 45).await?;
    insert_signal(
        &fx.pool,
        "log",
        "o-log",
        &json!({"name":"orphan.live"}),
        "2026-12-03T00:00:00Z",
    )
    .await?;
    let (status, body) = discovery(&router, NAMES_PATH, "").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["names"],
        json!(["orphan.live"]),
        "only the live local metric survives"
    );

    // Given a metric whose every row carries an orphan label shape.
    insert_metric(
        &fx.pool,
        "o-keys-array",
        &json!({"name":"orphan.keys","labels":["tier"]}),
        5,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "o-keys-string",
        &json!({"name":"orphan.keys","labels":"tier"}),
        6,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "o-keys-empty",
        &json!({"name":"orphan.keys","labels":{}}),
        7,
    )
    .await?;
    insert_metric(&fx.pool, "o-keys-none", &json!({"name":"orphan.keys"}), 8).await?;
    let (_, keys) = discovery(&router, KEYS_PATH, "metricName=orphan.keys").await?;
    assert_eq!(
        keys["keys"],
        json!([]),
        "non-object, empty and absent labels yield no keys"
    );

    // Given label rows whose region values are null, empty, or key-absent.
    insert_metric(
        &fx.pool,
        "o-val-null",
        &json!({"name":"orphan.values","labels":{"region":null}}),
        9,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "o-val-empty",
        &json!({"name":"orphan.values","labels":{"region":""}}),
        10,
    )
    .await?;
    insert_metric(
        &fx.pool,
        "o-val-nokey",
        &json!({"name":"orphan.values","labels":{"tier":"gold"}}),
        11,
    )
    .await?;
    let (_, values) = discovery(
        &router,
        VALUES_PATH,
        "metricName=orphan.values&labelKey=region",
    )
    .await?;
    assert_eq!(
        values["values"],
        json!([]),
        "null/empty/absent label values contribute nothing"
    );

    // One real value then surfaces alone.
    insert_metric(
        &fx.pool,
        "o-val-live",
        &json!({"name":"orphan.values","labels":{"region":"orphan-val"}}),
        12,
    )
    .await?;
    let (_, values) = discovery(
        &router,
        VALUES_PATH,
        "metricName=orphan.values&labelKey=region",
    )
    .await?;
    assert_eq!(values["values"], json!(["orphan-val"]));
    Ok(())
}
