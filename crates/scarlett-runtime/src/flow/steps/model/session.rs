//! Durable model session and turn control.
//!
//! The embedded provider boundary is one non-streaming
//! `POST /v1/chat/completions` per turn. It exposes no operation that edits a
//! completion while it runs, so this module never claims one: a session is an
//! ordered sequence of turns, a steer that arrives while a turn is in flight
//! is queued as the *next* turn of that session, and cancelling a turn stops
//! that request without rewriting the request that was already billed.
//!
//! Identity: a session is `(run_id, execution, node)` and a turn is
//! `(run_id, execution, firing)`. Attempts are retries of one turn, exactly
//! like `flow.model_receipt`. A fork or rewind starts a new execution, so
//! history is never replayed across executions.
//!
//! Steers are durable `flow.run_signal` rows owned by the engine owner. This
//! module only records their delivery outcome and consumes them once, into
//! one turn, so replaying a turn never bills or applies the same steer twice.

use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::flow::store::types::StepKey;
use crate::flow::steps::StepKind as _;
use scarlett_flow::limits::MAX_PAYLOAD_BYTES;

pub const MAX_NODE_BYTES: usize = 64;
pub const MAX_DEDUPE_BYTES: usize = 128;

fn protocol(message: &'static str) -> sqlx::Error {
    assert!(!message.is_empty());
    sqlx::Error::Protocol(message.into())
}

/// Provider operations a flow config may ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Streaming,
    LiveEdit,
    BackgroundTurns,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Streaming => "streaming",
            Self::LiveEdit => "live_edit",
            Self::BackgroundTurns => "background_turns",
        }
    }

}

/// A provider that cannot honour a requested operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    pub provider: &'static str,
    pub capability: Capability,
}

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "provider {} does not support {}",
            self.provider,
            self.capability.as_str()
        )
    }
}

impl std::error::Error for Unsupported {}

/// What one provider actually supports. Turns are always sequential: each
/// turn is one completion whose history is replayed from durable state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    pub name: &'static str,
    pub streaming: bool,
    pub live_edit: bool,
    pub background_turns: bool,
}

impl Provider {
    /// The embedded loopback router: non-streaming chat completions with an
    /// idempotency key and request receipts, nothing else.
    pub const EMBEDDED_ROUTER: Self = Self {
        name: "embedded-router",
        streaming: false,
        live_edit: false,
        background_turns: false,
    };

    fn supports(self, capability: Capability) -> bool {
        match capability {
            Capability::Streaming => self.streaming,
            Capability::LiveEdit => self.live_edit,
            Capability::BackgroundTurns => self.background_turns,
        }
    }

    pub fn require(
        self,
        requested: impl IntoIterator<Item = Capability>,
    ) -> Result<(), Unsupported> {
        for capability in requested {
            if !self.supports(capability) {
                return Err(Unsupported {
                    provider: self.name,
                    capability,
                });
            }
        }
        Ok(())
    }
}

/// One steer command, addressed to an exact live model step attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerCommand {
    pub command_id: Uuid,
    pub key: StepKey,
    pub claim_no: i64,
    pub node: String,
    pub dedupe_key: String,
    pub text: String,
}

impl SteerCommand {
    pub fn validate(&self) -> Result<(), sqlx::Error> {
        if self.command_id.is_nil() || self.key.run_id.is_nil() || self.claim_no < 1 {
            return Err(protocol("invalid steer identity"));
        }
        if self.key.attempt < 0 || self.key.execution < 0 || self.key.firing < 1 {
            return Err(protocol("invalid steer coordinates"));
        }
        if self.node.is_empty()
            || self.node.len() > MAX_NODE_BYTES
            || !self.node.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(protocol("invalid steer node"));
        }
        if self.dedupe_key.is_empty()
            || self.dedupe_key.len() > MAX_DEDUPE_BYTES
            || !self.dedupe_key.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(protocol("invalid steer dedupe key"));
        }
        if self.text.is_empty() || self.text.len() > MAX_PAYLOAD_BYTES {
            return Err(protocol("invalid steer text"));
        }
        Ok(())
    }
}

