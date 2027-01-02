use super::{Repeat, Signals, StepInput, StepKind, failure, results};
pub mod session;
use session::Provider;
use crate::flow::store::types::StepKey;
use reqwest::{Client, Response, header, redirect, retry};
use scarlett_flow::engine::{Outcome, Status};
use scarlett_flow::limits::MAX_PAYLOAD_BYTES;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Error, PgPool, Postgres, Transaction};
use std::borrow::Cow;
use std::time::Duration;
use url::{Host, Url};

const UNCERTAIN: &str = "uncertain";

pub async fn install_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), Error> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS flow.model_receipt (
            run_id uuid NOT NULL,
            execution integer NOT NULL,
            firing bigint NOT NULL,
            attempt integer NOT NULL,
            request_id text CHECK (request_id ~ '^[a-zA-Z0-9_-]{1,128}$'),
            outcome bytea CHECK (octet_length(outcome) <= 262144),
            provider text,
            model text,
            input_tokens bigint CHECK (input_tokens >= 0),
            output_tokens bigint CHECK (output_tokens >= 0),
            cached_input_tokens bigint CHECK (cached_input_tokens >= 0),
            reasoning_tokens bigint CHECK (reasoning_tokens >= 0),
            started_at timestamptz,
            finished_at timestamptz,
            cost_microusd bigint,
            PRIMARY KEY (run_id,execution,firing,attempt),
            FOREIGN KEY (run_id,execution,firing,attempt)
                REFERENCES flow.step (run_id,execution,firing,attempt) ON DELETE CASCADE
        )",
    )
    .execute(&mut **tx)
    .await?;
    session::install_in(tx).await?;
    for column in [
        "provider text",
        "model text",
        "input_tokens bigint CHECK (input_tokens >= 0)",
        "output_tokens bigint CHECK (output_tokens >= 0)",
        "cached_input_tokens bigint CHECK (cached_input_tokens >= 0)",
        "reasoning_tokens bigint CHECK (reasoning_tokens >= 0)",
        "started_at timestamptz",
        "finished_at timestamptz",
        "cost_microusd bigint",
    ] {
        sqlx::query(&format!(
            "ALTER TABLE flow.model_receipt ADD COLUMN IF NOT EXISTS {column}"
        ))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub struct Model {
    base: String,
    bearer: String,
    client: Client,
    pool: PgPool,
}

fn endpoint(base_url: &str) -> Result<String, Error> {
    assert!(!base_url.is_empty(), "endpoint base url required");
    let invalid = || Error::Protocol("invalid embedded model endpoint".into());
    let mut url = Url::parse(base_url).map_err(|_| invalid())?;
    let loopback = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if !loopback
        || url.scheme() != "http"
        || url.port() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "/" | "/v1" | "/v1/")
    {
        return Err(invalid());
    }
    url.set_path("/v1");
    assert!(
        url.as_str().ends_with("/v1"),
        "normalized endpoint must end in /v1"
    );
    assert!(
        url.host_str().is_some(),
        "normalized endpoint must keep its host"
    );
    Ok(url.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config<'a> {
    model: Option<&'a str>,
    system: Option<&'a str>,
    prompt: Option<&'a str>,
    input: Option<&'a str>,
    session: Option<bool>,
    stream: Option<bool>,
    live_edit: Option<bool>,
    background_turns: Option<bool>,
}

/// Validated model configuration. Session turns carry an owned input because
/// queued steers may be folded into it before the request is serialized.
struct Prepared<'a> {
    model: &'a str,
    system: Option<&'a str>,
    input: String,
    messages: Option<Vec<Message<'a>>>,
}

fn prepare(config: &Value) -> Result<Prepared<'_>, &'static str> {
    assert!(config.is_object(), "model config must be a JSON object");
    let config = Config::deserialize(config).map_err(|_| "model_config")?;
    let model = config.model.unwrap_or("auto");
    if model.trim().is_empty() {
        return Err("model_config");
    }
    let requested = [
        (config.stream, session::Capability::Streaming),
        (config.live_edit, session::Capability::LiveEdit),
        (config.background_turns, session::Capability::BackgroundTurns),
    ]
    .into_iter()
    .filter_map(|(requested, capability)| requested.unwrap_or(false).then_some(capability));
    Provider::EMBEDDED_ROUTER
        .require(requested)
        .map_err(|_| "model_capability")?;
    if config.session.unwrap_or(false) {
        let input = [config.prompt, config.input]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n\n");
        if input.trim().is_empty() {
            return Err("model_config");
        }
        return Ok(Prepared {
            model,
            system: config.system,
            input,
            messages: None,
        });
    }
    if config.prompt.is_none() && config.input.is_none() {
        return Err("model_config");
    }
    let mut messages = Vec::with_capacity(3);
    if let Some(content) = config.system {
        messages.push(Message {
            role: "system",
            content: Cow::Borrowed(content),
        });
    }
    for content in [config.prompt, config.input].into_iter().flatten() {
        if content.trim().is_empty() {
            return Err("model_config");
        }
        messages.push(Message {
            role: "user",
            content: Cow::Borrowed(content),
        });
    }
    Ok(Prepared {
        model,
        system: None,
        input: String::new(),
        messages: Some(messages),
    })
}

