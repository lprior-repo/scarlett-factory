//! Cost admission for direct agent calls made through [`RigHttp`].
//!
//! A `RigHttp` built with a [`CallFunding`] brackets every provider send with
//! `factory_agent_calls` ledger: `begin_agent_call` reserves budget before
//! the request leaves, and the reply settles the reservation. A refusal is
//! returned before any bytes reach the provider, so an over-budget agent
//! call never spends money to learn it was refused.
//!
//! Buffered replies settle from the provider-reported usage in the reply
//! body. Streamed replies settle from the usage the terminal stream frame
//! carried, and settle as unknown if the stream is abandoned first, which
//! expires the reservation instead of billing it at zero. A reply that
//! never reported usage is never billed a fabricated number.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, mpsc};
use std::task::{Context, Poll};

use futures_util::Stream;
use jiff::Timestamp;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicU32;
use std::sync::Arc;
use uuid::Uuid;

use crate::memory::om::tokens::estimate_token_count;
use crate::pg::cost_agent_calls::{
    AgentCallAuthorization, AgentCallCostContext, CallCost, actual_cost, begin_agent_call,
    begin_positioned_agent_call, record_agent_rate_limit, reservation_cost, settle_agent_call,
};
use crate::pg::work_item_funding::FundingError;
pub use crate::pg::cost_agent_calls::valid_run_id;
use crate::providers::BillableTokens;
use crate::turn::FactoryError;
use crate::turn::provider::{BodyStream, WireRequest};

/// What one send is charged for at admission: the serialized prompt
/// estimated conservatively, plus the model's full output allowance. An
/// unpriced model resolves to [`CallCost::Unknown`], which money budgets
/// refuse rather than capping with a guess.
pub fn reservation_for(model: &str, wire: &WireRequest) -> CallCost {
    reservation_cost(model, estimate_token_count(&wire.body.to_string()), None)
}

/// The token counts one reply reported, normalized across wire dialects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplyUsage {
    uncached_input: Option<u64>,
    cached_input_read: Option<u64>,
    cache_write: Option<u64>,
    output: Option<u64>,
    cached_share_unknown: bool,
    inconsistent_total: bool,
}

impl ReplyUsage {
    fn max_field(left: Option<u64>, right: Option<u64>) -> Option<u64> {
        match (left, right) {
            (Some(left), Some(right)) => Some(left.max(right)),
            (left, right) => left.or(right),
        }
    }

    /// Streams state cumulative counters across frames, so a terminal frame
    /// that omits input counters still settles against the opening frame's
    /// input and cache counts.
    fn merge(self, other: Self) -> Self {
        Self {
            uncached_input: Self::max_field(self.uncached_input, other.uncached_input),
            cached_input_read: Self::max_field(self.cached_input_read, other.cached_input_read),
            cache_write: Self::max_field(self.cache_write, other.cache_write),
            output: Self::max_field(self.output, other.output),
            cached_share_unknown: self.cached_share_unknown && other.cached_share_unknown,
            inconsistent_total: self.inconsistent_total || other.inconsistent_total,
        }
    }

    fn billable(self) -> BillableTokens {
        BillableTokens {
            uncached_input: self.uncached_input,
            cached_input_read: self.cached_input_read,
            cache_write: self.cache_write,
            output: self.output,
            cached_share_unknown: self.cached_share_unknown,
            inconsistent_total: self.inconsistent_total,
        }
    }

    /// Usage counts a reply body carried, or `None` when the body states
    /// none, which leaves the reservation to expire rather than billing a
    /// number the provider never reported.
    pub fn from_reply(body: &Value) -> Option<Self> {
        Self::from_usage(body.get("usage").filter(|usage| usage.is_object())?, body)
    }

    /// The `usage` object of a terminal stream frame, if the frame carried
    /// one. Anthropic frames nest it under `message` on `message_start` and
    /// at the top level on `message_delta`; OpenAI and Responses frames carry
    /// it at the top level.
    pub fn from_terminal_frame(frame: &Value) -> Option<Self> {
        let usage = frame
            .get("usage")
            .or_else(|| frame.pointer("/response/usage"))
            .or_else(|| frame.pointer("/message/usage"))
            .filter(|usage| usage.is_object())?;
        Self::from_usage(usage, frame)
    }

