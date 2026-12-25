use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use futures::{Stream, StreamExt};
use serde_json::Value;
use sqlx::PgPool;
use thiserror::Error;

use crate::funding_policy::{FundingAuthorization, ModelPricing};
use crate::pg::work_item_funding::{
    AttemptIdentity, CallTicket, FundingError, claim_unpriced_calls, mark_unknown_because,
    reconcile_ticket, record_provider_requests, reserve_next_call, settle_call,
    settle_call_because,
};
use crate::turn::FactoryError;
use crate::turn::controller_chat::{
    AsyncChatProvider, AsyncChatReply, CancelFlag, ChatChunkStream, TurnFuture,
};

use super::provider_usage::{FundableAsyncChatProvider, ProviderUsageOutcome, UsageHandle};
use super::{CallReceipt, CompletedUsage, RequestCosts};

const COST_LOOKUP_LIMIT: Duration = Duration::from_secs(5);
const COST_LOOKUP_BATCH: u16 = 64;
const COST_LOOKUPS_AT_ONCE: usize = 8;

#[derive(Debug, Error)]
pub enum FundedProviderError {
    #[error("funding authorization does not match the attempt identity")]
    AuthorizationMismatch,
    #[error("funding identity values are invalid")]
    InvalidIdentity,
    #[error("funding amount exceeds supported ledger range")]
    InvalidAmount,
    #[error(transparent)]
    Ledger(#[from] FundingError),
}

pub struct FundedControllerProvider {
    inner: Arc<dyn FundableAsyncChatProvider>,
    pool: PgPool,
    identity: AttemptIdentity,
    authorization: FundingAuthorization,
    logical_turn_id: String,
    provider: String,
    model: String,
    observe_settlement: Option<SettlementObserver>,
}

type SettlementObserver = Arc<dyn Fn(&str, &CompletedUsage) + Send + Sync>;

impl FundedControllerProvider {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        inner: Arc<dyn FundableAsyncChatProvider>,
        pool: PgPool,
        identity: AttemptIdentity,
        authorization: FundingAuthorization,
        logical_turn_id: impl Into<String>,
        provider: impl Into<String>,
        model: impl Into<String>,
        provider_funding_scope: impl Into<String>,
    ) -> Result<Self, FundedProviderError> {
        identity.validate()?;
        let logical_turn_id = logical_turn_id.into();
        let provider = provider.into();
        let model = model.into();
        let provider_funding_scope = provider_funding_scope.into();
        if authorization.org_id() != identity.org_id
            || authorization.project_id() != identity.factory_project_id
            || authorization.work_item_id() != identity.work_item_id
            || authorization.logical_turn_id() != logical_turn_id
            || authorization.limit_microusd() == 0
            || authorization.per_call_max_microusd() == 0
            || authorization.per_call_max_microusd() > authorization.limit_microusd()
            || authorization.provider_funding_scope() != provider_funding_scope
        {
            return Err(FundedProviderError::AuthorizationMismatch);
        }
        if logical_turn_id.trim().is_empty()
            || provider.trim().is_empty()
            || model.trim().is_empty()
            || provider_funding_scope.trim().is_empty()
        {
            return Err(FundedProviderError::InvalidIdentity);
        }
        let max = i64::try_from(authorization.per_call_max_microusd())
            .map_err(|_| FundedProviderError::InvalidAmount)?;
        if max <= 0 {
            return Err(FundedProviderError::InvalidAmount);
        }
        Ok(Self {
            inner,
            pool,
            identity,
            authorization,
            logical_turn_id,
            provider,
            model,
            observe_settlement: None,
        })
    }

    pub fn logical_turn_id(&self) -> &str {
        &self.logical_turn_id
    }

    pub fn observe_settlements(
        mut self,
        observe: impl Fn(&str, &CompletedUsage) + Send + Sync + 'static,
    ) -> Self {
        self.observe_settlement = Some(Arc::new(observe));
        self
    }
}

