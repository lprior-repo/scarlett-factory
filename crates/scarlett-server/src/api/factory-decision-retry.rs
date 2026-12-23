use std::sync::LazyLock;

use sqlx::PgConnection;

use super::factory_decision_actions::Refusal;
use super::factory_decision_list::{DECISION_COLUMNS, Decision, ReadError, retry_phase_overtaken};

static LOCK_DECISION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {DECISION_COLUMNS} FROM factory_deferred_decisions \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid FOR UPDATE"
    )
});

static RETRY_DECISION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "UPDATE factory_deferred_decisions SET status = 'retry', attempts = 0, \
         delivery_generation = COALESCE(delivery_generation, 0) + 1, \
         available_at = date_trunc('milliseconds', statement_timestamp()), lease_owner = NULL, \
         lease_expires_at = NULL, last_error = NULL, failure_code = NULL, completed_at = NULL, \
         updated_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND status = 'failed' \
         RETURNING {DECISION_COLUMNS}"
    )
});

static MANUAL_RETRY_DECISION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "UPDATE factory_deferred_decisions SET status = 'retry', attempts = 0, \
         delivery_generation = COALESCE(delivery_generation, 0) + 1, \
         available_at = date_trunc('milliseconds', statement_timestamp()), lease_owner = NULL, \
         lease_expires_at = NULL, last_error = NULL, failure_code = NULL, completed_at = NULL, \
         approved_at = date_trunc('milliseconds', statement_timestamp()), approved_by = $4, \
         updated_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND status = 'failed' \
         RETURNING {DECISION_COLUMNS}"
    )
});

#[derive(sqlx::FromRow)]
struct ManualRetryGate {
    revision: i64,
    armed: bool,
    stale: bool,
    live_run: bool,
    pending_start: bool,
}

const LOCK_MANUAL_RETRY_CARD: &str = "SELECT b.revision::bigint AS revision, b.autonomy_armed_at IS NOT NULL AS armed, \
    CASE WHEN c.decision_id IS NOT NULL THEN \
      b.revision::bigint IS DISTINCT FROM COALESCE(c.prepared_revision, c.authorized_revision) \
    ELSE (i.result->>'revision')::numeric IS DISTINCT FROM b.revision::numeric \
      AND NOT (b.revision::numeric = (i.result->>'revision')::numeric + 1 AND EXISTS ( \
        SELECT 1 FROM factory_pending_starts own WHERE own.org_id = d.org_id \
          AND own.factory_project_id = d.factory_project_id \
          AND own.kickoff_key = 'decision:' || d.id::text || ':' || COALESCE(d.delivery_generation, 0)::text \
          AND own.prepared_response #>> '{prepared,revision}' = b.revision::text)) END AS stale, \
    EXISTS (SELECT 1 FROM factory_open_runs r WHERE r.org_id = d.org_id \
      AND r.factory_project_id = d.factory_project_id AND r.work_item_id = d.work_item_id \
      AND r.end_reason IS NULL AND r.ended_at IS NULL AND r.closed_at IS NULL) AS live_run, \
    EXISTS (SELECT 1 FROM factory_pending_starts s \
      JOIN factory_run_bindings rb ON rb.id::text = s.binding_id AND rb.org_id = s.org_id \
        AND rb.factory_project_id = s.factory_project_id \
      WHERE s.org_id = d.org_id AND s.factory_project_id = d.factory_project_id \
        AND rb.work_item_id = d.work_item_id AND s.status IN ('pending', 'retry', 'leased')) AS pending_start \
    FROM factory_deferred_decisions d \
    JOIN factory_board_items b ON b.id::text = d.work_item_id \
      AND b.org_id = d.org_id AND b.factory_project_id = d.factory_project_id \
    JOIN factory_rule_evaluations e ON e.id::text = d.evaluation_id \
    JOIN factory_rule_ingress i ON i.id::text = e.ingress_id \
      AND i.org_id = d.org_id AND i.factory_project_id = d.factory_project_id \
    LEFT JOIN factory_manual_run_consents c ON c.org_id = d.org_id \
      AND c.factory_project_id = d.factory_project_id AND c.decision_id = d.id \
      AND c.delivery_generation = COALESCE(d.delivery_generation, 0) \
    WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.id = $3::uuid \
      AND d.work_item_id = $4 AND d.decision->>'type' IN ('invokeSkill', 'sendMessage') \
      AND i.result->>'status' = 'accepted' AND i.result->>'itemId' = d.work_item_id \
      AND (i.result->>'revision') ~ '^[0-9]+$' \
      AND EXISTS (SELECT 1 FROM jsonb_array_elements(\
        CASE WHEN jsonb_typeof(i.result->'decisions') = 'array' \
          THEN i.result->'decisions' ELSE '[]'::jsonb END) AS approved(effect) \
        WHERE approved.effect = d.decision) FOR UPDATE OF b";