    fn from_usage(usage: &Value, body: &Value) -> Option<Self> {
        let count = |field: &str| -> Option<u64> {
            usage
                .get(field)
                .and_then(Value::as_u64)
                .or_else(|| {
                    usage
                        .get(field)
                        .and_then(Value::as_i64)
                        .and_then(|value| u64::try_from(value).ok())
                })
        };
        let chat = body.get("choices").is_some_and(Value::is_array)
            || usage.get("prompt_tokens").is_some();
        let (input_field, output_field) = if chat {
            ("prompt_tokens", "completion_tokens")
        } else {
            ("input_tokens", "output_tokens")
        };
        let stated = |field: &str| usage.get(field).is_some();
        if !stated(input_field) && !stated(output_field) {
            return None;
        }
        let input = count(input_field);
        let output = count(output_field);
        let cached_input_read = if chat {
            usage
                .pointer("/prompt_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
        } else {
            count("cache_read_input_tokens")
        };
        let cache_write = if chat {
            None
        } else {
            count("cache_creation_input_tokens")
        };
        let uncached_input = match input {
            Some(input) => Some(
                input
                    .checked_sub(cached_input_read.unwrap_or(0))?
                    .checked_sub(cache_write.unwrap_or(0))?,
            ),
            None => None,
        };
        Some(Self {
            uncached_input,
            cached_input_read,
            cache_write,
            output,
            cached_share_unknown: !chat && cached_input_read.is_none() && cache_write.is_none(),
            inconsistent_total: match (input, output) {
                (Some(input), Some(output)) => states_other_total(usage, input, output),
                _ => false,
            },
        })
    }
}

fn states_other_total(usage: &Value, input: u64, output: u64) -> bool {
    usage
        .get("total_tokens")
        .and_then(Value::as_u64)
        .is_some_and(|total| input.checked_add(output) != Some(total))
}

/// The budget identity one client sends under. Held by `RigHttp` when the
/// route that built it authenticated a project; absent for unscoped clients,
/// which stay unbilled rather than being charged to a guessed project.
///
/// The identity is owned so a route can hand it to background work without
/// borrowing the request. It is built from an authenticated project scope, a
/// stored model route, and the run and agent identities; a caller-supplied
/// project id is never accepted on its own.
#[derive(Clone)]
pub struct CallFunding {
    pool: sqlx::PgPool,
    org_id: String,
    project_id: Uuid,
    agent_id: String,
    run_id: String,
    tier: String,
    provider: String,
    model: String,
    position: Option<Arc<CallPosition>>,
}

struct CallPosition {
    key: Sha256,
    round: AtomicU32,
}

impl CallFunding {
    /// The identity is validated here so a malformed scope fails before any
    /// request is attempted.
    pub fn new(
        pool: sqlx::PgPool,
        org_id: impl Into<String>,
        project_id: Uuid,
        agent_id: impl Into<String>,
        run_id: impl Into<String>,
        tier: impl Into<String>,
        provider: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<Self, FundingError> {
        let funding = Self {
            pool,
            org_id: org_id.into(),
            project_id,
            agent_id: agent_id.into(),
            run_id: run_id.into(),
            tier: tier.into(),
            provider: provider.into(),
            model: model.into(),
            position: None,
        };
        funding.context().validate()?;
        Ok(funding)
    }

    pub fn with_position(mut self, actor: &str, round: u32) -> Self {
        let mut key = Sha256::new();
        key.update(b"scarlett.agent-provider-position.v1");
        key.update(self.project_id.as_bytes());
        for part in [&self.org_id[..], actor, &self.run_id, &self.agent_id, &self.provider, &self.model] {
            key.update((part.len() as u64).to_be_bytes());
            key.update(part.as_bytes());
        }
        self.position = Some(Arc::new(CallPosition { key, round: AtomicU32::new(round) }));
        self
    }

    pub(crate) fn round(&self) -> u32 {
        self.position.as_ref().map_or(0, |p| p.round.load(Ordering::Relaxed))
    }

    pub(crate) fn advance(&self) -> Result<(), FactoryError> {
        if let Some(position) = &self.position {
            position.round.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |round| round.checked_add(1))
                .map_err(|_| FactoryError::new("Agent provider call position exhausted"))?;
        }
        Ok(())
    }