impl AsyncChatProvider for FundedControllerProvider {
    fn stream<'a>(
        &'a self,
        body: &'a Value,
        cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>> {
        Box::pin(async move {
            if body.get("model").and_then(Value::as_str) != Some(self.model.as_str()) {
                return Err(FactoryError::new("funded provider model mismatch"));
            }
            let max = i64::try_from(self.authorization.per_call_max_microusd())
                .map_err(|_| FactoryError::new("invalid call funding maximum"))?;
            let ticket = reserve_next_call(
                &self.pool,
                &self.identity,
                max,
                &self.provider,
                &self.model,
                self.authorization.provider_funding_scope(),
            )
            .await
            .map_err(|error| match error {
                FundingError::Database(error) => FactoryError::database(&error),
                error => FactoryError::new(error.to_string()),
            })?;

            let (reply, usage) = match self.inner.stream_with_usage(body, cancel).await {
                Ok(result) => result,
                Err(error) => {
                    settle_estimate(
                        &self.pool,
                        &ticket.ticket_id,
                        ticket.reserved_microusd,
                        "the provider request failed",
                    )
                    .await;
                    return Err(error);
                }
            };
            match reply {
                AsyncChatReply::Stream(stream) => {
                    let mut funded = FundedStream::new(
                        stream,
                        usage,
                        self.pool.clone(),
                        ticket,
                        self.observe_settlement.clone(),
                    );
                    funded.pricing = self.authorization.pricing().cloned();
                    funded.costs = self.inner.request_costs();
                    Ok(AsyncChatReply::Stream(Box::pin(funded)))
                }
                reply @ AsyncChatReply::Status { status, .. } => {
                    finish_http_failure(&self.pool, &ticket, status).await;
                    Ok(reply)
                }
            }
        })
    }
}

struct FundedStream {
    inner: ChatChunkStream,
    usage: UsageHandle,
    pool: PgPool,
    ticket: Option<CallTicket>,
    pricing: Option<ModelPricing>,
    costs: Option<RequestCosts>,
    receipt_saved: bool,
    ended: bool,
    finalizing: Option<TurnFuture<'static, bool>>,
    pending_error: Option<FactoryError>,
    settle_observer: Option<SettlementObserver>,
}

impl FundedStream {
    fn new(
        inner: ChatChunkStream,
        usage: UsageHandle,
        pool: PgPool,
        ticket: CallTicket,
        settle_observer: Option<SettlementObserver>,
    ) -> Self {
        Self {
            inner,
            usage,
            pool,
            ticket: Some(ticket),
            pricing: None,
            costs: None,
            receipt_saved: false,
            ended: false,
            finalizing: None,
            pending_error: None,
            settle_observer,
        }
    }