/// Outcome of offering a steer to the model session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Durably queued as the session's next turn.
    Applied,
    /// The same command was already recorded; no second effect.
    Duplicate,
    /// The targeted attempt is no longer the live claimant.
    Stale,
    /// The target is not a live session turn.
    Unsupported,
}

impl Delivery {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Duplicate => "duplicate",
            Self::Stale => "stale",
            Self::Unsupported => "unsupported",
        }
    }

    pub fn parse(value: &str) -> Result<Self, sqlx::Error> {
        match value {
            "applied" => Ok(Self::Applied),
            "duplicate" => Ok(Self::Duplicate),
            "stale" => Ok(Self::Stale),
            "unsupported" => Ok(Self::Unsupported),
            _ => Err(protocol("invalid steer delivery")),
        }
    }

}

pub(crate) async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    for statement in [
        "CREATE TABLE IF NOT EXISTS flow.model_session (
            run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
            execution integer NOT NULL CHECK (execution >= 0),
            node text NOT NULL CHECK (node <> '' AND octet_length(node) <= 64),
            next_seq bigint NOT NULL DEFAULT 0 CHECK (next_seq >= 0),
            PRIMARY KEY (run_id,execution,node)
        )",
        "CREATE TABLE IF NOT EXISTS flow.model_turn (
            run_id uuid NOT NULL REFERENCES flow.run ON DELETE CASCADE,
            execution integer NOT NULL CHECK (execution >= 0),
            firing bigint NOT NULL CHECK (firing > 0),
            attempt integer NOT NULL CHECK (attempt >= 0),
            node text NOT NULL CHECK (node <> '' AND octet_length(node) <= 64),
            seq bigint NOT NULL CHECK (seq > 0),
            state text NOT NULL CHECK (state IN ('open','succeeded','interrupted','failed')),
            input text NOT NULL CHECK (octet_length(input) <= 262144),
            output text CHECK (output IS NULL OR octet_length(output) <= 262144),
            cost_micro bigint CHECK (cost_micro IS NULL OR cost_micro >= 0),
            PRIMARY KEY (run_id,execution,firing),
            UNIQUE (run_id,execution,node,seq),
            CHECK (state <> 'succeeded' OR output IS NOT NULL)
        )",
        "CREATE TABLE IF NOT EXISTS flow.model_turn_steer (
            command_id uuid PRIMARY KEY REFERENCES flow.run_signal ON DELETE CASCADE,
            run_id uuid NOT NULL,
            execution integer NOT NULL,
            firing bigint NOT NULL,
            node text NOT NULL,
            seq bigint NOT NULL,
            requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
            FOREIGN KEY (run_id,execution,firing)
                REFERENCES flow.model_turn (run_id,execution,firing) ON DELETE CASCADE
        )",
    ] {
        sqlx::query(statement).execute(pool).await?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignalKind {
    Steer,
    Other,
}

impl SignalKind {
    fn parse(value: &str) -> Result<Self, sqlx::Error> {
        match value {
            "steer" => Ok(Self::Steer),
            _ => Ok(Self::Other),
        }
    }
}

#[derive(Debug)]
struct SignalRow {
    command_id: Uuid,
    kind: SignalKind,
    run_id: Uuid,
    execution: i32,
    firing: i64,
    attempt: i32,
    claim_no: i64,
    node: Option<String>,
    dedupe_key: String,
    text: Option<String>,
    outcome: Option<String>,
    acked: bool,
}

impl SignalRow {
    fn same_command(&self, command: &SteerCommand) -> bool {
        self.command_id == command.command_id
            && self.run_id == command.key.run_id
            && self.execution == command.key.execution
            && self.firing == command.key.firing
            && self.attempt == command.key.attempt
            && self.claim_no == command.claim_no
            && self.node.as_deref() == Some(command.node.as_str())
            && self.dedupe_key == command.dedupe_key
            && self.text.as_deref() == Some(command.text.as_str())
    }

    fn recorded_delivery(&self) -> Result<Option<Delivery>, sqlx::Error> {
        self.outcome
            .as_deref()
            .map(Delivery::parse)
            .transpose()
    }
}

type SignalTuple = (
    Uuid,
    String,
    Uuid,
    i32,
    i64,
    i32,
    i64,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    bool,
);

fn signal_row(
    (command_id, kind, run_id, execution, firing, attempt, claim_no, node, dedupe_key, text, outcome, acked): SignalTuple,
) -> Result<SignalRow, sqlx::Error> {
    Ok(SignalRow {
        command_id,
        kind: SignalKind::parse(&kind)?,
        run_id,
        execution,
        firing,
        attempt,
        claim_no,
        node,
        dedupe_key,
        text,
        outcome,
        acked,
    })
}

async fn fetch_signal(
    tx: &mut Transaction<'_, Postgres>,
    command: &SteerCommand,
) -> Result<Option<SignalRow>, sqlx::Error> {
    sqlx::query_as::<_, SignalTuple>(
        "SELECT command_id,kind,run_id,execution,firing,attempt,claim_no,stage,dedupe_key,text,outcome,
                acked_at IS NOT NULL
         FROM flow.run_signal WHERE command_id=$1 FOR UPDATE",
    )
    .bind(command.command_id)
    .fetch_optional(&mut **tx)
    .await?
    .map(signal_row)
    .transpose()
}

async fn fetch_dedupe(
    tx: &mut Transaction<'_, Postgres>,
    command: &SteerCommand,
) -> Result<Option<SignalRow>, sqlx::Error> {
    // The schema makes (run_id,dedupe_key) unique across the whole run, not
    // per execution or stage, so lookup must use exactly that identity.
    sqlx::query_as::<_, SignalTuple>(
        "SELECT command_id,kind,run_id,execution,firing,attempt,claim_no,stage,dedupe_key,text,outcome,
                acked_at IS NOT NULL
         FROM flow.run_signal
         WHERE run_id=$1 AND dedupe_key=$2
         FOR UPDATE",
    )
    .bind(command.key.run_id)
    .bind(&command.dedupe_key)
    .fetch_optional(&mut **tx)
    .await?
    .map(signal_row)
    .transpose()
}

async fn record_delivery(
    tx: &mut Transaction<'_, Postgres>,
    command: &SteerCommand,
    delivery: Delivery,
) -> Result<bool, sqlx::Error> {
    // Every terminal outcome is resolved here, including stale and
    // unsupported ones: run_signal requires applied_at before acked_at, so the
    // consumer cannot acknowledge a refused command without this timestamp.
    // `applied_at` therefore means "delivery resolved", not "input accepted".
    let result = sqlx::query(
        "UPDATE flow.run_signal SET outcome=$2, applied_at=clock_timestamp()
         WHERE command_id=$1 AND outcome IS NULL AND acked_at IS NULL",
    )
    .bind(command.command_id)
    .bind(delivery.as_str())
    .execute(&mut **tx)
    .await?;
    assert!(result.rows_affected() <= 1, "one signal row per command");
    Ok(result.rows_affected() == 1)
}

/// Whether the addressed attempt is still the live claimant. A stage name
/// alone is never enough: several live firings can share one node name.
async fn claim_is_live(
    tx: &mut Transaction<'_, Postgres>,
    command: &SteerCommand,
) -> Result<Option<Vec<u8>>, sqlx::Error> {
    sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT body FROM flow.step
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
           AND claim_no=$5 AND state='running' AND claim_until>clock_timestamp()",
    )
    .bind(command.key.run_id)
    .bind(command.key.execution)
    .bind(command.key.firing)
    .bind(command.key.attempt)
    .bind(command.claim_no)
    .fetch_optional(&mut **tx)
    .await
}