fn chat_body(model: &str, messages: Vec<session::ReplayMessage>) -> Result<Vec<u8>, &'static str> {
    let messages = messages
        .into_iter()
        .map(|message| Message {
            role: message.role,
            content: Cow::Owned(message.content),
        })
        .collect();
    body_for(model, messages)
}

fn body_for(model: &str, messages: Vec<Message<'_>>) -> Result<Vec<u8>, &'static str> {
    let body = serde_json::to_vec(&Chat {
        model,
        messages,
        stream: false,
    })
    .map_err(|_| "model_config")?;
    assert!(!body.is_empty());
    Ok(body)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Usage {
    model: Option<String>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cached_input_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
    long_cache_write_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
    cost_microusd: Option<i64>,
}

fn nonnegative(value: Option<u64>) -> Option<i64> {
    i64::try_from(value?).ok()
}

fn response_usage(response: &Value) -> Usage {
    let Some(usage) = response.get("usage") else {
        return Usage::default();
    };
    let counts = crate::providers::chat_usage::chat_token_counts(usage);
    Usage {
        model: response
            .get("model")
            .and_then(Value::as_str)
            .filter(|model| !model.is_empty() && model.len() <= 256)
            .map(str::to_owned),
        input_tokens: nonnegative(counts.input),
        output_tokens: nonnegative(counts.output),
        cached_input_tokens: nonnegative(counts.cache_read),
        cache_write_tokens: nonnegative(counts.cache_write),
        long_cache_write_tokens: nonnegative(counts.long_cache_write),
        reasoning_tokens: nonnegative(counts.reasoning),
        cost_microusd: nonnegative(usage.get("buyer_cost_micro").and_then(Value::as_u64)),
    }
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'static str,
    content: Cow<'a, str>,
}

#[derive(Serialize)]
struct Chat<'a> {
    model: &'a str,
    messages: Vec<Message<'a>>,
    stream: bool,
}

#[derive(sqlx::FromRow)]
struct Receipt {
    request_id: Option<String>,
    outcome: Option<Vec<u8>>,
}

enum Recovery {
    Saved(Vec<u8>),
    Lookup(String),
}

impl Receipt {
    fn recover(self) -> Result<Recovery, &'static str> {
        if let Some(bytes) = self.outcome {
            return Ok(Recovery::Saved(bytes));
        }
        self.request_id.map(Recovery::Lookup).ok_or(UNCERTAIN)
    }
}

async fn read_body(mut response: Response) -> Result<Value, &'static str> {
    let limit = u64::try_from(MAX_PAYLOAD_BYTES).unwrap_or(u64::MAX);
    if response.content_length().is_some_and(|n| n > limit) {
        return Err("output_limit");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UNCERTAIN)? {
        if chunk.len() > MAX_PAYLOAD_BYTES - body.len() {
            return Err("output_limit");
        }
        body.extend_from_slice(&chunk);
    }
    assert!(
        body.len() <= MAX_PAYLOAD_BYTES,
        "accumulated body must respect the payload limit"
    );
    serde_json::from_slice(&body).map_err(|_| "model_response")
}

fn detail_charge(detail: &Value) -> Option<i64> {
    let charge = nonnegative(detail.get("buyer_cost_micro").and_then(Value::as_u64));
    match detail.get("settlement_group").and_then(Value::as_str) {
        Some("settled") => charge,
        Some("not_charged") if charge.is_none_or(|charge| charge == 0) => Some(0),
        _ => None,
    }
}