    fn save_receipt(&mut self) {
        if self.receipt_saved {
            return;
        }
        self.receipt_saved = true;
        if let (Some(receipt), Some(ticket)) = (self.usage.receipt(), &self.ticket)
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let (pool, id) = (self.pool.clone(), ticket.ticket_id.clone());
            handle.spawn(async move {
                let requests = receipt.to_string();
                if let Err(error) = record_provider_requests(&pool, &id, &requests, false).await {
                    tracing::warn!(ticket_id = %id, %error, "a running call's provider requests were not recorded");
                }
            });
        }
    }

    fn finalize(&mut self) {
        self.finalizing = self.finalization();
    }

    fn finalization(&self) -> Option<TurnFuture<'static, bool>> {
        let ticket = self.ticket.clone()?;
        let pool = self.pool.clone();
        let outcome = self.usage.take_terminal();
        let observer = self.settle_observer.clone();
        if let Some(mut receipt) = self.usage.receipt() {
            let costs = self.costs.clone();
            return Some(Box::pin(async move {
                let usage = match outcome {
                    Some(ProviderUsageOutcome::Completed(usage)) => Some(usage),
                    _ => None,
                };
                if let Some(charge) = usage
                    .as_ref()
                    .and_then(|usage| usage.provider_reported_cost)
                {
                    receipt.answer_charged(charge);
                }
                let id = &ticket.ticket_id;
                let reserved = ticket.reserved_microusd;
                let settled =
                    settle_receipt(&pool, id, reserved, &mut receipt, costs.as_ref(), false).await;
                if settled && let (Some(observer), Some(usage)) = (observer, usage) {
                    observer(id, &usage);
                }
                true
            }));
        }
        match outcome {
            Some(ProviderUsageOutcome::HttpFailure(status)) => {
                return Some(Box::pin(async move {
                    finish_http_failure(&pool, &ticket, status).await
                }));
            }
            Some(ProviderUsageOutcome::NotSent) => {
                return Some(Box::pin(async move {
                    settle_free(&pool, &ticket, "the call was cancelled before it was sent").await
                }));
            }
            _ => {}
        }
        let charge = resolve_charge(outcome, &ticket, self.pricing.as_ref());
        Some(Box::pin(async move {
            let id = &ticket.ticket_id;
            let reserved = ticket.reserved_microusd;
            let (usage, actual, bound) = match charge {
                Ok(charge) => charge,
                Err(why) => return settle_estimate(&pool, id, reserved, &why).await,
            };
            let settled = settle_cost(&pool, id, reserved, actual, bound).await;
            if settled && let Some(observer) = observer {
                observer(id, &usage);
            }
            true
        }))
    }
}

impl Stream for FundedStream {
    type Item = Result<Value, FactoryError>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        if let Some(finalizing) = &mut self.finalizing {
            let recovered = match finalizing.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(recovered) => recovered,
            };
            self.finalizing = None;
            if recovered {
                self.ticket = None;
            }
            if let Some(error) = self.pending_error.take() {
                return Poll::Ready(Some(Err(error)));
            }
            return Poll::Ready(None);
        }
        if self.ended {
            return Poll::Ready(None);
        }
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(item))) => {
                self.save_receipt();
                Poll::Ready(Some(Ok(item)))
            }
            Poll::Ready(Some(Err(error))) => {
                self.ended = true;
                self.pending_error = Some(error);
                self.finalize();
                let recovered = match self
                    .finalizing
                    .as_mut()
                    .map(|future| future.as_mut().poll(cx))
                {
                    Some(Poll::Pending) => return Poll::Pending,
                    Some(Poll::Ready(recovered)) => recovered,
                    None => false,
                };
                self.finalizing = None;
                if recovered {
                    self.ticket = None;
                }
                self.pending_error
                    .take()
                    .map_or(Poll::Ready(None), |error| Poll::Ready(Some(Err(error))))
            }
            Poll::Ready(None) => {
                self.ended = true;
                self.finalize();
                let recovered = match self
                    .finalizing
                    .as_mut()
                    .map(|future| future.as_mut().poll(cx))
                {
                    Some(Poll::Pending) => return Poll::Pending,
                    Some(Poll::Ready(recovered)) => recovered,
                    None => false,
                };
                self.finalizing = None;
                if recovered {
                    self.ticket = None;
                }
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for FundedStream {
    fn drop(&mut self) {
        if let Some(finalization) = self.finalization()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(finalization);
        }
    }
}

/// Keeps the whole reservation held and records why. If this cannot be
/// written the ticket stays `held` until maintenance finds its lease dead.
async fn hold_unknown(pool: &PgPool, ticket_id: &str, reason: &str) -> bool {
    tracing::warn!(%ticket_id, reason, "provider call charge is unknown");
    match mark_unknown_because(pool, ticket_id, reason).await {
        Ok(_) => true,
        Err(error) => {
            tracing::error!(%ticket_id, %error, "unknown charge was not recorded");
            false
        }
    }
}