const GRANT_RETRY_CONSENT: &str = "INSERT INTO factory_manual_run_consents \
    (org_id, factory_project_id, decision_id, delivery_generation, actor_id, authorized_revision) \
    SELECT d.org_id, d.factory_project_id, d.id, COALESCE(d.delivery_generation, 0), $4, $5 \
    FROM factory_deferred_decisions d \
    JOIN factory_board_items b ON b.id::text = d.work_item_id \
      AND b.org_id = d.org_id AND b.factory_project_id = d.factory_project_id \
    WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.id = $3::uuid \
      AND d.status = 'retry' AND d.approved_by = $4 AND d.work_item_id IS NOT NULL \
      AND b.revision = $5 AND b.autonomy_armed_at IS NOT NULL \
    ON CONFLICT (org_id, factory_project_id, decision_id, delivery_generation) DO NOTHING";

const DELETE_FAILURE_RECEIPTS: &str = "DELETE FROM factory_attention_receipts \
    WHERE org_id = $1 AND factory_project_id = $2 AND kind = 'automation-failed' \
    AND source_id = $3 AND occurrence = $4";

pub(super) async fn retry(
    connection: &mut PgConnection,
    org: &str,
    actor: &str,
    project: &str,
    decision_id: &str,
    funding_policy_configured: bool,
) -> Result<Result<Decision, Refusal>, ReadError> {
    let Some(current) = sqlx::query_as::<_, Decision>(&LOCK_DECISION)
        .bind(org)
        .bind(project)
        .bind(decision_id)
        .fetch_optional(&mut *connection)
        .await?
    else {
        return Ok(Err(Refusal::NotApplicable));
    };
    if !current.retryable_failure() {
        return Ok(Err(Refusal::NotApplicable));
    }

    let manual_retry = !funding_policy_configured
        && current.requires_work_item_funding()
        && !current.is_gitlab_comment();
    let manual_gate = if manual_retry {
        let Some(card_id) = current.work_item_id.as_deref() else {
            return Ok(Err(Refusal::NotApplicable));
        };
        let Some(gate) = sqlx::query_as::<_, ManualRetryGate>(LOCK_MANUAL_RETRY_CARD)
            .bind(org)
            .bind(project)
            .bind(decision_id)
            .bind(card_id)
            .fetch_optional(&mut *connection)
            .await?
        else {
            return Ok(Err(Refusal::SpendingPolicyRequired));
        };
        if gate.stale {
            return Ok(Err(Refusal::Stale));
        }
        if !gate.armed {
            return Ok(Err(Refusal::ManualRetryUnarmed));
        }
        if gate.live_run {
            return Ok(Err(Refusal::AlreadyStarted));
        }
        if gate.pending_start {
            return Ok(Err(Refusal::KickoffPending));
        }
        Some(gate)
    } else {
        None
    };

    match retry_phase_overtaken(connection, org, project, &current).await? {
        None => return Ok(Err(Refusal::NeedsMigration)),
        Some(true) => return Ok(Err(Refusal::NotApplicable)),
        Some(false) => {}
    }

    let retry_statement = if manual_retry {
        &*MANUAL_RETRY_DECISION
    } else {
        &*RETRY_DECISION
    };
    let mut retry_query = sqlx::query_as::<_, Decision>(retry_statement)
        .bind(org)
        .bind(project)
        .bind(decision_id);
    if manual_retry {
        retry_query = retry_query.bind(actor);
    }
    let Some(updated) = retry_query.fetch_optional(&mut *connection).await? else {
        return Ok(Err(Refusal::NotApplicable));
    };

    if let Some(gate) = manual_gate {
        let granted = sqlx::query(GRANT_RETRY_CONSENT)
            .bind(org)
            .bind(project)
            .bind(decision_id)
            .bind(actor)
            .bind(gate.revision)
            .execute(&mut *connection)
            .await?;
        if granted.rows_affected() != 1 {
            return Ok(Err(Refusal::NotApplicable));
        }
    }
    sqlx::query(DELETE_FAILURE_RECEIPTS)
        .bind(org)
        .bind(project)
        .bind(decision_id)
        .bind(updated.failure_occurrence)
        .execute(&mut *connection)
        .await?;
    Ok(Ok(updated))
}