    fn context(&self) -> AgentCallCostContext<'_> {
        AgentCallCostContext {
            org_id: &self.org_id,
            project_id: self.project_id,
            agent_id: &self.agent_id,
            run_id: &self.run_id,
            tier: &self.tier,
            provider: &self.provider,
            model: &self.model,
            at: Timestamp::now(),
        }
    }

    /// Reserves budget for one send, or returns the refusal before dispatch.
    pub async fn admit(&self, wire: &WireRequest) -> Result<Uuid, FactoryError> {
        let body = wire.body.to_string();
        let cost = reservation_cost(&self.model, estimate_token_count(&body), None);
        let authorization = match &self.position {
            Some(position) => {
                let mut key = position.key.clone();
                key.update(self.round().to_be_bytes());
                let mut id = [0; 16];
                id.copy_from_slice(&key.finalize()[..16]);
                let mut digest = Sha256::new();
                digest.update((wire.path.len() as u64).to_be_bytes());
                digest.update(wire.path.as_bytes());
                digest.update(body.as_bytes());
                begin_positioned_agent_call(&self.pool, self.context(), cost, Uuid::from_bytes(id), &digest.finalize().into()).await
            }
            None => begin_agent_call(&self.pool, self.context(), cost, None).await,
        };
        match authorization {
            Ok(AgentCallAuthorization::Reserved(reservation))
            | Ok(AgentCallAuthorization::PassThrough(reservation)) => Ok(reservation.call_id),
            Err(error) => Err(refusal(error)),
        }
    }

    /// The cost the reply's reported usage prices at, or `None` when the
    /// usage is missing or unpriceable, which leaves the call expired.
    pub fn actual(&self, usage: ReplyUsage) -> Option<i64> {
        actual_cost(&self.model, &usage.billable())
    }

    /// What a buffered reply settles at. A provider that rejected the request
    /// itself (4xx) did no generation and is charged nothing; a transport
    /// failure, a 5xx, or a successful reply without usage stays unknown, so
    /// it expires instead of being billed a fabricated zero.
    pub fn buffered_actual(&self, status: u16, body: Option<&Value>) -> Option<i64> {
        let priced = if (200..300).contains(&status) {
            body.and_then(ReplyUsage::from_reply)
                .and_then(|usage| self.actual(usage))
        } else {
            None
        };
        status_adjustment(status, priced)
    }

    /// What a streamed body settles at once it ends, fails, or is dropped.
    pub fn stream_actual(&self, status: u16, usage: Option<ReplyUsage>) -> Option<i64> {
        status_adjustment(status, usage.and_then(|usage| self.actual(usage)))
    }

    pub async fn settle(&self, call_id: Uuid, actual_microusd: Option<i64>) {
        if let Err(error) =
            settle_agent_call(&self.pool, call_id, actual_microusd, Timestamp::now()).await
        {
            tracing::warn!(%call_id, %error, "agent call settlement failed");
        }
    }
}

/// A provider that rejected the request itself did no generation, so the
/// call settles at zero. Every other outcome keeps the price that the reply
/// reported, and a missing or unpriceable price stays unknown rather than
/// becoming a fabricated zero.
fn status_adjustment(status: u16, priced: Option<i64>) -> Option<i64> {
    if (400..500).contains(&status) {
        Some(0)
    } else {
        priced
    }
}

pub(crate) fn refusal(error: FundingError) -> FactoryError {
    match error {
        FundingError::Database(error) => FactoryError::database(&error),
        FundingError::TicketConflict => FactoryError::answered("Provider call position conflicts with a different request", Some(409)),
        FundingError::CallAlreadyReserved { .. } => FactoryError::answered("Provider call already recorded; replay was refused", Some(409)),
        FundingError::AgentGoalApprovalRequired { call_id, approval_id } => {
            FactoryError::goal_approval(super::AgentGoalApproval { call_id, approval_id })
        }
        error => FactoryError::new(error.to_string()),
    }
}

/// Merges the usage every stream frame stated, so the reservation can be
/// settled from the terminal frame after the body has been consumed.
pub(crate) struct UsageTail {
    framer: rig_core::http_client::framing::SseFramer,
    usage: Option<ReplyUsage>,
}