/// A provider does not bill a request it rejected with a 4xx status. After any
/// other failure status it may have done billable work.
async fn finish_http_failure(pool: &PgPool, ticket: &CallTicket, status: u16) -> bool {
    if (400..500).contains(&status) {
        let reason = format!("the provider rejected the request with HTTP status {status}");
        settle_free(pool, ticket, &reason).await
    } else {
        let reason = format!("the provider answered with HTTP status {status}");
        settle_estimate(pool, &ticket.ticket_id, ticket.reserved_microusd, &reason).await
    }
}

async fn settle_free(pool: &PgPool, ticket: &CallTicket, reason: &str) -> bool {
    match settle_call_because(pool, &ticket.ticket_id, 0, reason).await {
        Ok(_) => true,
        Err(error) => {
            hold_unknown(
                pool,
                &ticket.ticket_id,
                &format!("settling at zero failed: {error}"),
            )
            .await
        }
    }
}

async fn settle_cost(
    pool: &PgPool,
    ticket_id: &str,
    reserved_microusd: i64,
    actual: i64,
    reason: Option<&str>,
) -> bool {
    let settled = if actual > reserved_microusd {
        hold_unknown(pool, ticket_id, "the real charge exceeds the reservation").await;
        tracing::warn!(%ticket_id, actual, reserved_microusd, "provider call overran its reservation");
        let reason = "the real charge exceeds the reservation";
        reconcile_ticket(
            pool,
            ticket_id,
            reserved_microusd,
            Some(actual),
            "scarlett",
            reason,
        )
        .await
        .map(|_| ())
    } else if let Some(reason) = reason {
        settle_call_because(pool, ticket_id, actual, reason)
            .await
            .map(|_| ())
    } else {
        settle_call(pool, ticket_id, actual).await.map(|_| ())
    };
    match settled {
        Ok(()) => true,
        Err(error) => {
            let reason = format!("settling {actual} micro-USD failed: {error}");
            hold_unknown(pool, ticket_id, &reason).await;
            false
        }
    }
}

async fn settle_estimate(
    pool: &PgPool,
    ticket_id: &str,
    reserved_microusd: i64,
    why: &str,
) -> bool {
    tracing::warn!(%ticket_id, reserved_microusd, why, "provider call settled at an estimate");
    let reason = format!("estimate, the full reservation: {why}");
    settle_cost(
        pool,
        ticket_id,
        reserved_microusd,
        reserved_microusd,
        Some(&reason),
    )
    .await
}

async fn settle_receipt(
    pool: &PgPool,
    ticket_id: &str,
    reserved_microusd: i64,
    receipt: &mut CallReceipt,
    costs: Option<&RequestCosts>,
    overdue: bool,
) -> bool {
    let reported = receipt.total().is_some();
    let cost = tokio::time::timeout(COST_LOOKUP_LIMIT, receipt.settle(costs))
        .await
        .unwrap_or_else(|_| Err("reading the provider's request records timed out".to_owned()));
    let requests = receipt.to_string();
    if requests != "?"
        && let Err(error) = record_provider_requests(pool, ticket_id, &requests, true).await
    {
        tracing::error!(%ticket_id, %error, "the call's provider requests were not recorded");
    }
    match cost {
        Ok(actual) => {
            let reason =
                (!reported).then_some("the charge was read from the provider's request records");
            settle_cost(pool, ticket_id, reserved_microusd, actual, reason).await
        }
        Err(why) if overdue || receipt.has_unnamed() => {
            settle_estimate(pool, ticket_id, reserved_microusd, &why).await
        }
        Err(why) => {
            hold_unknown(pool, ticket_id, &why).await;
            false
        }
    }
}

pub async fn settle_unpriced_calls(
    pool: &PgPool,
    costs: Option<&RequestCosts>,
) -> Result<usize, sqlx::Error> {
    let due = claim_unpriced_calls(pool, COST_LOOKUP_BATCH).await?;
    let settled = futures::stream::iter(due)
        .map(|call| async move {
            let requests = call.provider_requests.as_deref().unwrap_or("?");
            let mut receipt = CallReceipt::parse(requests);
            let (id, reserved) = (&call.ticket_id, call.reserved_microusd);
            settle_receipt(pool, id, reserved, &mut receipt, costs, call.overdue).await
        })
        .buffer_unordered(COST_LOOKUPS_AT_ONCE)
        .filter(|settled| std::future::ready(*settled))
        .count()
        .await;
    Ok(settled)
}

