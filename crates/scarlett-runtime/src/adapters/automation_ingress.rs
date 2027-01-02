use chrono::{SubsecRound as _, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Json};

pub enum Enqueue {
    Missing,
    Stale,
    Committed,
    Refused,
    Replayed(Value),
}

pub async fn enqueue(
    pool: &PgPool,
    org: &str,
    project: &str,
    card: &str,
    expected_revision: i64,
    identity: &str,
    decision: &Value,
) -> Result<Enqueue, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if let Some(prior) = prior_result(&mut tx, org, project, identity).await? {
        tx.commit().await?;
        return Ok(Enqueue::Replayed(prior));
    }

    let revision: Option<i64> = sqlx::query_scalar(
        "SELECT revision::bigint FROM factory_board_items WHERE id = $1::uuid \
         AND org_id = $2 AND factory_project_id = $3 FOR SHARE",
    )
    .bind(card)
    .bind(org)
    .bind(project)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(revision) = revision else {
        tx.commit().await?;
        return Ok(Enqueue::Missing);
    };
    if revision != expected_revision {
        tx.commit().await?;
        return Ok(Enqueue::Stale);
    }

    let now = Utc::now().trunc_subsecs(3);
    let result = json!({
        "status": "accepted",
        "itemId": card,
        "revision": revision,
        "code": null,
        "reason": null,
        "decisions": [decision]
    });
    let ingress_id: Option<String> = sqlx::query_scalar(
        "INSERT INTO factory_rule_ingress \
         (id, org_id, factory_project_id, identity, result, created_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, $5) \
         ON CONFLICT (org_id, factory_project_id, identity) DO NOTHING \
         RETURNING id::text",
    )
    .bind(org)
    .bind(project)
    .bind(identity)
    .bind(Json(&result))
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(ingress_id) = ingress_id else {
        let replay = prior_result(&mut tx, org, project, identity)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        tx.commit().await?;
        return Ok(Enqueue::Replayed(replay));
    };

    let evaluation_id: String = sqlx::query_scalar(
        "INSERT INTO factory_rule_evaluations (id, ingress_id, created_at) \
         VALUES (gen_random_uuid(), $1, $2) RETURNING id::text",
    )
    .bind(&ingress_id)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    let decision_id = super::work_plan_admission::insert(&mut tx, super::work_plan_admission::Decision {
        org, project, evaluation: &evaluation_id, work_item: Some(card), identity,
        source: None, chain: &json!([]),
        actor: Some(&json!({"type":"system","id":"factory-external-orchestrator"})),
        decision, status: "pending", now, completed: false,
    }).await?;
    let refused: bool = sqlx::query_scalar("SELECT status='failed' FROM factory_deferred_decisions WHERE id=$1::uuid AND org_id=$2 AND factory_project_id=$3")
        .bind(decision_id).bind(org).bind(project).fetch_one(&mut *tx).await?;
    if refused {
        let rejected = json!({"status":"rejected","itemId":card,"revision":revision,"code":"plan_required","reason":super::work_plan_admission::REFUSED,"decisions":[decision]});
        sqlx::query("UPDATE factory_rule_ingress SET result=$4 WHERE org_id=$1 AND factory_project_id=$2 AND identity=$3")
            .bind(org).bind(project).bind(identity).bind(rejected).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(if refused { Enqueue::Refused } else { Enqueue::Committed })
}

async fn prior_result(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org: &str,
    project: &str,
    identity: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT result FROM factory_rule_ingress \
         WHERE org_id = $1 AND factory_project_id = $2 AND identity = $3",
    )
    .bind(org)
    .bind(project)
    .bind(identity)
    .fetch_optional(&mut **tx)
    .await
}