fn session_job(body: &[u8], node: &str) -> Result<bool, sqlx::Error> {
    let job: crate::flow::steps::Job = serde_json::from_str(
        &crate::flow::store::codec::unpack(body)
            .map_err(|_| protocol("invalid model step body"))?,
    )
    .map_err(|_| protocol("invalid model step body"))?;
    if job.kind != super::Model::NAME || job.node != node {
        return Ok(false);
    }
    session_enabled(&job.config).map_err(|_| protocol("invalid model step config"))
}

/// Classify a steer against the live claim: a lost fence is stale, while a
/// live non-session step is a provider boundary the caller must not cross.
async fn target_delivery(
    tx: &mut Transaction<'_, Postgres>,
    command: &SteerCommand,
) -> Result<Delivery, sqlx::Error> {
    let Some(body) = claim_is_live(tx, command).await? else {
        return Ok(Delivery::Stale);
    };
    if session_job(&body, &command.node)? {
        Ok(Delivery::Applied)
    } else {
        Ok(Delivery::Unsupported)
    }
}

/// Offer a steer to a session inside the caller's transaction, so recording
/// the outcome and acknowledging the signal row commit or roll back together.
pub async fn apply_steer(
    tx: &mut Transaction<'_, Postgres>,
    command: &SteerCommand,
) -> Result<Delivery, sqlx::Error> {
    command.validate()?;
    if let Some(existing) = fetch_signal(tx, command).await? {
        if existing.kind != SignalKind::Steer || !existing.same_command(command) {
            return Err(protocol("conflicting signal command"));
        }
        if let Some(delivery) = existing.recorded_delivery()? {
            return Ok(match delivery {
                Delivery::Applied => Delivery::Duplicate,
                other => other,
            });
        }
        if existing.acked {
            return Ok(Delivery::Stale);
        }
    }
    if let Some(existing) = fetch_dedupe(tx, command).await? {
        if existing.kind != SignalKind::Steer || !existing.same_command(command) {
            return Err(protocol("conflicting steer dedupe key"));
        }
        if let Some(delivery) = existing.recorded_delivery()? {
            return Ok(match delivery {
                Delivery::Applied => Delivery::Duplicate,
                other => other,
            });
        }
        if existing.acked {
            return Ok(Delivery::Stale);
        }
    }
    let delivery = target_delivery(tx, command).await?;
    if !record_delivery(tx, command, delivery).await? {
        return Ok(Delivery::Stale);
    }
    Ok(delivery)
}