fn resolve_charge(
    outcome: Option<ProviderUsageOutcome>,
    ticket: &CallTicket,
    pricing: Option<&ModelPricing>,
) -> Result<(CompletedUsage, i64, Option<&'static str>), String> {
    let usage = match outcome {
        Some(ProviderUsageOutcome::Completed(usage)) => usage,
        Some(ProviderUsageOutcome::Partial(_)) => {
            return Err("the call was interrupted before its usage was complete".to_owned());
        }
        Some(ProviderUsageOutcome::HttpFailure(_) | ProviderUsageOutcome::NotSent) => {
            return Err("the provider produced no completion".to_owned());
        }
        Some(ProviderUsageOutcome::Missing | ProviderUsageOutcome::Pending) | None => {
            return Err("the call ended without provider usage".to_owned());
        }
    };
    if usage.provider.as_deref() != Some(ticket.provider.as_str()) {
        return Err("the usage is not attributed to the funded provider".to_owned());
    }
    let (amount, bound) = match usage.provider_reported_cost {
        Some(amount) => (amount, None),
        None => {
            let pricing = pricing.ok_or("no pricing is configured for this funding entry")?;
            let model = usage
                .model
                .as_deref()
                .ok_or("the provider reported no model")?;
            if model != ticket.model && !pricing.covers_reported_model(model) {
                return Err(format!(
                    "the pricing does not cover reported model {model:?}"
                ));
            }
            let amount = pricing
                .charge_microusd(&usage.billable)
                .map_err(|error| error.to_string())?;
            (amount, pricing.upper_bound_reason(&usage.billable))
        }
    };
    Ok((usage, amount, bound))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_recovery_stays_armed_until_finalization_completes() {
        let pool = PgPool::connect_lazy("postgres://postgres:postgres@localhost/funding_test")
            .expect("lazy pool configuration is valid");
        let ticket = CallTicket {
            ticket_id: "ticket".to_owned(),
            identity: AttemptIdentity {
                pending_start_id: "00000000-0000-4000-8000-000000000001".to_owned(),
                org_id: "org".to_owned(),
                factory_project_id: "project".to_owned(),
                work_item_id: "item".to_owned(),
                work_item_generation: 1,
                attempt_ordinal: 1,
                parent: None,
                lease_owner: "owner".to_owned(),
                claim_generation: 1,
            },
            call_number: 1,
            provider: "provider".to_owned(),
            model: "model".to_owned(),
            scope: "scope".to_owned(),
            reserved_microusd: 100,
            actual_microusd: None,
            status: crate::pg::work_item_funding::CallStatus::Held,
        };
        let mut stream = FundedStream::new(
            Box::pin(futures::stream::empty()),
            UsageHandle::default(),
            pool,
            ticket,
            None,
        );
        stream.finalizing = Some(Box::pin(std::future::pending()));
        let waker = futures::task::noop_waker();
        let mut cx = Context::from_waker(&waker);
        assert!(
            std::pin::Pin::new(&mut stream)
                .poll_next(&mut cx)
                .is_pending()
        );
        assert!(stream.ticket.is_some());

        stream.finalizing = Some(Box::pin(async { false }));
        assert!(matches!(
            std::pin::Pin::new(&mut stream).poll_next(&mut cx),
            Poll::Ready(None)
        ));
        assert!(stream.ticket.is_some());

        stream.finalizing = Some(Box::pin(async { true }));
        assert!(matches!(
            std::pin::Pin::new(&mut stream).poll_next(&mut cx),
            Poll::Ready(None)
        ));
        assert!(stream.ticket.is_none());
    }
}
