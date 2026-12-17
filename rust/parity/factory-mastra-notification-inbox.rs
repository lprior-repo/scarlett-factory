use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};

const TOOL_LABEL: &str = "notification_inbox";

const ACTIONS: &[&str] = &["list", "read", "markSeen", "dismiss", "archive", "search"];
const STATUSES: &[&str] = &[
    "pending",
    "delivered",
    "seen",
    "dismissed",
    "archived",
    "discarded",
    "failed",
];
const PRIORITIES: &[&str] = &["low", "medium", "high", "urgent"];
const KNOWN_FIELDS: &[&str] = &[
    "action",
    "threadId",
    "id",
    "status",
    "priority",
    "source",
    "query",
    "limit",
];
const UNREAD_STATUSES: &[&str] = &["pending", "delivered", "failed"];
const DEFAULT_LIMIT: i64 = 20;
const MAX_LIMIT: f64 = 9_007_199_254_740_991.0;

struct Issue {
    path: String,
    message: String,
}

impl Issue {
    fn root(message: String) -> Self {
        Self {
            path: "root".to_owned(),
            message,
        }
    }

    fn field(field: &str, message: String) -> Self {
        Self {
            path: field.to_owned(),
            message,
        }
    }
}

struct InboxInput {
    action: String,
    thread_id: Option<String>,
    status: Option<String>,
    priority: Option<String>,
    source: Option<String>,
    limit: i64,
}

fn received_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) => match number.as_f64() {
            Some(number) if number.is_infinite() => {
                if number > 0.0 {
                    "Infinity"
                } else {
                    "-Infinity"
                }
            }
            _ => "number",
        },
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn enum_message(options: &[&str]) -> String {
    let quoted: Vec<String> = options
        .iter()
        .map(|option| format!("\"{option}\""))
        .collect();
    format!("Invalid option: expected one of {}", quoted.join("|"))
}

fn type_message(expected: &str, value: &Value) -> String {
    format!(
        "Invalid input: expected {expected}, received {}",
        received_name(value)
    )
}

fn required_action(entries: &serde_json::Map<String, Value>, issues: &mut Vec<Issue>) -> String {
    match entries.get("action") {
        Some(Value::String(text)) if ACTIONS.contains(&text.as_str()) => text.clone(),
        Some(Value::String(_)) => {
            issues.push(Issue::field("action", enum_message(ACTIONS)));
            String::new()
        }
        Some(other) => {
            issues.push(Issue::field("action", type_message("string", other)));
            String::new()
        }
        None => {
            issues.push(Issue::field("action", enum_message(ACTIONS)));
            String::new()
        }
    }
}

fn optional_enum(
    entries: &serde_json::Map<String, Value>,
    field: &str,
    options: &[&str],
    issues: &mut Vec<Issue>,
) -> Option<String> {
    match entries.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if options.contains(&text.as_str()) => Some(text.clone()),
        Some(Value::String(_)) => {
            issues.push(Issue::field(field, enum_message(options)));
            None
        }
        Some(other) => {
            issues.push(Issue::field(field, type_message("string", other)));
            None
        }
    }
}

fn optional_string(
    entries: &serde_json::Map<String, Value>,
    field: &str,
    issues: &mut Vec<Issue>,
) -> Option<String> {
    match entries.get(field) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => {
            issues.push(Issue::field(field, type_message("string", other)));
            None
        }
    }
}

fn optional_limit(entries: &serde_json::Map<String, Value>, issues: &mut Vec<Issue>) -> i64 {
    match entries.get("limit") {
        None | Some(Value::Null) => DEFAULT_LIMIT,
        Some(Value::Number(number)) => match number.as_f64() {
            Some(value) if value.is_finite() && value.fract() == 0.0 && value >= 1.0 => {
                if value <= MAX_LIMIT {
                    value as i64
                } else {
                    issues.push(Issue::field(
                        "limit",
                        "Too big: expected number to be <=9007199254740991".to_owned(),
                    ));
                    DEFAULT_LIMIT
                }
            }
            Some(value) if value.is_finite() && value.fract() == 0.0 => {
                issues.push(Issue::field(
                    "limit",
                    "Too small: expected number to be >=1".to_owned(),
                ));
                DEFAULT_LIMIT
            }
            _ => {
                issues.push(Issue::field(
                    "limit",
                    type_message("integer", &Value::Number(*number)),
                ));
                DEFAULT_LIMIT
            }
        },
        Some(other) => {
            issues.push(Issue::field("limit", type_message("integer", other)));
            DEFAULT_LIMIT
        }
    }
}