/// Replayed turn of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub seq: i64,
    pub input: String,
    pub output: String,
}

/// Durable session state visible to a new turn. Steers are not replayed
/// separately: each one was folded into the input of the turn that consumed
/// it, so replaying turns reproduces the exact earlier request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    pub turns: Vec<Turn>,
}

/// One message of a replayed turn sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplayMessage {
    pub role: &'static str,
    pub content: String,
}

/// Build the message list for a new turn: prior turns in sequence order, then
/// this turn's frozen input as the final user message.
pub fn replay_messages(
    system: Option<&str>,
    history: &History,
    input: &str,
) -> Result<Vec<ReplayMessage>, &'static str> {
    if input.trim().is_empty() {
        return Err("model_config");
    }
    let capacity = history
        .turns
        .len()
        .checked_mul(2)
        .and_then(|count| count.checked_add(2))
        .ok_or("model_session")?;
    let mut messages = Vec::with_capacity(capacity);
    if let Some(content) = system {
        messages.push(ReplayMessage {
            role: "system",
            content: content.to_owned(),
        });
    }
    for turn in &history.turns {
        for (role, content) in [("user", &turn.input), ("assistant", &turn.output)] {
            if content.is_empty() {
                return Err("model_session");
            }
            messages.push(ReplayMessage {
                role,
                content: content.clone(),
            });
        }
    }
    messages.push(ReplayMessage {
        role: "user",
        content: input.to_owned(),
    });
    Ok(messages)
}

/// A turn's frozen input, sequence number and visible history. `input` is the
/// exact user content sent to the provider, including any steers consumed when
/// the turn was opened; a retry reuses it instead of recomputing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnContext {
    pub seq: i64,
    pub input: String,
    pub history: History,
}