fn completion(mut body: Value, request_id: Option<&str>) -> Result<(String, Usage), &'static str> {
    assert!(body.is_object(), "completion payload must be a JSON object");
    let invalid = if request_id.is_some() {
        UNCERTAIN
    } else {
        "model_response"
    };
    if body.get("error").is_some_and(|e| !e.is_null()) {
        return Err(invalid);
    }
    let settled = request_id.and_then(|_| detail_charge(&body));
    let response = if let Some(id) = request_id {
        if body.get("request_id").and_then(Value::as_str) != Some(id) {
            return Err(UNCERTAIN);
        }
        if body.get("response").is_some() {
            body.get_mut("response").ok_or(invalid)?
        } else if body.get("result").is_some() {
            body.get_mut("result").ok_or(invalid)?
        } else {
            &mut body
        }
    } else {
        &mut body
    };
    if response.get("error").is_some_and(|e| !e.is_null()) {
        return Err(invalid);
    }
    let mut usage = response_usage(response);
    usage.cost_microusd = settled.or(usage.cost_microusd);
    match response
        .pointer_mut("/choices/0/message/content")
        .map(Value::take)
    {
        Some(Value::String(text)) => {
            assert!(
                !text.is_empty(),
                "assistant content must not be an empty string"
            );
            Ok((text, usage))
        }
        _ => Err(invalid),
    }
}

fn encode(
    result: Result<String, &'static str>,
    credential: Option<&str>,
) -> Result<Vec<u8>, &'static str> {
    assert!(
        credential.is_none_or(|key| !key.is_empty()),
        "credential for secret screening must not be empty when present"
    );
    let outcome = match result {
        Ok(text) if credential.is_some_and(|key| text.contains(key)) => failure("secret_result"),
        Ok(text) => Outcome::new(Status::Success, Value::String(text)),
        Err(UNCERTAIN) => return Err(UNCERTAIN),
        Err(class) => failure(class),
    };
    let serialized = serde_json::to_vec(&results::accept(outcome)).map_err(|_| UNCERTAIN)?;
    assert!(!serialized.is_empty(), "encoded outcome must not be empty");
    Ok(serialized)
}