impl Default for UsageTail {
    fn default() -> Self {
        Self {
            framer: rig_core::http_client::framing::SseFramer::new(),
            usage: None,
        }
    }
}

impl UsageTail {
    pub(crate) fn push(&mut self, chunk: &[u8]) {
        for event in self.framer.push(chunk) {
            let Ok(event) = event else { continue };
            let data = event.data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(frame) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            let Some(usage) = ReplyUsage::from_terminal_frame(&frame) else {
                continue;
            };
            self.usage = Some(match self.usage.take() {
                Some(previous) => previous.merge(usage),
                None => usage,
            });
        }
    }

    pub(crate) fn take(&mut self) -> Option<ReplyUsage> {
        self.usage.take()
    }
}

/// Settlement runs on its own runtime, not the caller's. A `RigHttp` can be
/// driven through `RigProvider`'s current-thread runtime with `block_on`, and
/// a task spawned there is never polled once `block_on` returns, which would
/// strand the reservation until it expires. A dedicated thread keeps
/// settlement moving under every caller.
static SETTLEMENT_RUNTIME: LazyLock<Option<tokio::runtime::Handle>> = LazyLock::new(|| {
    let (send, recv) = mpsc::channel();
    let _join = std::thread::Builder::new()
        .name("agent-call-settlement".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(_) => {
                    let _ = send.send(None);
                    return;
                }
            };
            let handle = runtime.handle().clone();
            if send.send(Some(handle)).is_err() {
                return;
            }
            runtime.block_on(std::future::pending::<()>());
        })
        .ok()?;
    drop(_join);
    recv.recv().ok().flatten()
});

fn settlement_runtime() -> Option<&'static tokio::runtime::Handle> {
    SETTLEMENT_RUNTIME.as_ref()
}

/// One admission spent by one streamed reply.
pub struct Settlement {
    funding: CallFunding,
    call_id: Uuid,
    done: AtomicBool,
}

impl Settlement {
    pub fn new(funding: CallFunding, call_id: Uuid) -> Self {
        Self {
            funding,
            call_id,
            done: AtomicBool::new(false),
        }
    }

    /// Settles once. `actual_microusd` is priced from the usage the stream
    /// reported; `None` records the charge as unknown.
    pub fn settle_buffered(&self, status: u16, body: Option<&Value>) {
        let actual = self.funding.buffered_actual(status, body);
        self.settle(actual);
    }

    pub fn settle(&self, actual_microusd: Option<i64>) {
        if self.done.swap(true, Ordering::AcqRel) {
            return;
        }
        self.spawn_settlement(actual_microusd);
    }

    pub(crate) async fn record_rate_limit(&self) -> Result<(), FactoryError> {
        if self.funding.position.is_some() {
            record_agent_rate_limit(&self.funding.pool, self.call_id).await.map_err(refusal)?;
            self.done.store(true, Ordering::Release);
        } else {
            self.settle(Some(0));
        }
        Ok(())
    }

    fn spawn_settlement(&self, actual_microusd: Option<i64>) {
        let funding = self.funding.clone();
        let call_id = self.call_id;
        let Some(runtime) = settlement_runtime() else {
            tracing::warn!(%call_id, "agent call left reserved: settlement runtime unavailable");
            return;
        };
        crate::background::dispatch_on(runtime, async move {
            funding.settle(call_id, actual_microusd).await;
        });
    }
}

impl Drop for Settlement {
    fn drop(&mut self) {
        if !self.done.swap(true, Ordering::AcqRel) {
            self.spawn_settlement(None);
        }
    }
}

/// Wraps a streamed body so its reservation settles exactly once: from the
/// usage the terminal frame carried, or as unknown when the body fails or is
/// dropped before reporting any.
pub struct FundedBody {
    settlement: Settlement,
    tail: UsageTail,
    body: BodyStream,
    status: u16,
}

impl FundedBody {
    pub fn new(
        funding: CallFunding,
        call_id: Uuid,
        status: u16,
        body: BodyStream,
    ) -> Self {
        Self::from_settlement(Settlement::new(funding, call_id), status, body)
    }

    pub fn from_settlement(settlement: Settlement, status: u16, body: BodyStream) -> Self {
        Self {
            settlement,
            tail: UsageTail::default(),
            body,
            status,
        }
    }

