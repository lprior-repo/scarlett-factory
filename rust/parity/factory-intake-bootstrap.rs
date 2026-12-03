//! Postgres implementation of Mastra Factory's private `#ensureIntakeRoutes` bootstrap.
//!
//! Seam: embed in the factory parity module and call `ensure(pool, org_id, project_id)` before
//! route reads/writes. Inputs are the already-authorized text scope. Uses the installed schema:
//! route/lock/decision `id` columns are UUID; org/project and decision `route_id` are text;
//! route conditions, events, seeded manifest, and arrival are JSONB; positions/revisions are int4;
//! timestamps are timestamptz. The transaction lock is scoped by `(org_id, factory_project_id)`.

use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};

const ACTOR: &str = "factory";
const ORIGINAL_DEFAULT_KEYS: &[&str] = &["outside-authors"];
const RETIRED_REASON: &str = "Switched off: pull requests now link to the card of the issue they close on their own, and only the rule `Trusted pull requests take a waiting issue to Review` moves a waiting card. Add a card-move rule on pull_request.opened to move cards the way this route did.";
const RETIRED_WHEN: &str = r#"{"operator":"AND","conditions":[{"field":"source.kind","operator":"equals","value":"pull_request"},{"field":"item.trusted","operator":"equals","value":true},{"field":"pullRequest.closesIssue","operator":"equals","value":true},{"field":"closedIssue.phase","operator":"in","value":["intake"]},{"field":"closedIssue.hasPullRequest","operator":"equals","value":false}]}"#;

struct DefaultRoute {
    key: &'static str,
    name: &'static str,
    on: Value,
    when: Option<Value>,
    phase: &'static str,
    join_closed_issue: bool,
    new_projects_only: bool,
}

fn defaults() -> Vec<DefaultRoute> {
    vec![
        DefaultRoute {
            key: "outside-authors",
            name: "Outside authors wait in Intake",
            on: json!(["work_item.opened"]),
            when: Some(
                json!({"operator":"AND","conditions":[{"field":"source.integration","operator":"in","value":["github","gitlab"]},{"field":"item.trusted","operator":"equals","value":false}]}),
            ),
            phase: "intake",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "outside-author-pull-requests",
            name: "Pull requests from outside authors wait in Intake",
            on: json!(["pull_request.opened"]),
            when: Some(
                json!({"operator":"AND","conditions":[{"field":"source.integration","operator":"in","value":["github","gitlab"]},{"field":"source.kind","operator":"equals","value":"pull_request"},{"field":"item.trusted","operator":"equals","value":false}]}),
            ),
            phase: "intake",
            join_closed_issue: false,
            new_projects_only: true,
        },
        DefaultRoute {
            key: "pull-requests",
            name: "Pull requests go to Review",
            on: json!(["pull_request.opened"]),
            when: Some(
                json!({"operator":"AND","conditions":[{"field":"source.kind","operator":"equals","value":"pull_request"}]}),
            ),
            phase: "pr-review",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "closed-completed",
            name: "Closed issues go to Done",
            on: json!(["work_item.closed"]),
            when: Some(
                json!({"operator":"AND","conditions":[{"field":"event.reason","operator":"equals","value":"completed"}]}),
            ),
            phase: "done",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "closed-canceled",
            name: "Issues closed as not planned go to Canceled",
            on: json!(["work_item.closed"]),
            when: Some(
                json!({"operator":"AND","conditions":[{"field":"event.reason","operator":"equals","value":"canceled"}]}),
            ),
            phase: "canceled",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "reopened",
            name: "Reopened issues go back to Intake",
            on: json!(["work_item.reopened"]),
            when: None,
            phase: "intake",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "pull-request-merged",
            name: "Merged pull requests go to Done",
            on: json!(["pull_request.merged"]),
            when: None,
            phase: "done",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "pull-request-closed",
            name: "Pull requests closed unmerged go to Canceled",
            on: json!(["pull_request.closed"]),
            when: Some(
                json!({"operator":"AND","conditions":[{"field":"source.kind","operator":"equals","value":"pull_request"}]}),
            ),
            phase: "canceled",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "pull-request-closed-issue",
            name: "Issues whose pull request closed unmerged go back to Intake",
            on: json!(["pull_request.closed"]),
            when: Some(
                json!({"operator":"AND","conditions":[{"field":"source.kind","operator":"not_equals","value":"pull_request"}]}),
            ),
            phase: "intake",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "pull-request-updated",
            name: "Pushes to a reviewed pull request re-review it",
            on: json!(["pull_request.synchronized"]),
            when: None,
            phase: "pr-review",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "pull-request-review-requested",
            name: "Requested reviews go to Review",
            on: json!(["pull_request.review_requested"]),
            when: None,
            phase: "pr-review",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "linked-pull-request",
            name: "Trusted pull requests take a waiting issue to Review",
            on: json!(["pull_request.opened"]),
            when: Some(
                json!({"operator":"AND","conditions":[{"field":"pullRequest.trusted","operator":"equals","value":true},{"field":"pullRequest.closesIssue","operator":"equals","value":true},{"field":"closedIssue.phase","operator":"in","value":["intake"]},{"field":"closedIssue.hasPullRequest","operator":"equals","value":false}]}),
            ),
            phase: "pr-review",
            join_closed_issue: false,
            new_projects_only: false,
        },
        DefaultRoute {
            key: "everything-else",
            name: "Everything else goes to Work › Intake",
            on: json!(["work_item.opened"]),
            when: None,
            phase: "intake",
            join_closed_issue: false,
            new_projects_only: false,
        },
    ]
}