impl Model {
    pub fn new(base_url: &str, bearer: String, pool: PgPool) -> Result<Self, Error> {
        let base = endpoint(base_url)?;
        assert!(base.ends_with("/v1"), "model base must point at /v1");
        if bearer.is_empty() || !bearer.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Protocol("invalid model credentials".into()));
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .retry(retry::never())
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|_| Error::Protocol("cannot initialize model client".into()))?;
        let model = Self {
            base,
            bearer,
            client,
            pool,
        };
        assert!(
            model.bearer == "local" || model.loopback_credential().is_some(),
            "non-local bearers must be exposed for secret screening"
        );
        Ok(model)
    }

    fn loopback_credential(&self) -> Option<&str> {
        (self.bearer != "local").then_some(self.bearer.as_str())
    }

    fn valid_id(&self, id: &str) -> bool {
        assert!(!id.is_empty(), "request id length is checked below");
        let ok = (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            && self
                .loopback_credential()
                .is_none_or(|key| !id.contains(key))
            && results::safe(&Value::String(id.to_owned()));
        assert!(
            !ok || id.len() <= 128,
            "accepted request ids must respect the length bound"
        );
        ok
    }

    async fn receipt(&self, key: StepKey) -> Result<Option<Receipt>, &'static str> {
        assert!(key.attempt >= 0, "attempt counters are non-negative");
        assert!(key.execution >= 0, "execution counters are non-negative");
        sqlx::query_as(
            "SELECT request_id,outcome FROM flow.model_receipt
             WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4",
        )
        .bind(key.run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| UNCERTAIN)
    }

    async fn update(
        &self,
        input: &StepInput,
        id: Option<&str>,
        bytes: Option<&[u8]>,
        model: Option<&str>,
        usage: Option<&Usage>,
        started_at: Option<chrono::DateTime<chrono::Utc>>,
        finished_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<bool, &'static str> {
        let key = input.key;
        let result = sqlx::query(
            "WITH claimed AS MATERIALIZED (
                 SELECT run_id,execution,firing,attempt,claim_until FROM flow.step
                 WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND claim_no=$5
                   AND queue='model' AND repeat='check_first' AND state='running' AND signal IS NULL
                 FOR UPDATE
             )
             INSERT INTO flow.model_receipt AS r (
                 run_id,execution,firing,attempt,request_id,outcome,provider,model,
                 input_tokens,output_tokens,cached_input_tokens,cache_write_tokens,
                 long_cache_write_tokens,reasoning_tokens,started_at,finished_at,cost_microusd
             )
             SELECT run_id,execution,firing,attempt,$6::text,$7::bytea,
                 CASE WHEN $8::text IS NULL THEN NULL ELSE 'embedded' END,$8::text,
                 $9::bigint,$10::bigint,$11::bigint,$12::bigint,$13::bigint,$14::bigint,
                 $15::timestamptz,$16::timestamptz,$17::bigint
             FROM claimed
             WHERE claim_until > clock_timestamp()
             ON CONFLICT (run_id,execution,firing,attempt) DO UPDATE
               SET request_id=coalesce(r.request_id,excluded.request_id),
                   outcome=excluded.outcome,
                   provider=coalesce(excluded.provider,r.provider),
                   model=coalesce(excluded.model,r.model),
                   input_tokens=coalesce(excluded.input_tokens,r.input_tokens),
                   output_tokens=coalesce(excluded.output_tokens,r.output_tokens),
                   cached_input_tokens=coalesce(excluded.cached_input_tokens,r.cached_input_tokens),
                   cache_write_tokens=coalesce(excluded.cache_write_tokens,r.cache_write_tokens),
                   long_cache_write_tokens=coalesce(excluded.long_cache_write_tokens,r.long_cache_write_tokens),
                   reasoning_tokens=coalesce(excluded.reasoning_tokens,r.reasoning_tokens),
                   started_at=coalesce(excluded.started_at,r.started_at),
                   finished_at=coalesce(excluded.finished_at,r.finished_at),
                   cost_microusd=coalesce(excluded.cost_microusd,r.cost_microusd)
             WHERE r.outcome IS NULL AND (excluded.outcome IS NOT NULL OR
                 (r.request_id IS NULL AND excluded.request_id IS NOT NULL))
               AND (SELECT claim_until FROM claimed) > clock_timestamp()",
        )
        .bind(key.run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .bind(input.claim_no)
        .bind(id)
        .bind(bytes)
        .bind(model)
        .bind(usage.and_then(|usage| usage.input_tokens))
        .bind(usage.and_then(|usage| usage.output_tokens))
        .bind(usage.and_then(|usage| usage.cached_input_tokens))
        .bind(usage.and_then(|usage| usage.cache_write_tokens))
        .bind(usage.and_then(|usage| usage.long_cache_write_tokens))
        .bind(usage.and_then(|usage| usage.reasoning_tokens))
        .bind(started_at)
        .bind(finished_at)
        .bind(usage.and_then(|usage| usage.cost_microusd))
        .execute(&self.pool)
        .await
        .map_err(|_| UNCERTAIN)?;
        let updated = result.rows_affected() == 1;
        assert!(
            result.rows_affected() <= 1,
            "idempotent receipt upsert must affect at most one row"
        );
        Ok(updated)
    }

    async fn cancel(&self, key: StepKey, claim_no: i64) -> Result<(), &'static str> {
        sqlx::query(
            "WITH claimed AS MATERIALIZED (
                 SELECT run_id,execution,firing,attempt FROM flow.step
                 WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND claim_no=$5
                   AND queue='model' AND repeat='check_first' AND state='running'
                 FOR UPDATE
             )
             INSERT INTO flow.model_receipt AS r (
                 run_id,execution,firing,attempt,started_at,finished_at
             )
             SELECT run_id,execution,firing,attempt,NULL,clock_timestamp() FROM claimed
             ON CONFLICT (run_id,execution,firing,attempt) DO UPDATE
               SET finished_at=coalesce(r.finished_at,clock_timestamp())
             WHERE r.outcome IS NULL",
        )
        .bind(key.run_id)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .bind(claim_no)
        .execute(&self.pool)
        .await
        .map_err(|_| UNCERTAIN)?;
        Ok(())
    }

    async fn save(
        &self,
        input: &StepInput,
        bytes: Vec<u8>,
        model: Option<&str>,
        usage: Option<&Usage>,
        started_at: Option<chrono::DateTime<chrono::Utc>>,
        finished_at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Vec<u8>, &'static str> {
        assert!(!bytes.is_empty(), "saved outcomes must not be empty");
        if self
            .update(
                input,
                None,
                Some(&bytes),
                model,
                usage,
                started_at,
                finished_at,
            )
            .await?
        {
            return Ok(bytes);
        }
        Err(UNCERTAIN)
    }

    async fn lookup(&self, id: &str) -> Result<(String, Usage), &'static str> {
        assert!(!id.is_empty(), "lookup requires a request id");
        if !self.valid_id(id) {
            return Err(UNCERTAIN);
        }
        let response = self
            .client
            .get(format!("{}/requests/{id}", self.base))
            .bearer_auth(&self.bearer)
            .send()
            .await
            .map_err(|_| UNCERTAIN)?;
        if !response.status().is_success() {
            return Err(UNCERTAIN);
        }
        completion(read_body(response).await.map_err(|_| UNCERTAIN)?, Some(id))
    }

    async fn recover(&self, input: &StepInput, receipt: Receipt) -> Result<Vec<u8>, &'static str> {
        match receipt.recover()? {
            Recovery::Saved(bytes) => Ok(bytes),
            Recovery::Lookup(id) => {
                let (text, usage) = self.lookup(&id).await?;
                let finished_at = chrono::Utc::now();
                self.save(
                    input,
                    encode(Ok(text), self.loopback_credential())?,
                    usage.model.as_deref(),
                    Some(&usage),
                    None,
                    Some(finished_at),
                )
                .await
            }
        }
    }

    /// Close a session turn whose result was recovered from its receipt. The
    /// saved outcome carries no provider usage, so recovery never invents a
    /// cost; the turn's output and terminal state are still restored so later
    /// turns replay it exactly once.
    async fn settle_recovered(&self, input: &StepInput, bytes: &[u8]) -> Result<(), &'static str> {
        if !session::session_enabled(&input.job.config)? {
            return Ok(());
        }
        // Extract owned, Send data and drop the decoded outcome in a lexical
        // block: `Outcome` holds Rc<JsonValue> and must not live across the
        // turn-close await.
        let (end, output) = {
            let outcome: Outcome = serde_json::from_slice(bytes).map_err(|_| UNCERTAIN)?;
            if outcome.status == Status::Success {
                let text = outcome.output.as_str().ok_or(UNCERTAIN)?.to_owned();
                (session::TurnEnd::Succeeded, Some(text))
            } else {
                (session::TurnEnd::Failed, None)
            }
        };
        if !session::finish_turn(&self.pool, input.key, input.claim_no, end, output.as_deref(), None)
            .await
            .map_err(|_| UNCERTAIN)?
        {
            return Err(UNCERTAIN);
        }
        Ok(())
    }

    async fn recover_and_settle(
        &self,
        input: &StepInput,
        receipt: Receipt,
    ) -> Result<Vec<u8>, &'static str> {
        let bytes = self.recover(input, receipt).await?;
        self.settle_recovered(input, &bytes).await?;
        Ok(bytes)
    }

    async fn dispatch(
        &self,
        input: &StepInput,
        body: Vec<u8>,
        model: &str,
        started_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(String, Usage), (&'static str, Usage)> {
        let response = self
            .client
            .post(format!("{}/chat/completions", self.base))
            .bearer_auth(&self.bearer)
            .header("Idempotency-Key", input.effect_key())
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|_| (UNCERTAIN, Usage::default()))?;
        if let Some(header) = response.headers().get("x-request-id") {
            let id = header.to_str().map_err(|_| (UNCERTAIN, Usage::default()))?;
            if !self.valid_id(id)
                || !self
                    .update(
                        input,
                        Some(id),
                        None,
                        Some(model),
                        None,
                        Some(started_at),
                        None,
                    )
                    .await
                    .map_err(|error| (error, Usage::default()))?
            {
                return Err((UNCERTAIN, Usage::default()));
            }
        }
        let status = response.status();
        let body = read_body(response)
            .await
            .map_err(|error| (error, Usage::default()))?;
        let usage = response_usage(&body);
        if !status.is_success() {
            return Err(("model_failed", usage));
        }
        completion(body, None).map_err(|error| (error, usage))
    }

    /// Execute one durable session turn. The turn row freezes the request
    /// input before dispatch; an uncertain outcome leaves it open so a retry
    /// resumes the same turn, while a deterministic failure closes it.
    async fn execute_session(
        &self,
        input: &StepInput,
        prepared: Prepared<'_>,
    ) -> Result<Vec<u8>, &'static str> {
        let turn = session::open_turn(
            &self.pool,
            input.key,
            input.claim_no,
            &input.job.node,
            &prepared.input,
        )
        .await
        .map_err(|_| UNCERTAIN)?;
        let messages = session::replay_messages(prepared.system, &turn.history, &turn.input)
            .map_err(|_| "model_config")?;
        let body = chat_body(prepared.model, messages)?;
        let started_at = chrono::Utc::now();
        if !self
            .update(
                input,
                None,
                None,
                Some(prepared.model),
                None,
                Some(started_at),
                None,
            )
            .await?
        {
            let receipt = self.receipt(input.key).await?.ok_or(UNCERTAIN)?;
            return self.recover_and_settle(input, receipt).await;
        }
        let result = self
            .dispatch(input, body, prepared.model, started_at)
            .await;
        let (encoded, end, output, usage) = match result {
            Ok((text, usage)) => {
                let encoded = encode(Ok(text.clone()), self.loopback_credential())?;
                // Decode in a lexical block and keep only owned Send data for
                // the subsequent awaits; `Outcome` holds Rc<JsonValue>.
                let succeeded = {
                    let outcome: Outcome =
                        serde_json::from_slice(&encoded).map_err(|_| UNCERTAIN)?;
                    outcome.status == Status::Success
                };
                if succeeded {
                    (encoded, session::TurnEnd::Succeeded, Some(text), usage)
                } else {
                    // Secret screening can turn a completion into a failure
                    // outcome; its text must never enter replayed history.
                    (encoded, session::TurnEnd::Failed, None, usage)
                }
            }
            Err((UNCERTAIN, _)) => return Err(UNCERTAIN),
            Err((class, usage)) => (
                encode(Err(class), self.loopback_credential())?,
                session::TurnEnd::Failed,
                None,
                usage,
            ),
        };
        let saved = self
            .save(
                input,
                encoded,
                Some(usage.model.as_deref().unwrap_or(prepared.model)),
                Some(&usage),
                Some(started_at),
                Some(chrono::Utc::now()),
            )
            .await?;
        if !session::finish_turn(
            &self.pool,
            input.key,
            input.claim_no,
            end,
            output.as_deref(),
            usage.cost_microusd,
        )
        .await
        .map_err(|_| UNCERTAIN)?
        {
            return Err(UNCERTAIN);
        }
        Ok(saved)
    }

    async fn execute(&self, input: StepInput) -> Result<Vec<u8>, &'static str> {
        assert!(input.claim_no >= 0, "claim counters are non-negative");
        let key = input.key;
        if input.claim_no > 1
            && let Some(receipt) = self.receipt(key).await?
        {
            return self.recover_and_settle(&input, receipt).await;
        }
        if !results::safe(&input.job.config) {
            return Err("model_config");
        }
        let prepared = prepare(&input.job.config)?;
        if prepared.messages.is_none() {
            return self.execute_session(&input, prepared).await;
        }
        let model = prepared.model;
        let body = body_for(model, prepared.messages.ok_or("model_config")?)?;
        let started_at = chrono::Utc::now();
        if !self
            .update(
                &input,
                None,
                None,
                Some(model),
                None,
                Some(started_at),
                None,
            )
            .await?
        {
            let receipt = self.receipt(key).await?.ok_or(UNCERTAIN)?;
            return self.recover_and_settle(&input, receipt).await;
        }
        // One-shot steps keep their original contract: deterministic provider
        // failures are encoded as failure outcomes and saved, never returned
        // as execution errors. Only uncertainty aborts the attempt.
        let (result, usage) = match self.dispatch(&input, body, model, started_at).await {
            Ok((text, usage)) => (Ok(text), usage),
            Err((error, usage)) => (Err(error), usage),
        };
        let finished_at = chrono::Utc::now();
        let usage = Usage {
            model: usage.model.or_else(|| Some(model.to_owned())),
            ..usage
        };
        let encoded = encode(result, self.loopback_credential())?;
        assert!(!encoded.is_empty(), "recovered outcome must not be empty");
        self.save(
            &input,
            encoded,
            usage.model.as_deref(),
            Some(&usage),
            Some(started_at),
            Some(finished_at),
        )
        .await
    }
}