fn arguments_units(raw: &Value) -> Vec<u16> {
    let pretty = match serde_json::to_string_pretty(raw) {
        Ok(text) => text,
        Err(_) => String::new(),
    };
    let mut units: Vec<u16> = pretty.encode_utf16().collect();
    if units.len() > 200 {
        units.truncate(200);
        units.extend("... (truncated)".encode_utf16());
    }
    units
}

fn error_body(issues: &[Issue], raw: &Value) -> Value {
    let lines: Vec<String> = issues
        .iter()
        .map(|issue| format!("- {}: {}", issue.path, issue.message))
        .collect();
    let prefix = format!(
        "Tool input validation failed for {TOOL_LABEL}. Please fix the following errors and try again:\n{}\n\nProvided arguments: ",
        lines.join("\n")
    );
    let mut units: Vec<u16> = prefix.encode_utf16().collect();
    units.extend(arguments_units(raw));
    let mut root_errors: Vec<String> = Vec::new();
    let mut field_errors: Vec<(String, Vec<String>)> = Vec::new();
    for issue in issues {
        if issue.path == "root" {
            root_errors.push(issue.message.clone());
        } else {
            match field_errors.iter_mut().find(|(name, _)| *name == issue.path) {
                Some((_, messages)) => messages.push(issue.message.clone()),
                None => field_errors.push((issue.path.clone(), vec![issue.message.clone()])),
            }
        }
    }
    let fields: serde_json::Map<String, Value> = field_errors
        .iter()
        .map(|(name, messages)| {
            (
                name.clone(),
                json!({"errors": messages, "fields": {}}),
            )
        })
        .collect();
    json!({
        "error": true,
        "message": String::from_utf16_lossy(&units),
        "validationErrors": {"errors": root_errors, "fields": fields},
    })
}

fn validate(data: &Value) -> Result<InboxInput, Value> {
    let Some(entries) = data.as_object() else {
        return Err(error_body(
            &[Issue::root(type_message("object", data))],
            data,
        ));
    };
    let mut issues: Vec<Issue> = Vec::new();
    let unknown: Vec<&str> = entries
        .keys()
        .map(String::as_str)
        .filter(|key| !KNOWN_FIELDS.contains(key))
        .collect();
    if !unknown.is_empty() {
        let quoted: Vec<String> = unknown.iter().map(|key| format!("'{key}'")).collect();
        issues.push(Issue::root(format!(
            "Unrecognized key(s) in object: {}",
            quoted.join(", ")
        )));
    }
    let action = required_action(entries, &mut issues);
    let status = optional_enum(entries, "status", STATUSES, &mut issues);
    let priority = optional_enum(entries, "priority", PRIORITIES, &mut issues);
    let source = optional_string(entries, "source", &mut issues);
    let thread_id = optional_string(entries, "threadId", &mut issues);
    let _id = optional_string(entries, "id", &mut issues);
    let _query = optional_string(entries, "query", &mut issues);
    let limit = optional_limit(entries, &mut issues);
    if issues.is_empty() {
        return Ok(InboxInput {
            action,
            thread_id,
            status,
            priority,
            source,
            limit,
        });
    }
    Err(error_body(&issues, data))
}
const LIST_SQL: &str = r#"SELECT id, source, kind, priority, status, summary,
       "coalescedCount" AS coalesced_count, "createdAt" AS created_at, "updatedAt" AS updated_at
FROM mastra_notifications
WHERE "threadId" = $1 AND status = ANY($2)
  AND ($3::text IS NULL OR priority = $3)
  AND ($4::text IS NULL OR source = $4)
ORDER BY "createdAt" DESC, id DESC
LIMIT $5"#;

const MARK_SEEN_SQL: &str = r#"UPDATE mastra_notifications SET
    status = 'seen', "seenAt" = now(), "seenAtZ" = now(),
    "updatedAt" = now(), "updatedAtZ" = now()
WHERE "threadId" = $1 AND id = ANY($2)"#;