fn manifest(raw: Option<Value>) -> Result<Vec<String>, sqlx::Error> {
    match raw {
        None | Some(Value::Null) => Ok(ORIGINAL_DEFAULT_KEYS
            .iter()
            .map(|key| (*key).to_owned())
            .collect()),
        Some(Value::Array(keys)) => keys
            .into_iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| decode_error("seeded_defaults contains a non-string entry"))
            })
            .collect(),
        Some(_) => Err(decode_error("seeded_defaults is not an array")),
    }
}

fn decode_error(message: &'static str) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        message,
    )))
}

fn current_rule_group(value: &mut Value) {
    let Some(members) = value.get_mut("conditions").and_then(Value::as_array_mut) else {
        return;
    };
    members.iter_mut().for_each(|member| {
        if member.get("conditions").is_some() {
            current_rule_group(member);
        } else if member.get("field").and_then(Value::as_str) == Some("author.trusted")
            && let Some(object) = member.as_object_mut()
        {
            object.insert("field".to_owned(), Value::String("item.trusted".to_owned()));
        }
    });
}

fn shipped_join(row: &sqlx::postgres::PgRow) -> Result<bool, sqlx::Error> {
    let board: String = row.try_get("board_key")?;
    let phase: Option<String> = row.try_get("phase_key")?;
    let condition: Option<Value> = row.try_get("when_condition")?;
    let Some(mut condition) = condition else {
        return Ok(false);
    };
    current_rule_group(&mut condition);
    Ok(board == "work"
        && phase.as_deref() == Some("pr-review")
        && condition
            == serde_json::from_str::<Value>(RETIRED_WHEN)
                .map_err(|error| decode_error_owned(error.to_string()))?)
}

async fn retire_join_routes(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    evaluator: Option<String>,
    rows: &[sqlx::postgres::PgRow],
) -> Result<Vec<String>, sqlx::Error> {
    let mut retired = Vec::new();
    for row in rows {
        let join: Option<bool> = row.try_get("join_closed_issue")?;
        let enabled: bool = row.try_get("enabled")?;
        if join != Some(true) || !enabled {
            continue;
        }
        let id: String = row.try_get("id")?;
        let revision: i32 = row.try_get("revision")?;
        let shipped = shipped_join(row)?;
        let update = sqlx::query("UPDATE factory_intake_routes SET enabled = FALSE, updated_by = $1, updated_at = date_trunc('milliseconds', statement_timestamp()), revision = revision + 1 WHERE id = $2::uuid AND revision = $3")
            .bind(ACTOR).bind(&id).bind(revision).execute(&mut **tx).await?;
        if update.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound);
        }
        retired.push(id.clone());
        if shipped {
            continue;
        }
        let board: String = row.try_get("board_key")?;
        let name: String = row.try_get("name")?;
        let key = format!("rule-retired:{id}");
        sqlx::query("INSERT INTO factory_intake_decisions (id, org_id, factory_project_id, idempotency_key, outcome, evaluator, board_key, route_id, reason, source_key, title, url, arrival, decided_at, resolved_at, resolved_by) VALUES (gen_random_uuid(), $1, $2, $3, 'rule_retired', $4, $5, $6, $7, NULL, $8, NULL, NULL, date_trunc('milliseconds', statement_timestamp()), NULL, NULL) ON CONFLICT (org_id, factory_project_id, idempotency_key) DO UPDATE SET outcome = EXCLUDED.outcome, evaluator = EXCLUDED.evaluator, board_key = EXCLUDED.board_key, route_id = EXCLUDED.route_id, reason = EXCLUDED.reason, source_key = EXCLUDED.source_key, title = EXCLUDED.title, url = EXCLUDED.url, arrival = EXCLUDED.arrival, decided_at = EXCLUDED.decided_at, resolved_at = EXCLUDED.resolved_at, resolved_by = EXCLUDED.resolved_by")
            .bind(org).bind(project).bind(key)
            .bind(evaluator.as_deref().map_or("route-list", |value| value))
            .bind(board).bind(&id).bind(RETIRED_REASON).bind(name)
            .execute(&mut **tx).await?;
    }
    Ok(retired)
}

fn decode_error_owned(message: String) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        message,
    )))
}