impl StepKind for Model {
    const NAME: &'static str = "model";
    const REPEAT: Repeat = Repeat::CheckFirst;

    async fn run(&self, input: StepInput, signals: Signals) -> Outcome {
        let key = input.key;
        let claim_no = input.claim_no;
        let session_turn = session::session_enabled(&input.job.config).unwrap_or(false);
        enum Run {
            Done(Result<Vec<u8>, &'static str>),
            Interrupted,
        }
        let run = tokio::select! {
            biased;
            () = signals.kill.cancelled() => Run::Interrupted,
            () = signals.cancel.cancelled() => Run::Interrupted,
            result = self.execute(input) => Run::Done(result),
        };
        let result = match run {
            Run::Done(result) => result,
            Run::Interrupted => {
                let _ = self.cancel(key, claim_no).await;
                if session_turn
                    && !session::finish_turn(
                        &self.pool,
                        key,
                        claim_no,
                        session::TurnEnd::Interrupted,
                        None,
                        None,
                    )
                    .await
                    .unwrap_or(false)
                {
                    tracing::debug!(?key, "session turn already closed on cancellation");
                }
                return Outcome::new(Status::Cancelled, Value::Null);
            }
        };
        match result {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(outcome) => results::accept(outcome),
                Err(_) => failure(UNCERTAIN),
            },
            Err(class) => failure(class),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_embedded_router_bases_are_allowed() -> Result<(), Error> {
        for url in [
            "http://example.org/v1",
            "http://127.0.0.1.example.org/v1",
            "http://127.0.0.1@192.0.2.1/v1",
            "http://user:password@127.0.0.1/v1",
            "http://[::]/v1",
            "http://127.0.0.1:0/v1",
            "file:///v1",
            "http://127.0.0.1/v1?next=other",
            "http://127.0.0.1/v1#other",
            "http://127.0.0.1/other",
        ] {
            assert!(endpoint(url).is_err());
        }
        assert_eq!(
            endpoint("http://127.0.0.1:8888")?,
            "http://127.0.0.1:8888/v1"
        );
        assert_eq!(endpoint("http://[::1]/v1/")?, "http://[::1]/v1");
        Ok(())
    }

    #[test]
    fn pending_receipts_never_authorize_a_second_completion() -> Result<(), &'static str> {
        let pending = Receipt {
            request_id: None,
            outcome: None,
        };
        assert!(matches!(pending.recover(), Err(UNCERTAIN)));
        let known = Receipt {
            request_id: Some("req-1".into()),
            outcome: None,
        };
        assert!(matches!(known.recover(), Ok(Recovery::Lookup(id)) if id == "req-1"));
        let saved = Receipt {
            request_id: Some("req-1".into()),
            outcome: Some(encode(Ok("answer".into()), Some("synthetic-key"))?),
        };
        let Recovery::Saved(bytes) = saved.recover()? else {
            return Err("expected saved result");
        };
        let outcome: Outcome = serde_json::from_slice(&bytes).map_err(|_| "invalid outcome")?;
        assert_eq!(outcome.status, Status::Success);
        assert_eq!(*outcome.output, "answer");
        Ok(())
    }

    #[test]
    fn only_matching_completion_content_recovers_a_result() {
        let detail = |id: &str| {
            json!({
                "request_id": id,
                "response": {"choices": [{"message": {"content": "answer"}}]}
            })
        };
        assert_eq!(
            completion(detail("req-1"), Some("req-1"))
                .map(|(text, _)| text)
                .as_deref(),
            Ok("answer")
        );
        assert_eq!(completion(detail("req-2"), Some("req-1")), Err(UNCERTAIN));
        let settled =
            json!({"request_id":"req-1","settlement_group":"settled","buyer_cost_micro":7});
        assert_eq!(completion(settled, Some("req-1")), Err(UNCERTAIN));
    }

    #[test]
    fn unsupported_capabilities_are_rejected_before_dispatch() {
        for field in ["stream", "live_edit", "background_turns"] {
            let config = json!({"prompt": "question", field: true});
            assert!(matches!(prepare(&config), Err("model_capability")));
        }
        let config = json!({
            "session": true,
            "system": "rules",
            "prompt": "first",
            "input": "second"
        });
        let session = prepare(&config);
        let Ok(session) = session else {
            panic!("session config must be accepted");
        };
        assert!(session.messages.is_none());
        assert_eq!(session.input, "first\n\nsecond");
        assert!(prepare(&json!({"session": true})).is_err());
    }

    #[test]
    fn one_shot_body_owns_no_leaked_or_session_messages() {
        let body = body_for(
            "auto",
            vec![Message {
                role: "user",
                content: Cow::Borrowed("question"),
            }],
        )
        .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["messages"][0]["content"], "question");
        assert_eq!(value["stream"], false);
        assert!(chat_body(
            "auto",
            vec![session::ReplayMessage {
                role: "user",
                content: "owned".into(),
            }]
        )
        .is_ok());
    }

