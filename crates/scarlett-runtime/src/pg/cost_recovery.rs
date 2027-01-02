use sqlx::{PgPool, Postgres, Transaction};

use super::work_item_funding::{
    AttemptIdentity, CallStatus, CallTicket, FundingError, Settlement, adopt_current_retry_in,
    read_ticket, reserve_next_call_in, settle_call_in_inner, ticket_from_row,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallRecovery {
    Existing(CallTicket),
    Reserved(CallTicket),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallCancellation {
    NotSent,
    ProviderRejected(u16),
}

pub async fn recover_next_call(
    pool: &PgPool,
    identity: &AttemptIdentity,
    max_microusd: i64,
    provider: &str,
    model: &str,
    scope: &str,
) -> Result<CallRecovery, FundingError> {
    let mut tx = pool.begin().await?;
    let recovery =
        recover_next_call_in(&mut tx, identity, max_microusd, provider, model, scope).await;
    super::work_item_funding::finish_reservation(tx,recovery).await
}

pub async fn recover_next_call_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    max_microusd: i64,
    provider: &str,
    model: &str,
    scope: &str,
) -> Result<CallRecovery, FundingError> {
    identity.validate()?;
    if max_microusd <= 0 {
        return Err(FundingError::InvalidAmount);
    }
    adopt_current_retry_in(tx, identity).await?;
    let row = sqlx::query(
        "SELECT ticket_id::text, pending_start_id::text, org_id, factory_project_id, work_item_id, \
         work_item_generation, attempt_ordinal, parent, lease_owner, claim_generation, call_number, \
         provider, model, scope, reserved_microusd, actual_microusd, status \
         FROM factory_work_item_funding_tickets \
         WHERE pending_start_id = $1::uuid AND work_item_generation = $2 AND attempt_ordinal = $3 \
         AND status IN ('held', 'unknown') ORDER BY call_number LIMIT 1 FOR UPDATE",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(row) = row {
        let ticket = ticket_from_row(row)?;
        if ticket.reserved_microusd != max_microusd
            || ticket.provider != provider
            || ticket.model != model
            || ticket.scope != scope
        {
            return Err(FundingError::TicketConflict);
        }
        return Ok(CallRecovery::Existing(ticket));
    }
    reserve_next_call_in(tx, identity, max_microusd, provider, model, scope)
        .await
        .map(CallRecovery::Reserved)
}

pub async fn cancel_call(
    pool: &PgPool,
    ticket_id: &str,
    outcome: CallCancellation,
) -> Result<Settlement, FundingError> {
    let mut tx = pool.begin().await?;
    let settlement = cancel_call_in(&mut tx, ticket_id, outcome).await?;
    tx.commit().await?;
    Ok(settlement)
}

pub async fn cancel_call_in(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
    outcome: CallCancellation,
) -> Result<Settlement, FundingError> {
    let reason = match outcome {
        CallCancellation::NotSent => "the call was cancelled before it was sent".to_owned(),
        CallCancellation::ProviderRejected(status) if (400..500).contains(&status) => {
            format!("the provider rejected the request with HTTP status {status}")
        }
        CallCancellation::ProviderRejected(_) => return Err(FundingError::UnresolvedCalls),
    };
    let ticket = read_ticket(tx, ticket_id, true)
        .await?
        .ok_or(FundingError::MissingTicket)?;
    if ticket.status != CallStatus::Held {
        return Err(FundingError::UnresolvedCalls);
    }
    let settlement = settle_call_in_inner(tx, ticket_id, 0, None).await?;
    sqlx::query(
        "UPDATE factory_work_item_funding_tickets SET settled_reason = COALESCE(settled_reason, $2) \
         WHERE ticket_id = $1::uuid",
    )
    .bind(ticket_id)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    release_counted_call_caps_in(tx, ticket_id).await?;
    Ok(settlement)
}

async fn release_counted_call_caps_in(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
) -> Result<(), FundingError> {
    let installed: bool = sqlx::query_scalar("SELECT to_regclass('factory_cost_calls') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await?;
    if !installed {
        return Ok(());
    }
    sqlx::query(
        "UPDATE factory_cost_calls c SET state = 'released', actual = 0, \
         actual_at = clock_timestamp() FROM factory_cost_budgets b \
         WHERE b.id = c.budget_id AND c.external_reference = $1 AND c.state = 'reserved' \
         AND b.unit <> 'microUsd'",
    )
    .bind(ticket_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