/// Maximum steers folded into one turn; further steers wait for the next turn.
pub const MAX_TURN_STEERS: i64 = 64;

/// Fold queued steers into the turn input after the original prompt. The
/// composed string is persisted, so later retries and history replay send
/// byte-identical content and a steer is never applied to two turns.
fn compose_input(base: &str, steers: &[(Uuid, String)]) -> Result<String, sqlx::Error> {
    let extra = steers.iter().try_fold(0usize, |total, (_, text)| {
        total.checked_add(text.len()).and_then(|n| n.checked_add(2))
    });
    let len = extra
        .and_then(|extra| base.len().checked_add(extra))
        .ok_or_else(|| protocol("model turn input too large"))?;
    if base.trim().is_empty() || len > MAX_PAYLOAD_BYTES {
        return Err(protocol("invalid model turn input"));
    }
    let mut input = String::with_capacity(len);
    input.push_str(base);
    for (_, text) in steers {
        input.push_str("\n\n");
        input.push_str(text);
    }
    Ok(input)
}

/// Applied steers for this session that no earlier turn has consumed yet.
async fn pending_turn_steers(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
    node: &str,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as::<_, (Uuid, String)>(
        "SELECT command_id,text FROM flow.run_signal r
         WHERE r.run_id=$1 AND r.execution=$2 AND r.stage=$3
           AND r.kind='steer' AND r.outcome='applied'
           AND NOT EXISTS (SELECT 1 FROM flow.model_turn_steer s
                           WHERE s.command_id=r.command_id)
         ORDER BY r.requested_at,r.command_id LIMIT $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(node)
    .bind(MAX_TURN_STEERS)
    .fetch_all(&mut **tx)
    .await
}

async fn next_seq(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
    node: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.model_session (run_id,execution,node) VALUES ($1,$2,$3)
         ON CONFLICT DO NOTHING",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(node)
    .execute(&mut **tx)
    .await?;
    sqlx::query_scalar::<_, i64>(
        "UPDATE flow.model_session SET next_seq=next_seq+1
         WHERE run_id=$1 AND execution=$2 AND node=$3
         RETURNING next_seq",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(node)
    .fetch_one(&mut **tx)
    .await
}

async fn insert_turn(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
    node: &str,
    seq: i64,
    input: &str,
    steers: &[(Uuid, String)],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.model_turn
             (run_id,execution,firing,attempt,node,seq,state,input)
         VALUES ($1,$2,$3,$4,$5,$6,'open',$7)",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(node)
    .bind(seq)
    .bind(input)
    .execute(&mut **tx)
    .await?;
    for (command_id, _) in steers {
        sqlx::query(
            "INSERT INTO flow.model_turn_steer
                 (command_id,run_id,execution,firing,node,seq,requested_at)
             SELECT command_id,$2,$3,$4,$5,$6,requested_at FROM flow.run_signal
             WHERE command_id=$1 AND outcome='applied'
             ON CONFLICT (command_id) DO NOTHING",
        )
        .bind(command_id)
        .bind(key.run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(node)
        .bind(seq)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Open a turn, or return the frozen turn an earlier attempt already opened.
/// Sequence allocation, steer consumption and input composition commit in one
/// transaction; a retry therefore reuses the original input and history and
/// cannot apply a steer twice. Steers applied while this turn runs stay
/// unclaimed until the next turn opens.
pub async fn open_turn(
    pool: &PgPool,
    key: StepKey,
    claim_no: i64,
    node: &str,
    input: &str,
) -> Result<TurnContext, sqlx::Error> {
    if node.is_empty()
        || node.len() > MAX_NODE_BYTES
        || !node.is_ascii()
        || input.is_empty()
        || input.len() > MAX_PAYLOAD_BYTES
    {
        return Err(protocol("invalid model turn"));
    }
    let mut tx = pool.begin().await?;
    let claimed = sqlx::query_scalar::<_, i64>(
        "SELECT claim_no FROM flow.step
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
           AND claim_no=$5 AND queue='model' AND state='running'
           AND claim_until>clock_timestamp()
         FOR UPDATE",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(claim_no)
    .fetch_optional(&mut *tx)
    .await?;
    if claimed.is_none() {
        return Err(protocol("stale model turn claim"));
    }
    let existing = sqlx::query_as::<_, (i64, String, String)>(
        "SELECT seq,input,state FROM flow.model_turn
         WHERE run_id=$1 AND execution=$2 AND firing=$3 FOR UPDATE",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .fetch_optional(&mut *tx)
    .await?;
    let turn = match existing {
        Some((_seq, _, state)) if state == "succeeded" => {
            return Err(protocol("model turn already succeeded"));
        }
        Some((seq, stored, _)) => TurnContext {
            seq,
            input: stored,
            history: read_history(&mut tx, key, node, seq).await?,
        },
        None => {
            let seq = next_seq(&mut tx, key, node).await?;
            let steers = pending_turn_steers(&mut tx, key, node).await?;
            let composed = compose_input(input, &steers)?;
            insert_turn(&mut tx, key, node, seq, &composed, &steers).await?;
            TurnContext {
                seq,
                input: composed,
                history: read_history(&mut tx, key, node, seq).await?,
            }
        }
    };
    tx.commit().await?;
    Ok(turn)
}

async fn read_history(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
    node: &str,
    seq: i64,
) -> Result<History, sqlx::Error> {
    let turns = sqlx::query_as::<_, (i64, String, String)>(
        "SELECT seq,input,output FROM flow.model_turn
         WHERE run_id=$1 AND execution=$2 AND node=$3 AND state='succeeded' AND seq < $4
         ORDER BY seq",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(node)
    .bind(seq)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|(seq, input, output)| Turn { seq, input, output })
    .collect();
    Ok(History { turns })
}

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    Succeeded,
    Interrupted,
    Failed,
}

impl TurnEnd {
    fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
        }
    }
}

/// Close a turn for the live claimant. A succeeded turn is immutable, except
/// that an identical recovered success is an idempotent no-op. Failed and
/// interrupted turns may be closed again by a later attempt of the same firing,
/// and each attempt's reported cost is added because each attempt is billed
/// separately. The turn row is keyed by firing, not attempt, so retries do close it.
pub async fn finish_turn(
    pool: &PgPool,
    key: StepKey,
    claim_no: i64,
    end: TurnEnd,
    output: Option<&str>,
    cost_micro: Option<i64>,
) -> Result<bool, sqlx::Error> {
    if cost_micro.is_some_and(|cost| cost < 0) {
        return Err(protocol("invalid turn cost"));
    }
    if output.is_some_and(|text| text.is_empty() || text.len() > MAX_PAYLOAD_BYTES) {
        return Err(protocol("invalid turn output"));
    }
    let result = sqlx::query(
        "UPDATE flow.model_turn t SET state=$5,
            output=CASE WHEN $6::text IS NULL THEN t.output ELSE $6::text END,
            cost_micro=coalesce(t.cost_micro,0)+
                CASE WHEN t.state='succeeded' THEN 0 ELSE coalesce($7::bigint,0) END
         WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3
           AND EXISTS (
               SELECT 1 FROM flow.step s
               WHERE s.run_id=t.run_id AND s.execution=t.execution
                 AND s.firing=t.firing AND s.attempt=$4 AND s.claim_no=$8
                 AND s.queue='model' AND s.state='running'
                 AND s.claim_until>clock_timestamp()
           )
           AND (
               t.state<>'succeeded'
               OR ($5='succeeded' AND t.output IS NOT DISTINCT FROM $6::text)
           )",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(end.as_str())
    .bind(output)
    .bind(cost_micro)
    .bind(claim_no)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Cost reported by a provider response, if any. The router reports it under
/// `usage`; missing or malformed cost is legitimate absence, not an error.
pub fn cost_micro(body: &serde_json::Value) -> Option<i64> {
    let value = body
        .pointer("/usage/buyer_cost_micro")
        .or_else(|| body.get("buyer_cost_micro"))?
        .as_i64()?;
    (value >= 0).then_some(value)
}

/// Capabilities requested by a model job config.
pub fn requested_capabilities(config: &serde_json::Value) -> Result<Vec<Capability>, &'static str> {
    let mut capabilities = Vec::with_capacity(3);
    for (field, capability) in [
        ("stream", Capability::Streaming),
        ("live_edit", Capability::LiveEdit),
        ("background_turns", Capability::BackgroundTurns),
    ] {
        match config.get(field) {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::Bool(true)) => capabilities.push(capability),
            Some(serde_json::Value::Bool(false)) => {}
            Some(_) => return Err("model_config"),
        }
    }
    Ok(capabilities)
}

/// Whether a model job uses durable session turns.
pub fn session_enabled(config: &serde_json::Value) -> Result<bool, &'static str> {
    match config.get("session") {
        None | Some(serde_json::Value::Null) => Ok(false),
        Some(serde_json::Value::Bool(enabled)) => Ok(*enabled),
        Some(_) => Err("model_config"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn command() -> SteerCommand {
        SteerCommand {
            command_id: Uuid::from_u128(9),
            key: StepKey {
                run_id: Uuid::from_u128(1),
                execution: 2,
                firing: 3,
                attempt: 4,
            },
            claim_no: 5,
            node: "draft".into(),
            dedupe_key: "steer-1".into(),
            text: "make it shorter".into(),
        }
    }

    fn signal(outcome: Option<&str>, command: &SteerCommand) -> SignalRow {
        SignalRow {
            command_id: command.command_id,
            kind: SignalKind::Steer,
            run_id: command.key.run_id,
            execution: command.key.execution,
            firing: command.key.firing,
            attempt: command.key.attempt,
            claim_no: command.claim_no,
            node: Some(command.node.clone()),
            dedupe_key: command.dedupe_key.clone(),
            text: Some(command.text.clone()),
            outcome: outcome.map(str::to_owned),
            acked: false,
        }
    }

    #[test]
    fn embedded_router_supports_turns_but_not_live_operations() {
        let provider = Provider::EMBEDDED_ROUTER;
        assert_eq!(provider.require([]), Ok(()));
        for capability in [
            Capability::Streaming,
            Capability::LiveEdit,
            Capability::BackgroundTurns,
        ] {
            assert_eq!(
                provider.require([capability]),
                Err(Unsupported {
                    provider: "embedded-router",
                    capability,
                })
            );
        }
    }

    #[test]
    fn unsupported_provider_error_names_the_missing_capability() {
        let error = Provider::EMBEDDED_ROUTER
            .require([Capability::LiveEdit])
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "provider embedded-router does not support live_edit"
        );
        let _: &dyn std::error::Error = &error;
    }

    #[test]
    fn config_requests_only_real_capabilities() {
        assert_eq!(requested_capabilities(&json!({})), Ok(Vec::new()));
        assert_eq!(session_enabled(&json!({})), Ok(false));
        assert_eq!(session_enabled(&json!({"session": true})), Ok(true));
        assert_eq!(
            requested_capabilities(&json!({"stream": true, "live_edit": true})),
            Ok(vec![Capability::Streaming, Capability::LiveEdit])
        );
        assert!(requested_capabilities(&json!({"stream": "yes"})).is_err());
        assert!(session_enabled(&json!({"session": 1})).is_err());
        let requested = requested_capabilities(&json!({"stream": true})).unwrap();
        assert_eq!(
            Provider::EMBEDDED_ROUTER.require(requested),
            Err(Unsupported {
                provider: "embedded-router",
                capability: Capability::Streaming,
            })
        );
    }

    #[test]
    fn steer_commands_are_bounded_and_addressed() {
        assert!(command().validate().is_ok());
        for mutate in [
            (|c: &mut SteerCommand| c.claim_no = 0) as fn(&mut SteerCommand),
            |c| c.key.attempt = -1,
            |c| c.node = "n".repeat(MAX_NODE_BYTES + 1),
            |c| c.dedupe_key.clear(),
            |c| c.text = "x".repeat(MAX_PAYLOAD_BYTES + 1),
        ] {
            let mut bad = command();
            mutate(&mut bad);
            assert!(bad.validate().is_err());
        }
    }

    #[test]
    fn recorded_delivery_is_idempotent_and_never_replays_an_effect() {
        let command = command();
        let applied = signal(Some("applied"), &command);
        assert!(matches!(
            applied.recorded_delivery(),
            Ok(Some(Delivery::Applied))
        ));
        assert!(!applied.same_command(&SteerCommand {
            text: "different".into(),
            ..command.clone()
        }));
        assert!(signal(Some("stale"), &command)
            .same_command(&command));
        assert!(matches!(
            signal(Some("applied"), &command).recorded_delivery(),
            Ok(Some(Delivery::Applied))
        ));
        for value in ["applied", "duplicate", "stale", "unsupported"] {
            assert!(Delivery::parse(value).is_ok());
        }
        assert!(Delivery::parse("unknown").is_err());
    }

    #[test]
    fn interrupt_rows_are_not_steer() {
        let command = command();
        let mut row = signal(None, &command);
        row.kind = SignalKind::Other;
        row.acked = true;
        assert_eq!(row.kind, SignalKind::Other);
        assert!(row.acked);
        assert!(matches!(
            SignalKind::parse("interrupt"),
            Ok(SignalKind::Other)
        ));
        assert!(matches!(SignalKind::parse("cancel"), Ok(SignalKind::Other)));
    }

    #[test]
    fn a_second_turn_replays_history_then_its_own_frozen_input() {
        let history = History {
            turns: vec![Turn {
                seq: 1,
                input: "first question\n\nmake it shorter".into(),
                output: "first answer".into(),
            }],
        };
        let messages = replay_messages(Some("rules"), &history, "second question").unwrap();
        let pairs: Vec<(&str, &str)> = messages
            .iter()
            .map(|message| (message.role, message.content.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("system", "rules"),
                ("user", "first question\n\nmake it shorter"),
                ("assistant", "first answer"),
                ("user", "second question"),
            ]
        );
    }

    #[test]
    fn steers_are_folded_into_one_bounded_turn_input() {
        let steers = vec![
            (Uuid::from_u128(10), "make it shorter".to_owned()),
            (Uuid::from_u128(11), "use bullets".to_owned()),
        ];
        assert_eq!(
            compose_input("question", &steers).unwrap(),
            "question\n\nmake it shorter\n\nuse bullets"
        );
        assert!(compose_input("  ", &steers).is_err());
        assert!(compose_input("question", &[(Uuid::nil(), "x".repeat(MAX_PAYLOAD_BYTES))]).is_err());
    }

    #[test]
    fn interrupted_or_empty_turns_are_never_replayed_as_success() {
        assert!(replay_messages(None, &History::default(), "").is_err());
        let mut broken = History::default();
        broken.turns.push(Turn {
            seq: 1,
            input: "question".into(),
            output: String::new(),
        });
        assert!(replay_messages(None, &broken, "next").is_err());
    }

    #[test]
    fn cost_is_optional_and_never_negative() {
        assert_eq!(
            cost_micro(&json!({"usage": {"buyer_cost_micro": 7}})),
            Some(7)
        );
        assert_eq!(cost_micro(&json!({"buyer_cost_micro": 3})), Some(3));
        assert_eq!(cost_micro(&json!({"usage": {"buyer_cost_micro": -1}})), None);
        assert_eq!(cost_micro(&json!({"usage": {"buyer_cost_micro": 1.5}})), None);
        assert_eq!(cost_micro(&json!({"choices": []})), None);
        assert_eq!(TurnEnd::Interrupted.as_str(), "interrupted");
    }
}