#[derive(sqlx::FromRow)]
struct StoredRow {
    id: String,
    source: String,
    kind: String,
    priority: String,
    status: String,
    summary: String,
    coalesced_count: i32,
    created_at: chrono::NaiveDateTime,
    updated_at: chrono::NaiveDateTime,
}

fn timestamp_text(value: chrono::NaiveDateTime) -> String {
    value.format("%Y-%m-%dT%H:%M:%S%.3f").to_string()
}

fn row_json(row: &StoredRow, marked_seen: bool) -> Value {
    json!({
        "id": row.id,
        "source": row.source,
        "kind": row.kind,
        "priority": row.priority,
        "status": if marked_seen { "seen" } else { row.status.as_str() },
        "summary": row.summary,
        "coalescedCount": row.coalesced_count,
        "createdAt": timestamp_text(row.created_at),
        "updatedAt": timestamp_text(row.updated_at),
    })
}

fn list_response(rows: &[StoredRow], has_more: bool) -> Value {
    let notifications: Vec<Value> = rows
        .iter()
        .map(|row| {
            let marked = UNREAD_STATUSES.contains(&row.status.as_str());
            row_json(row, marked)
        })
        .collect();
    let count = notifications.len();
    json!({"notifications": notifications, "hasMore": has_more, "count": count})
}

fn unsupported_action(action: &str) -> Value {
    json!({
        "content": format!(
            "notification_inbox action \"{action}\" is not available on the native route yet; only \"list\" is implemented."
        ),
        "notifications": [],
        "hasMore": false,
        "count": 0,
        "isError": true,
    })
}

fn db_failure(error: &sqlx::Error) -> Value {
    json!({
        "content": format!("Failed to list notifications: {error}"),
        "notifications": [],
        "hasMore": false,
        "count": 0,
        "isError": true,
    })
}

fn list_scope(data: &Value, input: &InboxInput) -> Result<String, Value> {
    match input.thread_id.filter(|thread| !thread.is_empty()) {
        Some(thread) => Ok(thread),
        None => Err(error_body(
            &[Issue::field("threadId", "Required".to_owned())],
            data,
        )),
    }
}

async fn fetch_rows(
    transaction: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    statuses: &[String],
    input: &InboxInput,
) -> Result<Vec<StoredRow>, sqlx::Error> {
    sqlx::query_as::<_, StoredRow>(LIST_SQL)
        .bind(thread_id)
        .bind(statuses)
        .bind(input.priority.as_deref())
        .bind(input.source.as_deref())
        .bind(input.limit + 1)
        .fetch_all(transaction)
        .await
}

async fn list(pool: &PgPool, data: &Value, thread_id: &str, input: &InboxInput) -> Value {
    let statuses: Vec<String> = match input.status {
        Some(status) => vec![status],
        None => UNREAD_STATUSES.iter().map(|status| (*status).to_owned()).collect(),
    };
    let mut transaction = match pool.begin().await {
        Ok(transaction) => transaction,
        Err(error) => return db_failure(&error),
    };
    let rows = match fetch_rows(&mut transaction, thread_id, &statuses, input).await {
        Ok(rows) => rows,
        Err(error) => return db_failure(&error),
    };
    let has_more = rows.len() as i64 > input.limit;
    let displayed: Vec<StoredRow> = rows.into_iter().take(input.limit as usize).collect();
    let unread_ids: Vec<String> = displayed
        .iter()
        .filter(|row| UNREAD_STATUSES.contains(&row.status.as_str()))
        .map(|row| row.id.clone())
        .collect();
    if !unread_ids.is_empty() {
        match sqlx::query(MARK_SEEN_SQL)
            .bind(thread_id)
            .bind(&unread_ids)
            .execute(&mut *transaction)
            .await
        {
            Ok(_) => {}
            Err(error) => return db_failure(&error),
        }
    }
    match transaction.commit().await {
        Ok(_) => list_response(&displayed, has_more),
        Err(error) => db_failure(&error),
    }
}

