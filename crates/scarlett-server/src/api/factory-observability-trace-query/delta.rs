use super::super::observability_scope::ObservabilityScope;
use super::super::observability_traces::delta::root_changes_ctes;
use super::cursor::{self, Watermark};
use super::offset::js_coerce_offset;
use super::preview::fill_previews;
use super::read::{ReadFailure, bind_predicate};
use super::sql::{compile_root, wire_projection};
use super::{
    Issue, MAX_TRACE_BYTES, Plan, Planned, Rejection, invalid_type,
    predicate_executable,
};
use futures_util::TryStreamExt;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;

const DEFAULT_LIMIT: i64 = 10;
const UNSUPPORTED: &str = "This storage provider does not support observability delta polling";
const MIN_AFTER: &str = "Too small: expected string to have >=1 characters";

#[derive(Debug)]
pub(super) struct Request(Option<String>);

impl Request {
    pub(super) fn new(after: Option<&str>) -> Self {
        Self(after.map(str::to_owned))
    }
}

pub(super) struct Selection {
    binding: String,
    after: Option<Watermark>,
}

pub(super) struct Page {
    rows: Vec<String>,
    has_more: bool,
    watermark: String,
    binding: String,
}

pub(super) fn binding(plan: &Plan, scope: &ObservabilityScope) -> String {
    let authorization = json!({
        "userId": scope.user_id(), "resourceId": null, "organizationId": scope.organization_id(),
        "authMode": null, "permissions": [], "roles": [],
    });
    let mut material = json!({
        "authorization": authorization.to_string(),
        "result": "trace-delta",
        "scope": {"organizationId": scope.organization_id(), "projectId": scope.project_id()},
        "timeRange": {"from": plan.from_iso, "to": plan.to_iso},
    });
    if let Some(predicate) = &plan.planned {
        material["where"] = predicate.to_value();
    }
    cursor::sha256_hex(&cursor::stable_stringify(&material))
}

pub(super) fn prepare(
    plan: &Plan,
    scope: &ObservabilityScope,
    local: bool,
) -> Result<Option<Selection>, Rejection> {
    let Some(Request(after)) = &plan.delta else {
        return Ok(None);
    };
    let binding = binding(plan, scope);
    let envelope = after
        .as_deref()
        .map(|raw| cursor::decode_delta(raw, &binding))
        .transpose()?;
    if plan
        .planned
        .as_ref()
        .is_some_and(|p| !predicate_executable(p))
    {
        return Err(Rejection::Unsupported(super::NON_ENV_WHERE.to_owned()));
    }
    if !local {
        return Err(Rejection::Unsupported(UNSUPPORTED.to_owned()));
    }
    let after = envelope.map(|e| e.pg_watermark()).transpose()?;
    Ok(Some(Selection { binding, after }))
}

pub(super) fn validate(root: &Map<String, Value>, issues: &mut Vec<Issue>) -> (bool, i64, bool) {
    let structurally_valid = issues.is_empty();
    let mode = root.get("mode");
    let delta = mode.and_then(Value::as_str) == Some("delta");
    if mode.is_some() && !delta {
        issue(issues, "mode", "Invalid input: expected \"delta\"");
    }
    let after = root.get("after");
    match after {
        Some(Value::String(raw)) if raw.is_empty() => issue(issues, "after", MIN_AFTER),
        Some(value) if !value.is_string() => issue(issues, "after", invalid_type("string", after)),
        _ => {}
    }
    let limit = root.get("limit").map_or(Ok(Some(DEFAULT_LIMIT)), |value| {
        parse_limit(js_coerce_offset(value), issues)
    });
    let can_refine = structurally_valid
        && (mode.is_none() || delta)
        && after.is_none_or(Value::is_string)
        && limit.is_ok();
    (
        delta,
        limit.ok().flatten().unwrap_or(DEFAULT_LIMIT),
        can_refine,
    )
}

pub(super) fn refine(root: &Map<String, Value>, delta: bool, issues: &mut Vec<Issue>) {
    if delta {
        if root.get("rootSource").and_then(Value::as_str) == Some("aggregated") {
            issue(
                issues,
                "rootSource",
                "Aggregated roots do not support delta mode",
            );
        }
        for field in ["page", "pagination", "group", "orderBy"] {
            if root.contains_key(field) {
                issue(
                    issues,
                    field,
                    format!("Delta trace queries do not support {field}"),
                );
            }
        }
    } else {
        for field in ["after", "limit"] {
            if root.contains_key(field) {
                issue(issues, field, format!("{field} requires delta mode"));
            }
        }
    }
}

fn issue(issues: &mut Vec<Issue>, field: &str, message: impl Into<String>) {
    issues.push(Issue {
        code: "invalid_request",
        path: vec![field.into()],
        message: message.into(),
    });
}

fn parse_limit(number: f64, issues: &mut Vec<Issue>) -> Result<Option<i64>, ()> {
    let invalid = if !number.is_finite() {
        let actual = if number.is_nan() {
            "NaN"
        } else if number.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        };
        Some(format!("Invalid input: expected number, received {actual}"))
    } else if number.fract() != 0.0 {
        Some("Invalid input: expected int, received number".to_owned())
    } else {
        None
    };
    if let Some(message) = invalid {
        issue(issues, "limit", message);
        return Err(());
    }
    if number < -9_007_199_254_740_991.0 {
        issue(
            issues,
            "limit",
            "Too small: expected int to be >=-9007199254740991",
        );
    }
    if number > 9_007_199_254_740_991.0 {
        issue(
            issues,
            "limit",
            "Too big: expected int to be <=9007199254740991",
        );
    }
    if number < 1.0 {
        issue(issues, "limit", "Too small: expected number to be >=1");
    } else if number > 100.0 {
        issue(issues, "limit", "Too big: expected number to be <=100");
    } else {
        return Ok(Some(number as i64));
    }
    Ok(None)
}

