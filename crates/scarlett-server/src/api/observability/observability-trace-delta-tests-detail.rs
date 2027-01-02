use super::*;
use crate::units::observability_store::FIXTURE_PROJECT;

const TRACE_DETAIL: &str = "/api/observability/traces";
const BRANCHES: &str = "/api/observability/branches";

type TestResult<T> = Result<T, Box<dyn Error>>;

struct DetailRow<'a> {
    name: &'a str,
    span_type: &'a str,
    started: &'a str,
    ended: Option<&'a str>,
    parent: Option<&'a str>,
    org: Option<&'a str>,
    user: Option<&'a str>,
    entity_id: Option<&'a str>,
    input: Option<Value>,
    output: Option<Value>,
    attributes: Option<Value>,
    error: Option<Value>,
}

impl<'a> DetailRow<'a> {
    fn new(span_type: &'a str, started: &'a str) -> Self {
        Self {
            name: "Detail fixture",
            span_type,
            started,
            ended: None,
            parent: None,
            org: None,
            user: None,
            entity_id: None,
            input: None,
            output: None,
            attributes: None,
            error: None,
        }
    }

    fn ended(mut self, stamp: &'a str) -> Self {
        self.ended = Some(stamp);
        self
    }

    fn parent(mut self, parent: &'a str) -> Self {
        self.parent = Some(parent);
        self
    }

    fn name(mut self, name: &'a str) -> Self {
        self.name = name;
        self
    }

    fn org(mut self, org: &'a str) -> Self {
        self.org = Some(org);
        self
    }

    fn user(mut self, user: &'a str) -> Self {
        self.user = Some(user);
        self
    }

    fn entity(mut self, entity_id: &'a str) -> Self {
        self.entity_id = Some(entity_id);
        self
    }

    fn input(mut self, input: Value) -> Self {
        self.input = Some(input);
        self
    }

    fn output(mut self, output: Value) -> Self {
        self.output = Some(output);
        self
    }

    fn attributes(mut self, attributes: Value) -> Self {
        self.attributes = Some(attributes);
        self
    }

    fn error(mut self, error: Value) -> Self {
        self.error = Some(error);
        self
    }
}

async fn insert_detail(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    row: DetailRow<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
              "parentSpanId","entityId","organizationId","userId","input","output","attributes","error",project_id)
           VALUES ($1,$2,$3,$4,false,$5::text::timestamp,$6::text::timestamp,$5::text::timestamp,
              $7,$8,$9,$10,$11,$12,$13,$14,$15)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(row.name)
    .bind(row.span_type)
    .bind(row.started)
    .bind(row.ended)
    .bind(row.parent)
    .bind(row.entity_id)
    .bind(row.org)
    .bind(row.user)
    .bind(row.input)
    .bind(row.output)
    .bind(row.attributes)
    .bind(row.error)
    .bind(FIXTURE_PROJECT)
    .execute(pool)
    .await?;
    Ok(())
}