async fn insert_default(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    route: &DefaultRoute,
    position: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO factory_intake_routes (id, org_id, factory_project_id, name, enabled, position, when_condition, board_key, phase_key, on_events, join_closed_issue, opened_files_pull_requests, outsider_pull_requests_gated, move_to_board_key, revision, created_by, created_at, updated_by, updated_at) VALUES (gen_random_uuid(), $1, $2, $3, TRUE, $4, $5::jsonb, 'work', $6, $7::jsonb, $8, TRUE, FALSE, NULL, 1, $9, date_trunc('milliseconds', statement_timestamp()), $9, date_trunc('milliseconds', statement_timestamp()))")
        .bind(org).bind(project).bind(route.name).bind(position)
        .bind(route.when.as_ref().map(Value::to_string)).bind(route.phase)
        .bind(route.on.to_string()).bind(route.join_closed_issue).bind(ACTOR)
        .execute(&mut **tx).await?;
    Ok(())
}

/// Ensure the project's default intake routes exist without resetting administrator changes.
/// A complete lock manifest is a read-only fast path. Cold calls serialize per project in a
/// single transaction; the UPSERT also safely arbitrates the first concurrent lock-row insert.
pub(super) async fn ensure(pool: &PgPool, org: &str, project: &str) -> Result<(), sqlx::Error> {
    let warm = sqlx::query("SELECT seeded_defaults FROM factory_intake_route_locks WHERE org_id = $1 AND factory_project_id = $2")
        .bind(org).bind(project).fetch_optional(pool).await?;
    if let Some(lock) = warm {
        let seeded = manifest(lock.try_get("seeded_defaults")?)?;
        if defaults()
            .iter()
            .all(|route| seeded.iter().any(|key| key == route.key))
        {
            return Ok(());
        }
    }

    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO factory_intake_route_locks (id, org_id, factory_project_id, locked_at, seeded_defaults) VALUES (gen_random_uuid(), $1, $2, date_trunc('milliseconds', statement_timestamp()), '[]'::jsonb) ON CONFLICT (org_id, factory_project_id) DO UPDATE SET locked_at = date_trunc('milliseconds', statement_timestamp())")
        .bind(org).bind(project).execute(&mut *tx).await?;
    let lock = sqlx::query("SELECT seeded_defaults, intake_evaluator FROM factory_intake_route_locks WHERE org_id = $1 AND factory_project_id = $2 FOR UPDATE")
        .bind(org).bind(project).fetch_one(&mut *tx).await?;
    let seeded = manifest(lock.try_get("seeded_defaults")?)?;
    let evaluator: Option<String> = lock.try_get("intake_evaluator")?;
    let default_routes = defaults();
    let pending: Vec<&DefaultRoute> = default_routes
        .iter()
        .filter(|route| !seeded.iter().any(|key| key == route.key))
        .collect();
    if pending.is_empty() {
        tx.commit().await?;
        return Ok(());
    }

    let rows = sqlx::query("SELECT id::text AS id, name, enabled, position, when_condition, board_key, phase_key, join_closed_issue, revision FROM factory_intake_routes WHERE org_id = $1 AND factory_project_id = $2 ORDER BY position")
        .bind(org).bind(project).fetch_all(&mut *tx).await?;
    let retires_link = pending
        .iter()
        .any(|route| route.key == "linked-pull-request");
    let retired = if retires_link {
        retire_join_routes(&mut tx, org, project, evaluator, &rows).await?
    } else {
        Vec::new()
    };
    let (work_count, work_count_without_retired) = rows.iter().try_fold(
        (0usize, 0usize),
        |(all, remaining), row| -> Result<(usize, usize), sqlx::Error> {
            let board: String = row.try_get("board_key")?;
            if board != "work" {
                return Ok((all, remaining));
            }
            let id: String = row.try_get("id")?;
            Ok((all + 1, remaining + usize::from(!retired.contains(&id))))
        },
    )?;
    let highest = rows
        .iter()
        .try_fold(None, |maximum, row| -> Result<Option<i32>, sqlx::Error> {
            let position: i32 = row.try_get("position")?;
            Ok(Some(maximum.map_or(position, |old: i32| old.max(position))))
        })?
        .map_or(-1, |value| value);
    let mut position = highest
        .checked_add(1)
        .ok_or_else(|| sqlx::Error::Protocol("intake route position overflow".into()))?;
    let new_project = seeded.is_empty();
    let mut per_board_count = None;
    for route in &pending {
        if route.new_projects_only && !new_project {
            continue;
        }
        let count = *per_board_count.get_or_insert_with(|| {
            if route.key == "linked-pull-request" {
                work_count_without_retired
            } else {
                work_count
            }
        });
        if count >= 100 {
            continue;
        }
        insert_default(&mut tx, org, project, route, position).await?;
        position = position
            .checked_add(1)
            .ok_or_else(|| sqlx::Error::Protocol("intake route position overflow".into()))?;
        per_board_count = Some(count + 1);
    }
    let mut complete = seeded;
    complete.extend(pending.iter().map(|route| route.key.to_owned()));
    sqlx::query("UPDATE factory_intake_route_locks SET seeded_defaults = $3::jsonb WHERE org_id = $1 AND factory_project_id = $2")
        .bind(org).bind(project).bind(Value::Array(complete.into_iter().map(Value::String).collect()).to_string())
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