pub(super) fn push_unrecognized(
    root: &Map<String, Value>,
    allowed: &[&str],
    issues: &mut Vec<Issue>,
) {
    let keys = root
        .keys()
        .filter(|key| !allowed.contains(&key.as_str()))
        .map(|key| format!("\"{key}\""))
        .collect::<Vec<_>>();
    if !keys.is_empty() {
        let label = if keys.len() == 1 { "key" } else { "keys" };
        issues.push(Issue {
            code: "invalid_request",
            path: vec![],
            message: format!("Unrecognized {label}: {}", keys.join(", ")),
        });
    }
}

pub(super) async fn fetch(
    connection: &mut PgConnection,
    plan: &Plan,
    selection: Selection,
    scope: &ObservabilityScope,
) -> Result<Page, ReadFailure> {
    let horizon = read_horizon(connection).await?;
    let Some(after) = selection.after else {
        return Ok(Page {
            rows: Vec::new(),
            has_more: false,
            watermark: format!("{horizon}:0"),
            binding: selection.binding,
        });
    };
    let (sql, binds) = build_sql(plan.planned.as_ref(), scope);
    let mut query = sqlx::query_as::<_, (i64, i64, bool, Option<String>)>(&sql)
        .bind(after.xact.to_string())
        .bind(after.cursor)
        .bind(&plan.from_iso)
        .bind(&plan.to_iso);
    for value in &binds {
        query = bind_predicate(query, value);
    }
    let mut stream = query.bind(plan.limit + 1).fetch(connection);
    let mut remaining = MAX_TRACE_BYTES;
    let mut rows = Vec::new();
    let mut has_more = false;
    let mut last = None;
    while let Some((xact, cursor, lookahead, trace)) = stream.try_next().await? {
        if lookahead {
            has_more = true;
            continue;
        }
        let trace = trace.ok_or(ReadFailure::Budget)?;
        remaining = remaining
            .checked_sub(trace.len())
            .ok_or(ReadFailure::Budget)?;
        rows.push(trace);
        last = Some((xact, cursor));
    }
    let watermark = match last {
        Some((xact, cursor)) => format!("{xact}:{cursor}"),
        None if after.xact >= horizon => after.raw,
        None => format!("{horizon}:0"),
    };
    Ok(Page {
        rows,
        has_more,
        watermark,
        binding: selection.binding,
    })
}

pub(super) async fn read_horizon(connection: &mut PgConnection) -> Result<i64, ReadFailure> {
    Ok(
        sqlx::query_scalar("SELECT pg_snapshot_xmin(pg_current_snapshot())::text::bigint")
            .fetch_one(connection)
            .await?,
    )
}

fn build_sql(predicate: Option<&Planned>, scope: &ObservabilityScope) -> (String, Vec<Value>) {
    let mut binds = Vec::new();
    let mut limit = 5;
    let predicate = predicate.map_or_else(
        || "TRUE".to_owned(),
        |p| compile_root(p, "c", &mut limit, &mut binds, scope),
    );
    let projection = wire_projection();
    let owner = scope.span_predicate("c.");
    let projection_scope = scope.span_predicate("p.");
    let changes = root_changes_ctes(scope);
    let sql = format!(
        r#"{changes},
keys AS MATERIALIZED (
    SELECT c."traceId", c."spanId", e.eff_xact, e.eff_cursor
    FROM eff e
    JOIN public.scarlett_ai_spans c USING ("traceId", "spanId")
    WHERE {owner}
      AND c."endedAt" IS NOT NULL
      AND c."startedAt" >= ($3::timestamptz AT TIME ZONE 'UTC')
      AND c."startedAt" < ($4::timestamptz AT TIME ZONE 'UTC')
      AND ({predicate})
    ORDER BY e.eff_xact, e.eff_cursor
    LIMIT ${limit}::bigint
), page AS (
    SELECT *, row_number() OVER (ORDER BY eff_xact, eff_cursor) AS position FROM keys
), wire AS MATERIALIZED (
    SELECT k.eff_xact, k.eff_cursor, k.position,
           CASE WHEN k.position < ${limit}::bigint THEN {projection} END AS trace
    FROM page k
    LEFT JOIN public.scarlett_ai_spans p ON k.position < ${limit}::bigint
        AND p."traceId" = k."traceId" AND p."spanId" = k."spanId" AND {projection_scope}
)
SELECT eff_xact::text::bigint, eff_cursor, position = ${limit}::bigint,
       CASE WHEN octet_length(trace) <= {MAX_TRACE_BYTES} THEN trace END
FROM wire ORDER BY position"#
    );
    (sql, binds)
}

pub(super) fn render(page: Page, limit: i64) -> Result<Value, String> {
    let traces = page
        .rows
        .into_iter()
        .map(|row| {
            let mut trace: Map<String, Value> =
                serde_json::from_str(&row).map_err(|error| error.to_string())?;
            trace.remove("_sortAt");
            fill_previews(&mut trace);
            Ok(Value::Object(trace))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(json!({
        "traces": traces,
        "delta": {"limit": limit, "hasMore": page.has_more},
        "deltaCursor": cursor::encode_delta(&page.binding, &page.watermark),
    }))
}