    fn finish(&mut self) {
        let usage = self.tail.take();
        let actual = self.settlement.funding.stream_actual(self.status, usage);
        self.settlement.settle(actual);
    }
}

impl Stream for FundedBody {
    type Item = Result<bytes::Bytes, FactoryError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.body.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                this.tail.push(&chunk);
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(error))) => {
                this.finish();
                Poll::Ready(Some(Err(error)))
            }
            Poll::Ready(None) => {
                this.finish();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for FundedBody {
    fn drop(&mut self) {
        if !self.settlement.done.load(Ordering::Acquire) {
            self.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replies_without_usage_stay_unknown() {
        assert!(ReplyUsage::from_reply(&json!({})).is_none());
    }

    #[test]
    fn openai_chat_usage_prices_both_cache_classes() {
        let body = json!({
            "choices": [{"message": {"role": "assistant"}}],
            "usage": {
                "prompt_tokens": 900,
                "completion_tokens": 100,
                "total_tokens": 1000,
                "prompt_tokens_details": {"cached_tokens": 400},
            }
        });
        let usage = ReplyUsage::from_reply(&body).expect("usage");
        assert_eq!(usage.cached_input_read, Some(400));
        assert_eq!(usage.uncached_input, Some(500));
        assert_eq!(usage.output, Some(100));
        assert_eq!(usage.cache_write, None);
        assert!(!usage.cached_share_unknown);
        assert!(!usage.inconsistent_total);
    }

    #[test]
    fn anthropic_usage_splits_cache_read_and_write() {
        let body = json!({
            "usage": {
                "input_tokens": 900,
                "output_tokens": 100,
                "cache_read_input_tokens": 300,
                "cache_creation_input_tokens": 200,
            }
        });
        let usage = ReplyUsage::from_reply(&body).expect("usage");
        assert_eq!(usage.uncached_input, Some(400));
        assert_eq!(usage.cached_input_read, Some(300));
        assert_eq!(usage.cache_write, Some(200));
        assert!(!usage.cached_share_unknown);
    }

    #[test]
    fn responses_usage_without_cache_counters_marks_share_unknown() {
        let body = json!({
            "usage": {"input_tokens": 900, "output_tokens": 100, "total_tokens": 1000}
        });
        let usage = ReplyUsage::from_reply(&body).expect("usage");
        assert_eq!(usage.uncached_input, Some(900));
        assert_eq!(usage.cached_input_read, None);
        assert!(usage.cached_share_unknown);
    }

    #[test]
    fn inconsistent_totals_are_flagged_not_dropped() {
        let body = json!({
            "choices": [],
            "usage": {"prompt_tokens": 900, "completion_tokens": 100, "total_tokens": 999}
        });
        let usage = ReplyUsage::from_reply(&body).expect("usage");
        assert!(usage.inconsistent_total);
    }

    #[test]
    fn missing_usage_keeps_the_reservation_for_expired_state() {
        assert!(ReplyUsage::from_reply(&json!({"id": "resp_1", "output": []})).is_none());
        assert!(ReplyUsage::from_reply(&json!({"usage": {"detail": "no counters"}})).is_none());
    }

    #[test]
    fn partial_counters_price_as_unknown_rather_than_a_guess() {
        let body = json!({"usage": {"input_tokens": 5}});
        let usage = ReplyUsage::from_reply(&body).expect("partial usage is kept for merging");
        assert_eq!(usage.output, None);
        assert!(actual_cost("model-that-does-not-exist", &usage.billable()).is_none());
    }

    #[test]
    fn cache_counters_larger_than_input_are_rejected() {
        let body = json!({
            "usage": {"input_tokens": 100, "output_tokens": 5, "cache_read_input_tokens": 400}
        });
        assert!(ReplyUsage::from_reply(&body).is_none());
    }

    #[test]
    fn anthropic_message_delta_frame_carries_output_usage() {
        let frame = json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn"},
            "usage": {"input_tokens": 7, "output_tokens": 2}
        });
        let usage = ReplyUsage::from_terminal_frame(&frame).expect("usage");
        assert_eq!(usage.output, Some(2));
        assert_eq!(usage.uncached_input, Some(7));
    }

    #[test]
    fn responses_completed_frame_nests_usage_under_response() {
        let frame = json!({
            "type": "response.completed",
            "response": {"id": "resp_1", "usage": {"input_tokens": 7, "output_tokens": 2}}
        });
        let usage = ReplyUsage::from_terminal_frame(&frame).expect("usage");
        assert_eq!(usage.output, Some(2));
    }

    #[test]
    fn unpriced_model_resolves_unknown_so_money_budgets_refuse() {
        let wire = WireRequest {
            path: "/v1/chat/completions".into(),
            headers: Default::default(),
            body: json!({"messages": [{"role": "user", "content": "hello"}]}),
        };
        assert_eq!(
            reservation_for("model-that-does-not-exist", &wire),
            CallCost::Unknown
        );
    }

    #[test]
    fn client_rejections_settle_free_without_touching_usage() {
        assert_eq!(status_adjustment(429, None), Some(0));
        assert_eq!(status_adjustment(400, None), Some(0));
        assert_eq!(status_adjustment(400, Some(9_999)), Some(0));
    }

    #[test]
    fn transport_failures_and_server_errors_stay_unknown() {
        assert_eq!(status_adjustment(0, None), None);
        assert_eq!(status_adjustment(500, None), None);
        assert_eq!(status_adjustment(503, Some(9_999)), Some(9_999));
    }

    #[tokio::test]
    async fn streamed_success_without_usage_never_bills_zero() {
        let funding = CallFunding {
            pool: sqlx::PgPool::connect_lazy("postgres://localhost/none")
                .expect("lazy pool"),
            org_id: "o".into(),
            project_id: uuid::Uuid::new_v4(),
            agent_id: "a".into(),
            run_id: "r".into(),
            tier: "cheap".into(),
            provider: "test-provider".into(),
            model: "openai/gpt-5.4:fast".into(),
            position: None,
        };
        assert_eq!(funding.stream_actual(200, None), None);
        assert_eq!(funding.stream_actual(0, None), None);
        assert_eq!(funding.stream_actual(429, None), Some(0));
        assert_eq!(funding.buffered_actual(500, Some(&json!({"usage": {"input_tokens": 5, "output_tokens": 1}}))), None);
    }

    #[test]
    fn usage_tail_merges_counters_split_across_frames() {
        let mut tail = UsageTail::default();
        tail.push(
            b"data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":900,\"output_tokens\":0,\"cache_read_input_tokens\":400,\"cache_creation_input_tokens\":100}}}\n\n",
        );
        tail.push(b"data: {\"type\":\"content_block_delta\"}\n\n");
        tail.push(b"data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":2}}\n\ndata: [DONE]\n\n");
        let usage = tail.take().expect("usage");
        assert_eq!(usage.output, Some(2));
        assert_eq!(usage.cached_input_read, Some(400));
        assert_eq!(usage.cache_write, Some(100));
        assert_eq!(usage.uncached_input, Some(400));
        assert!(!usage.cached_share_unknown);
        assert!(tail.take().is_none());
    }

    #[test]
    fn usage_tail_handles_frames_split_across_chunks() {
        let mut tail = UsageTail::default();
        tail.push(b"data: {\"type\":\"message_delta\",\"us");
        tail.push(b"age\":{\"input_tokens\":7,\"output_tokens\":2}}\n");
        assert!(tail.take().is_none());
        tail.push(b"\n");
        let usage = tail.take().expect("usage");
        assert_eq!(usage.output, Some(2));
    }

    #[test]
    fn merged_streams_do_not_mark_cache_share_unknown_when_one_frame_reported_it() {
        let opening = ReplyUsage::from_terminal_frame(&json!({
            "type": "message_start",
            "message": {"usage": {"input_tokens": 9, "output_tokens": 0, "cache_read_input_tokens": 4}}
        }))
        .expect("opening");
        let terminal = ReplyUsage::from_terminal_frame(&json!({
            "type": "message_delta",
            "usage": {"output_tokens": 2, "input_tokens": 9}
        }))
        .expect("terminal");
        assert!(terminal.cached_share_unknown);
        let merged = opening.merge(terminal);
        assert!(!merged.cached_share_unknown);
        assert_eq!(merged.output, Some(2));
        assert_eq!(merged.cached_input_read, Some(4));
    }
}