pub(super) async fn answer(pool: &PgPool, data: &Value) -> Value {
    let input = match validate(data) {
        Ok(input) => input,
        Err(body) => return body,
    };
    if input.action != "list" {
        return unsupported_action(&input.action);
    }
    match list_scope(data, &input) {
        Ok(thread_id) => list(pool, data, &thread_id, &input).await,
        Err(body) => body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSERT_SQL: &str = r#"INSERT INTO mastra_notifications (
        id, "threadId", source, kind, priority, status, summary, "coalescedCount",
        "createdAt", "updatedAt", "deliveryAttempts"
    ) VALUES ($1, $2, 'factory-test', 'inbox-tool', 'medium', 'pending', 'inbox tool fixture', 1, now(), now(), 0)"#;

    const DELETE_SQL: &str =
        r#"DELETE FROM mastra_notifications WHERE "threadId" = ANY($1)"#;

    fn timestamp(day: u32) -> chrono::NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(2026, 12, day)
            .expect("valid day")
            .and_hms_opt(12, 0, 0)
            .expect("valid time")
    }

    fn row(id: &str, status: &str) -> StoredRow {
        StoredRow {
            id: id.to_owned(),
            source: "factory".to_owned(),
            kind: "signal".to_owned(),
            priority: "medium".to_owned(),
            status: status.to_owned(),
            summary: format!("{id} summary"),
            coalesced_count: 1,
            created_at: timestamp(16),
            updated_at: timestamp(16),
        }
    }

    #[test]
    fn list_input_matches_the_advertised_contract() {
        let input = validate(
            &json!({"action": "list", "threadId": "thread-1", "status": "pending",
                     "priority": "high", "source": "gitlab", "limit": 5}),
        )
        .expect("valid contract input");
        assert_eq!(input.action, "list");
        assert_eq!(input.thread_id.as_deref(), Some("thread-1"));
        assert_eq!(input.status.as_deref(), Some("pending"));
        assert_eq!(input.priority.as_deref(), Some("high"));
        assert_eq!(input.source.as_deref(), Some("gitlab"));
        assert_eq!(input.limit, 5);
    }

    #[test]
    fn default_limit_is_twenty() {
        let input = validate(&json!({"action": "list", "threadId": "t"}))
            .expect("valid input");
        assert_eq!(input.limit, DEFAULT_LIMIT);
    }

    #[test]
    fn missing_action_reports_the_enum_options() {
        let body = validate(&json!({"threadId": "t"})).expect_err("action is required");
        assert_eq!(body["error"], json!(true));
        let first = &body["validationErrors"]["fields"]["action"]["errors"][0];
        assert!(first.as_str().is_some_and(|text| {
            text.starts_with("Invalid option: expected one of \"list\"|\"read\"|")
        }));
    }

    #[test]
    fn unknown_enum_values_are_rejected() {
        let body =
            validate(&json!({"action": "list", "threadId": "t", "status": "bogus"}))
                .expect_err("status must be a known status");
        let first = &body["validationErrors"]["fields"]["status"]["errors"][0];
        assert!(first.as_str().is_some_and(|text| {
            text.contains("Invalid option: expected one of")
                && text.contains("\"pending\"")
        }));
    }

    #[test]
    fn limit_bounds_are_enforced() {
        let zero = validate(&json!({"action": "list", "threadId": "t", "limit": 0}))
            .expect_err("limit must be positive");
        assert_eq!(
            zero["validationErrors"]["fields"]["limit"]["errors"][0],
            json!("Too small: expected number to be >=1")
        );
        let fractional = validate(&json!({"action": "list", "threadId": "t", "limit": 1.5}))
            .expect_err("limit must be an integer");
        assert_eq!(
            fractional["validationErrors"]["fields"]["limit"]["errors"][0],
            json!("Invalid input: expected integer, received number")
        );
        let oversized =
            validate(&json!({"action": "list", "threadId": "t", "limit": 9_007_199_254_740_992u64}))
                .expect_err("limit must fit the advertised maximum");
        assert_eq!(
            oversized["validationErrors"]["fields"]["limit"]["errors"][0],
            json!("Too big: expected number to be <=9007199254740991")
        );
    }

    #[test]
    fn unknown_keys_and_non_object_roots_are_rejected() {
        let unknown =
            validate(&json!({"action": "list", "threadId": "t", "extra": 1}))
                .expect_err("additionalProperties is false");
        assert!(unknown["validationErrors"]["errors"]
            .as_array()
            .is_some_and(|errors| errors.iter().any(|error| {
                error.as_str() == Some("Unrecognized key(s) in object: 'extra'")
            })));
        let root = validate(&json!(["list"]))
            .expect_err("root must be an object");
        assert!(root["validationErrors"]["errors"]
            .as_array()
            .is_some_and(|errors| errors.iter().any(|error| {
                error.as_str() == Some("Invalid input: expected object, received array")
            })));
    }

    #[test]
    fn list_without_thread_scope_is_rejected() {
        let input = validate(&json!({"action": "list"})).expect("schema is valid");
        let body = list_scope(&json!({"action": "list"}), &input).expect_err("scope is required");
        assert_eq!(
            body["validationErrors"]["fields"]["threadId"]["errors"][0],
            json!("Required")
        );
    }

    #[test]
    fn list_response_marks_unread_rows_seen_and_reports_shape() {
        let rows = vec![row("n1", "pending"), row("n2", "dismissed"), row("n3", "failed")];
        let body = list_response(&rows, true);
        assert_eq!(body["count"], json!(3));
        assert_eq!(body["hasMore"], json!(true));
        assert_eq!(body["notifications"][0]["status"], json!("seen"));
        assert_eq!(body["notifications"][1]["status"], json!("dismissed"));
        assert_eq!(body["notifications"][2]["status"], json!("seen"));
        assert_eq!(body["notifications"][0]["id"], json!("n1"));
        assert_eq!(body["notifications"][0]["coalescedCount"], json!(1));
        assert_eq!(
            body["notifications"][0]["createdAt"],
            json!("2026-12-16T12:00:00.000")
        );
    }

    #[test]
    fn unread_scope_is_unread_and_failed_delivery_only() {
        for status in ["pending", "delivered", "failed"] {
            assert!(UNREAD_STATUSES.contains(&status));
        }
        for status in ["seen", "dismissed", "archived", "discarded"] {
            assert!(!UNREAD_STATUSES.contains(&status));
        }
    }

    #[test]
    fn unsupported_actions_report_honestly() {
        let body = unsupported_action("read");
        assert_eq!(body["isError"], json!(true));
        assert_eq!(body["count"], json!(0));
        assert!(body["content"]
            .as_str()
            .is_some_and(|text| text.contains("read") && text.contains("only \"list\"")));
    }

    #[tokio::test]
    #[ignore = "requires the disposable Factory catalog database"]
    async fn persisted_thread_notifications_list_through_native_dispatch() {
        assert_eq!(
            std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
            Ok("yes")
        );
        let database = std::env::var("DATABASE_URL")
            .expect("DATABASE_URL names the disposable parity database");
        assert!(database.contains("127.0.0.1:54339/scarlett_rust_parity"));
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&database)
            .await
            .expect("connect to disposable catalog PostgreSQL");
        let mut connection = pool.acquire().await.expect("acquire schema connection");
        crate::fresh_schema::ensure_public_schema(&mut connection)
            .await
            .expect("initialize disposable catalog schema");
        drop(connection);
        let threads = vec!["inbox-tool-a".to_owned(), "inbox-tool-b".to_owned()];
        sqlx::query(DELETE_SQL)
            .bind(&threads)
            .execute(&pool)
            .await
            .expect("clear fixtures");
        sqlx::query(INSERT_SQL)
            .bind("inbox-tool-a-1")
            .bind("inbox-tool-a")
            .execute(&pool)
            .await
            .expect("seed thread a record");
        sqlx::query(INSERT_SQL)
            .bind("inbox-tool-b-1")
            .bind("inbox-tool-b")
            .execute(&pool)
            .await
            .expect("seed thread b record");
        let listed = super::answer(&pool, &json!({"action": "list", "threadId": "inbox-tool-a"})).await;
        assert_eq!(listed["count"], json!(1));
        assert_eq!(listed["hasMore"], json!(false));
        assert_eq!(listed["notifications"][0]["id"], json!("inbox-tool-a-1"));
        assert_eq!(listed["notifications"][0]["status"], json!("seen"));
        let other = super::answer(&pool, &json!({"action": "list", "threadId": "inbox-tool-b"})).await;
        assert_eq!(other["count"], json!(1));
        assert_eq!(other["notifications"][0]["id"], json!("inbox-tool-b-1"));
        let reread = super::answer(&pool, &json!({"action": "list", "threadId": "inbox-tool-a"})).await;
        assert_eq!(reread["count"], json!(0));
        sqlx::query(DELETE_SQL)
            .bind(&threads)
            .execute(&pool)
            .await
            .expect("clear fixtures");
    }
}