    #[test]
    fn response_usage_preserves_reported_counts_and_cost() {
        let usage = response_usage(&json!({
            "model": "reported-model",
            "usage": {
                "prompt_tokens": 23,
                "completion_tokens": 7,
                "prompt_tokens_details": {"cached_tokens": 5, "cache_write_tokens": 7, "long_cache_write_tokens": 2},
                "completion_tokens_details": {"reasoning_tokens": 2},
                "buyer_cost_micro": 0
            }
        }));
        assert_eq!(usage.model.as_deref(), Some("reported-model"));
        assert_eq!(usage.input_tokens, Some(11));
        assert_eq!(usage.output_tokens, Some(5));
        assert_eq!(usage.cached_input_tokens, Some(5));
        assert_eq!(usage.cache_write_tokens, Some(7));
        assert_eq!(usage.long_cache_write_tokens, Some(2));
        assert_eq!(usage.reasoning_tokens, Some(2));
        assert_eq!(usage.cost_microusd, Some(0));
        let missing = response_usage(&json!({"choices": []}));
        assert_eq!(missing.input_tokens, None);
        assert_eq!(missing.cost_microusd, None);
    }

    #[tokio::test]
    async fn cancellation_saves_a_stable_finish_time() -> Result<(), Box<dyn std::error::Error>> {
        let options: sqlx::postgres::PgConnectOptions =
            std::env::var("SCARLETT_PG_TEST_URL")?.parse()?;
        let admin = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await?;
        let name = format!("fb15_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await?;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options.database(&name))
            .await?;
        crate::flow::owner::install(&pool).await?;
        let key = StepKey {
            run_id: uuid::Uuid::new_v4(),
            execution: 0,
            firing: 1,
            attempt: 0,
        };
        sqlx::query(
            "WITH fixture_shard AS (
                 INSERT INTO flow.shard (shard, slot, engine_version) VALUES (900, 0, 990)
                 RETURNING shard
             ), fixture_graph AS (
                 INSERT INTO flow.graph (digest, source, body)
                 VALUES (decode(repeat('ab', 32), 'hex'), 'source', 'body') RETURNING digest
             ), fixture_run AS (
                 INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version)
                 SELECT $1, 900, 'project', $1::text, digest, 990 FROM fixture_graph, fixture_shard
                 RETURNING run_id
             ), fixture_step AS (
                 INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body, state, claim_no)
                 SELECT $1, 0, 1, 0, 900, 'model', 'check_first', 'body', 'running', 7 FROM fixture_run
                 RETURNING run_id
             )
             INSERT INTO flow.model_receipt (run_id, execution, firing, attempt, started_at)
             SELECT $1, 0, 1, 0, clock_timestamp() FROM fixture_step",
        )
        .bind(key.run_id)
        .execute(&pool)
        .await?;
        let model = Model::new("http://127.0.0.1:8888/v1", "local".into(), pool.clone())?;
        model.cancel(key, 7).await?;
        let first: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
            "SELECT finished_at FROM flow.model_receipt
             WHERE run_id=$1 AND execution=0 AND firing=1 AND attempt=0",
        )
        .bind(key.run_id)
        .fetch_one(&pool)
        .await?;
        model.cancel(key, 7).await?;
        let second: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
            "SELECT finished_at FROM flow.model_receipt
             WHERE run_id=$1 AND execution=0 AND firing=1 AND attempt=0",
        )
        .bind(key.run_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(first, second);
        Ok(())
    }

    #[tokio::test]
    async fn local_marker_allows_benign_text_and_ids() -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect_lazy_with(Default::default());
        let base = "http://127.0.0.1:8888/v1";
        let model = Model::new(base, "local".into(), pool.clone())?;
        assert!(model.valid_id("local-1"));
        assert!(!model.valid_id("sk-synthetic"));
        let bytes = encode(Ok("use localhost".into()), model.loopback_credential())?;
        let outcome: Outcome = serde_json::from_slice(&bytes)?;
        assert_eq!(outcome.status, Status::Success);
        assert_eq!(*outcome.output, "use localhost");

        let bytes = encode(Ok("Bearer synthetic".into()), model.loopback_credential())?;
        let outcome: Outcome = serde_json::from_slice(&bytes)?;
        assert_eq!(outcome.class.as_deref(), Some("secret_result"));
        assert!(outcome.output.is_null());
        assert!(Model::new("http://127.0.0.1.example.org/v1", "local".into(), pool).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn echoed_bearer_is_not_saved() -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect_lazy_with(Default::default());
        let model = Model::new("http://127.0.0.1:8888/v1", "local-key".into(), pool)?;
        assert!(!model.valid_id("req-local-key"));
        let bytes = encode(Ok("echo local-key".into()), model.loopback_credential())?;
        let outcome: Outcome = serde_json::from_slice(&bytes)?;
        assert_eq!(outcome.class.as_deref(), Some("secret_result"));
        assert!(outcome.output.is_null());
        Ok(())
    }
}
