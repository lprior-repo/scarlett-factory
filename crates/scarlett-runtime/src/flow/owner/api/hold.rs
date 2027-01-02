use super::{ENGINE_VERSION, PgPool, Postgres, Transaction, Uuid, store};
use crate::flow::store::holds;

pub use crate::flow::store::holds::Reason as HoldReason;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldChange {
    Changed,
    Unchanged,
    Missing,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Discarded {
    Discarded,
    Released,
    Started,
    Missing,
    Ended,
}

struct Locked {
    running: bool,
    begun: bool,
    execution: i32,
    next_seq: i64,
    parent: Option<Uuid>,
}

async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<Option<Locked>, sqlx::Error> {
    let row = sqlx::query_as::<_, (String, i32, i64, Option<Uuid>)>(
        "SELECT status, execution, next_seq, parent_run FROM flow.run
         WHERE project_id = $1 AND run_id = $2 AND engine_version = $3 FOR NO KEY UPDATE",
    )
    .bind(project)
    .bind(run)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|(status, execution, next_seq, parent)| Locked {
        running: matches!(status.as_str(), "running" | "waiting-budget"),
        begun: execution > 0 || next_seq > 0 || parent.is_some(),
        execution,
        next_seq,
        parent,
    }))
}

pub async fn hold(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    reason: HoldReason,
) -> Result<HoldChange, sqlx::Error> {
    change(tx, project, run, reason, true).await
}

pub async fn release(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    reason: HoldReason,
    actor: &crate::api_runs::control::Actor,
) -> Result<HoldChange, sqlx::Error> {
    let changed = change(tx, project, run, reason, false).await?;
    if changed == HoldChange::Changed {
        super::audit::record_intervention(tx, project, run, None, "release", actor).await?;
    }
    Ok(changed)
}

async fn change(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    reason: HoldReason,
    place: bool,
) -> Result<HoldChange, sqlx::Error> {
    let Some(locked) = lock(tx, project, run).await? else {
        return Ok(HoldChange::Missing);
    };
    if !locked.running {
        return Ok(HoldChange::Ended);
    }
    change_locked(tx, run, reason, place).await
}

async fn change_locked(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    reason: HoldReason,
    place: bool,
) -> Result<HoldChange, sqlx::Error> {
    let changed = if place {
        holds::place(tx, run, reason).await?
    } else {
        holds::release(tx, run, reason).await?
    };
    Ok(if changed {
        HoldChange::Changed
    } else {
        HoldChange::Unchanged
    })
}

pub async fn set_execution_paused(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    execution: i32,
    paused: bool,
    actor: &crate::api_runs::control::Actor,
) -> Result<HoldChange, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(locked) = lock(&mut tx, project, run).await? else {
        return Ok(HoldChange::Missing);
    };
    if !locked.running || locked.execution != execution {
        return Ok(HoldChange::Ended);
    }
    let changed = change_locked(&mut tx, run, HoldReason::Paused, paused).await?;
    if !paused && changed == HoldChange::Changed {
        super::audit::record_intervention(&mut tx, project, run, None, "release", actor).await?;
    }
    tx.commit().await?;
    Ok(changed)
}

pub async fn discard_api(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<Discarded, sqlx::Error> {
    let Some(locked) = lock(tx, project, run).await? else {
        return Ok(Discarded::Missing);
    };
    if !locked.running {
        return Ok(Discarded::Ended);
    }
    if locked.execution != 0 || locked.next_seq != 0 {
        return Ok(Discarded::Started);
    }
    if holds::finish(tx, run, Some(locked.parent), "cancelled", "null").await? {
        Ok(Discarded::Discarded)
    } else {
        Ok(Discarded::Started)
    }
}

pub async fn deny_api(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    reason: &str,
    actor: &crate::api_runs::control::Actor,
) -> Result<Discarded, sqlx::Error> {
    let Some(locked) = lock(tx, project, run).await? else {
        return Ok(Discarded::Missing);
    };
    if !locked.running {
        return Ok(Discarded::Ended);
    }
    if !holds::placed(tx, run, HoldReason::Approval).await? {
        return Ok(Discarded::Released);
    }
    let result = serde_json::to_string(&serde_json::json!({
        "status": "failed",
        "reason": "approval_denied",
        "message": reason,
    }))
    .map_err(|_| super::invalid("invalid denial result"))?;
    if holds::finish(tx, run, Some(locked.parent), "failed", &result).await? {
        super::audit::record_intervention(tx, project, run, None, "denial", actor).await?;
        Ok(Discarded::Discarded)
    } else {
        Ok(Discarded::Started)
    }
}

pub async fn discard(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    under: Option<HoldReason>,
) -> Result<Discarded, sqlx::Error> {
    let Some(locked) = lock(tx, project, run).await? else {
        return Ok(Discarded::Missing);
    };
    if !locked.running {
        return Ok(Discarded::Ended);
    }
    if locked.begun {
        return Ok(Discarded::Started);
    }
    if let Some(reason) = under
        && !holds::placed(tx, run, reason).await?
    {
        return Ok(Discarded::Released);
    }
    if holds::discard(tx, run).await? {
        Ok(Discarded::Discarded)
    } else {
        Ok(Discarded::Started)
    }
}

pub async fn holds(
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<Vec<HoldReason>, sqlx::Error> {
    let reasons: Vec<String> = sqlx::query_scalar(
        "SELECT h.reason FROM flow.hold h JOIN flow.run r USING (run_id)
         WHERE r.project_id = $1 AND r.run_id = $2 AND h.reason <> 'ancestor' ORDER BY h.reason",
    )
    .bind(project)
    .bind(run)
    .fetch_all(pool)
    .await?;
    reasons
        .iter()
        .map(|reason| {
            store::holds::Reason::parse(reason)
                .ok_or_else(|| super::invalid("unknown workflow hold"))
        })
        .collect()
}