fn span_ids(body: &Value, key: &str) -> Vec<String> {
    body.get(key)
        .and_then(Value::as_array)
        .map(|spans| {
            spans
                .iter()
                .map(|span| span["spanId"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn detail_full_keeps_private_payloads_while_light_strips_them() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_detail(
        &fx.pool,
        "TFL",
        "root",
        DetailRow::new("agent_run", "2026-01-01 10:00:00")
            .ended("2026-01-01 10:00:02")
            .input(json!({"secret":"full-payload"}))
            .output(json!({"secret":"out-secret"}))
            .attributes(json!({"success":true}))
            .error(json!({"message":"boom"})),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TFL",
        "child",
        DetailRow::new("tool_call", "2026-01-01 10:00:03")
            .ended("2026-01-01 10:00:04")
            .parent("root")
            .input(json!({"q":"x"}))
            .output(json!({"rows":1})),
    )
    .await?;

    let (status, full) = get_json(&router, &format!("{TRACE_DETAIL}/TFL")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(full["traceId"], json!("TFL"));
    let full_spans = full["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(full_spans.len(), 2);
    assert_eq!(full_spans[0]["input"], json!({"secret":"full-payload"}));
    assert_eq!(full_spans[0]["output"], json!({"secret":"out-secret"}));
    assert_eq!(full_spans[0]["attributes"], json!({"success":true}));
    assert_eq!(full_spans[0]["status"], json!("error"));
    assert_eq!(full_spans[0]["error"], json!({"message":"boom"}));
    assert_eq!(full_spans[1]["input"], json!({"q":"x"}));
    assert_eq!(full_spans[1]["output"], json!({"rows":1}));
    assert_eq!(full_spans[1]["status"], json!("success"));

    let (branch_status, branch) =
        get_json(&router, &format!("{TRACE_DETAIL}/TFL/branches/root")).await?;
    assert_eq!(branch_status, StatusCode::OK);
    let branch_spans = branch["spans"].as_array().ok_or("branch spans missing")?;
    assert_eq!(branch_spans.len(), 2);
    for (span, full_span) in branch_spans.iter().zip(full_spans) {
        for (key, value) in full_span.as_object().ok_or("full span must be an object")? {
            if key != "status" {
                assert_eq!(span.get(key), Some(value), "branch must retain {key}");
            }
        }
    }
    assert!(branch_spans.iter().all(|span| span.get("status").is_none()));
    let branch_fields = [
        "traceId",
        "spanId",
        "name",
        "spanType",
        "isEvent",
        "startedAt",
        "parentSpanId",
        "endedAt",
        "entityType",
        "entityId",
        "entityName",
        "parentEntityType",
        "parentEntityId",
        "parentEntityName",
        "rootEntityType",
        "rootEntityId",
        "rootEntityName",
        "userId",
        "organizationId",
        "resourceId",
        "runId",
        "sessionId",
        "threadId",
        "requestId",
        "environment",
        "serviceName",
        "scope",
        "entityVersionId",
        "parentEntityVersionId",
        "rootEntityVersionId",
        "experimentId",
        "source",
        "metadata",
        "tags",
        "attributes",
        "links",
        "input",
        "output",
        "error",
        "requestContext",
        "inputPreview",
        "outputPreview",
        "errorPreview",
        "timeToFirstChunkMs",
        "externalParentSpanId",
        "resumedFromSpanId",
        "model",
        "provider",
        "outcome",
        "stopReason",
        "stopReasonContext",
        "timeToFirstTokenMs",
        "errorCount",
        "createdAt",
        "updatedAt",
    ];
    assert!(
        branch_spans
            .iter()
            .all(|span| span.as_object().is_some_and(|fields| {
                fields
                    .keys()
                    .all(|key| branch_fields.contains(&key.as_str()))
            }))
    );

    let (status, light) = get_json(&router, &format!("{TRACE_DETAIL}/TFL/light")).await?;
    assert_eq!(status, StatusCode::OK);
    let light_spans = light["spans"].as_array().ok_or("light spans missing")?;
    assert_eq!(light_spans.len(), 2);
    for (full_span, light_span) in full_spans.iter().zip(light_spans) {
        for key in [
            "input",
            "output",
            "attributes",
            "metadata",
            "tags",
            "links",
            "requestContext",
        ] {
            assert!(
                light_span.get(key).is_none(),
                "light detail must strip {key}: {light_span}"
            );
        }
        let light_fields = [
            "traceId",
            "spanId",
            "name",
            "spanType",
            "isEvent",
            "startedAt",
            "parentSpanId",
            "endedAt",
            "error",
            "status",
            "entityType",
            "entityId",
            "entityName",
            "threadId",
            "resourceId",
            "inputPreview",
            "outputPreview",
            "errorPreview",
            "createdAt",
            "updatedAt",
        ];
        assert!(light_span.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|key| light_fields.contains(&key.as_str()))
        }));
        assert_eq!(light_span["spanId"], full_span["spanId"]);
        assert_eq!(light_span["status"], full_span["status"]);
        assert_eq!(light_span["error"], full_span["error"]);
        assert_eq!(light_span["name"], full_span["name"]);
        assert_eq!(light_span["parentSpanId"], full_span["parentSpanId"]);
        assert_eq!(light_span["inputPreview"], json!(null));
        assert_eq!(light_span["outputPreview"], json!(null));
        assert_eq!(light_span["errorPreview"], json!(null));
    }
    Ok(())
}

#[tokio::test]
async fn detail_orders_spans_by_started_at_then_span_id() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_detail(
        &fx.pool,
        "TORD",
        "b-tie",
        DetailRow::new("tool_call", "2026-01-01 10:00:02")
            .ended("2026-01-01 10:00:03")
            .parent("z-root"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TORD",
        "a-tie",
        DetailRow::new("tool_call", "2026-01-01 10:00:02")
            .ended("2026-01-01 10:00:03")
            .parent("z-root"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TORD",
        "a-child",
        DetailRow::new("tool_call", "2026-01-01 10:00:01")
            .ended("2026-01-01 10:00:02")
            .parent("z-root"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TORD",
        "z-root",
        DetailRow::new("agent_run", "2026-01-01 10:00:00").ended("2026-01-01 10:00:04"),
    )
    .await?;

    let (status, body) = get_json(&router, &format!("{TRACE_DETAIL}/TORD")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        span_ids(&body, "spans"),
        ["z-root", "a-child", "a-tie", "b-tie"]
    );
    Ok(())
}

#[tokio::test]
async fn detail_branch_and_trajectory_exclude_foreign_org_and_user_spans() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_detail(
        &fx.pool,
        "TSCO",
        "local-root",
        DetailRow::new("agent_run", "2026-01-01 10:00:00").ended("2026-01-01 10:00:02"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TSCO",
        "local-child",
        DetailRow::new("tool_call", "2026-01-01 10:00:01")
            .ended("2026-01-01 10:00:02")
            .parent("local-root")
            .name("scoped-tool"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TSCO",
        "org-foreign",
        DetailRow::new("tool_call", "2026-01-01 10:00:03")
            .ended("2026-01-01 10:00:04")
            .parent("local-root")
            .org("acme"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TSCO",
        "user-foreign",
        DetailRow::new("tool_call", "2026-01-01 10:00:05")
            .ended("2026-01-01 10:00:06")
            .parent("local-root")
            .user("mallory"),
    )
    .await?;

    let (status, foreign) = get_json(&router, &format!("{TRACE_DETAIL}/TSCO/spans/user-foreign")).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(foreign, json!({"error":"Span not found"}));

    let (_, detail) = get_json(&router, &format!("{TRACE_DETAIL}/TSCO")).await?;
    assert_eq!(
        span_ids(&detail, "spans"),
        ["local-root", "local-child"],
        "foreign organization and user spans stay out of detail"
    );

    let (_, branch) =
        get_json(&router, &format!("{TRACE_DETAIL}/TSCO/branches/local-root")).await?;
    assert_eq!(
        span_ids(&branch, "spans"),
        ["local-root", "local-child"],
        "branch descent must respect owner scope too"
    );

    let (_, trajectory) = get_json(&router, &format!("{TRACE_DETAIL}/TSCO/trajectory")).await?;
    let steps = trajectory["steps"].as_array().ok_or("steps missing")?;
    assert_eq!(
        steps.len(),
        1,
        "only the scoped child survives as a trajectory step"
    );
    assert_eq!(steps[0]["stepType"], json!("tool_call"));
    assert_eq!(
        steps[0]["name"],
        json!("scoped-tool"),
        "the surviving step carries the scoped child's name"
    );
    Ok(())
}

#[tokio::test]
async fn span_detail_returns_full_span_and_exact_404_bodies() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_detail(
        &fx.pool,
        "TSP",
        "s1",
        DetailRow::new("tool_call", "2026-01-01 10:00:00")
            .ended("2026-01-01 10:00:01")
            .input(json!({"q":"x"}))
            .output(json!({"rows":1})),
    )
    .await?;

    let (status, body) = get_json(&router, &format!("{TRACE_DETAIL}/TSP/spans/s1")).await?;
    assert_eq!(status, StatusCode::OK);
    let span = &body["span"];
    assert_eq!(span["spanId"], json!("s1"));
    assert_eq!(span["traceId"], json!("TSP"));
    assert!(span.get("status").is_none());
    assert_eq!(span["input"], json!({"q":"x"}));
    assert_eq!(span["output"], json!({"rows":1}));

    let (status, body) = get_json(&router, &format!("{TRACE_DETAIL}/TSP/spans/ghost")).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Span not found"}));

    let (status, body) = get_json(&router, &format!("{TRACE_DETAIL}/TOTHER/spans/s1")).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Span not found"}));

    let (status, body) = get_json(&router, &format!("{TRACE_DETAIL}/Tmissing")).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Trace with ID 'Tmissing' not found"}));

    let (status, body) = get_json(&router, &format!("{TRACE_DETAIL}/Tmissing/trajectory")).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Trace with ID 'Tmissing' not found"}));
    Ok(())
}

#[tokio::test]
async fn branch_depth_0_1_and_unbounded_descent_from_anchor() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_detail(
        &fx.pool,
        "TBR",
        "root",
        DetailRow::new("agent_run", "2026-01-01 10:00:00").ended("2026-01-01 10:00:05"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBR",
        "anchor",
        DetailRow::new("tool_call", "2026-01-01 10:00:01")
            .ended("2026-01-01 10:00:02")
            .parent("root"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBR",
        "child",
        DetailRow::new("tool_call", "2026-01-01 10:00:02")
            .ended("2026-01-01 10:00:03")
            .parent("anchor"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBR",
        "grandchild",
        DetailRow::new("tool_call", "2026-01-01 10:00:03")
            .ended("2026-01-01 10:00:04")
            .parent("child"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBR",
        "sibling",
        DetailRow::new("tool_call", "2026-01-01 10:00:04")
            .ended("2026-01-01 10:00:05")
            .parent("root"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBR",
        "nephew",
        DetailRow::new("tool_call", "2026-01-01 10:00:05")
            .ended("2026-01-01 10:00:06")
            .parent("sibling"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBR",
        "org-child",
        DetailRow::new("tool_call", "2026-01-01 10:00:06")
            .ended("2026-01-01 10:00:07")
            .parent("anchor")
            .org("acme"),
    )
    .await?;

    let (status, depth0) = get_json(
        &router,
        &format!("{TRACE_DETAIL}/TBR/branches/anchor?depth=0"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(span_ids(&depth0, "spans"), ["anchor"]);

    let (status, depth1) = get_json(
        &router,
        &format!("{TRACE_DETAIL}/TBR/branches/anchor?depth=1"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        span_ids(&depth1, "spans"),
        ["anchor", "child"],
        "depth 1 stops at direct children, anchor first"
    );

    let (status, depth2) = get_json(
        &router,
        &format!("{TRACE_DETAIL}/TBR/branches/anchor?depth=2"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        span_ids(&depth2, "spans"),
        ["anchor", "child", "grandchild"]
    );

    let (status, unbounded) =
        get_json(&router, &format!("{TRACE_DETAIL}/TBR/branches/anchor")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        span_ids(&unbounded, "spans"),
        ["anchor", "child", "grandchild"],
        "unbounded descent stays on the anchor subtree only"
    );

    let (status, body) = get_json(
        &router,
        &format!("{TRACE_DETAIL}/TBR/branches/ghost?depth=1"),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error":"Branch not found for span 'ghost' in trace 'TBR'"})
    );
    Ok(())
}

#[tokio::test]
async fn trajectory_projects_real_steps_with_tool_payloads_and_durations() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_detail(
        &fx.pool,
        "TTRAJ",
        "root",
        DetailRow::new("agent_run", "2026-01-01 10:00:00")
            .ended("2026-01-01 10:00:02")
            .entity("agent-1"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TTRAJ",
        "tool",
        DetailRow::new("tool_call", "2026-01-01 10:00:01")
            .ended("2026-01-01 10:00:01.500")
            .parent("root")
            .entity("lookup")
            .input(json!({"q":"x"}))
            .output(json!({"rows":2}))
            .attributes(json!({"success":true})),
    )
    .await?;

    let (status, body) = get_json(&router, &format!("{TRACE_DETAIL}/TTRAJ/trajectory")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["totalDurationMs"],
        json!(2000),
        "single root contributes the trace duration"
    );
    let steps = body["steps"].as_array().ok_or("steps missing")?;
    assert_eq!(
        steps.len(),
        1,
        "agent_run root promotes its children as steps"
    );
    let step = &steps[0];
    assert_eq!(step["stepType"], json!("tool_call"));
    assert_eq!(step["name"], json!("lookup"), "entityId wins as step name");
    assert_eq!(step["toolArgs"], json!({"q":"x"}));
    assert_eq!(step["toolResult"], json!({"rows":2}));
    assert_eq!(step["durationMs"], json!(500));
    assert_eq!(step["success"], json!(true));
    Ok(())
}

#[tokio::test]
async fn branches_list_paginates_anchor_spans_and_excludes_non_anchor_types() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_detail(
        &fx.pool,
        "TBL",
        "b3",
        DetailRow::new("tool_call", "2026-01-01 12:00:00").ended("2026-01-01 12:00:01"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBL",
        "b2",
        DetailRow::new("agent_run", "2026-01-01 11:00:00").ended("2026-01-01 11:00:01"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBL",
        "b1",
        DetailRow::new("workflow_run", "2026-01-01 10:00:00").ended("2026-01-01 10:00:01"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBL",
        "x1",
        DetailRow::new("generic", "2026-01-01 13:00:00").ended("2026-01-01 13:00:01"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBL",
        "x2",
        DetailRow::new("model_generation", "2026-01-01 09:00:00").ended("2026-01-01 09:00:01"),
    )
    .await?;
    insert_detail(
        &fx.pool,
        "TBL",
        "f1",
        DetailRow::new("tool_call", "2026-01-01 14:00:00")
            .ended("2026-01-01 14:00:01")
            .org("acme"),
    )
    .await?;

    let (status, page0) = get_json(&router, &format!("{BRANCHES}?page=0&perPage=2")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        page0["pagination"],
        json!({"page":0,"perPage":2,"total":3,"hasMore":true}),
        "total counts only in-scope anchor-type spans"
    );
    assert_eq!(
        span_ids(&page0, "branches"),
        ["b3", "b2"],
        "newest first across anchor types, foreign org excluded"
    );

    let (_, page1) = get_json(&router, &format!("{BRANCHES}?page=1&perPage=2")).await?;
    assert_eq!(
        page1["pagination"],
        json!({"page":1,"perPage":2,"total":3,"hasMore":false})
    );
    assert_eq!(span_ids(&page1, "branches"), ["b1"]);

    let (_, page2) = get_json(&router, &format!("{BRANCHES}?page=2&perPage=2")).await?;
    assert_eq!(page2["pagination"]["hasMore"], json!(false));
    assert_eq!(page2["branches"], json!([]));
    Ok(())
}
