use super::{Repeat, Signals, StepInput, StepKind, failure, results};
pub mod session;
mod streaming;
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
    let invalid = || Error::Protocol("invalid embedded model endpoint".into());
    if base_url.is_empty() {
        return Err(invalid());
    }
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
    output_format: Option<&'a str>,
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
    if !config.is_object() {
        return Err("model_config");
    }
    let config = Config::deserialize(config).map_err(|_| "model_config")?;
    let model = config.model.unwrap_or("auto");
    if !matches!(config.output_format, None | Some("text") | Some("json")) {
        return Err("model_config");
    }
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

fn chat_body(model: &str, messages: Vec<session::ReplayMessage>, stream: bool) -> Result<Vec<u8>, &'static str> {
    let messages = messages
        .into_iter()
        .map(|message| Message {
            role: message.role,
            content: Cow::Owned(message.content),
        })
        .collect();
    body_for(model, messages, stream)
}

fn body_for(model: &str, messages: Vec<Message<'_>>, stream: bool) -> Result<Vec<u8>, &'static str> {
    let body = serde_json::to_vec(&Chat {
        model,
        messages,
        stream,
    })
    .map_err(|_| "model_config")?;
    if body.is_empty() {
        return Err("model_config");
    }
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

async fn read_completion_body(response: Response) -> Result<Value, &'static str> {
    let event_stream = response.status().is_success()
        && response.headers().get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/event-stream"));
    if event_stream {
        streaming::read(response).await
    } else {
        read_body(response).await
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
        if !chunk.is_empty() {
            super::worker::output();
        }
        body.extend_from_slice(&chunk);
    }
    if body.len() > MAX_PAYLOAD_BYTES {
        return Err("output_limit");
    }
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
    let invalid = if request_id.is_some() {
        UNCERTAIN
    } else {
        "model_response"
    };
    if !body.is_object() {
        return Err(invalid);
    }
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
        Some(Value::String(text)) if !text.is_empty() => Ok((text, usage)),
        _ => Err(invalid),
    }
}

fn encode(
    result: Result<String, &'static str>,
    credential: Option<&str>,
) -> Result<Vec<u8>, &'static str> {
    encode_output(result, credential, false)
}

fn encode_output(
    result: Result<String, &'static str>,
    credential: Option<&str>,
    structured: bool,
) -> Result<Vec<u8>, &'static str> {
    if credential.is_some_and(str::is_empty) {
        return Err("model_config");
    }
    let outcome = match result {
        Ok(text) if credential.is_some_and(|key| text.contains(key)) => failure("secret_result"),
        Ok(text) if structured => match serde_json::from_str(&text) {
            Ok(value) => Outcome::new(Status::Success, value),
            Err(_) => failure("model_output_json"),
        },
        Ok(text) => Outcome::new(Status::Success, Value::String(text)),
        Err(UNCERTAIN) => return Err(UNCERTAIN),
        Err(class) => failure(class),
    };
    let serialized = serde_json::to_vec(&results::accept(outcome)).map_err(|_| UNCERTAIN)?;
    if serialized.is_empty() {
        return Err(UNCERTAIN);
    }
    Ok(serialized)
}

fn session_result(bytes: &[u8], structured: bool) -> Result<(session::TurnEnd, Option<String>), &'static str> {
    let outcome: Outcome = serde_json::from_slice(bytes).map_err(|_| UNCERTAIN)?;
    if outcome.status != Status::Success {
        return Ok((session::TurnEnd::Failed, None));
    }
    let text = match (structured, outcome.output.as_str()) {
        (false, Some(text)) => text.to_owned(),
        _ => serde_json::to_string(&outcome.output).map_err(|_| UNCERTAIN)?,
    };
    Ok((session::TurnEnd::Succeeded, Some(text)))
}

impl Model {
    pub fn new(base_url: &str, bearer: String, pool: PgPool) -> Result<Self, Error> {
        let base = endpoint(base_url)?;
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
        Ok(model)
    }

    fn loopback_credential(&self) -> Option<&str> {
        (self.bearer != "local").then_some(self.bearer.as_str())
    }

    fn valid_id(&self, id: &str) -> bool {
        let ok = (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            && self
                .loopback_credential()
                .is_none_or(|key| !id.contains(key))
            && results::safe(&Value::String(id.to_owned()));
        ok
    }

    async fn receipt(&self, key: StepKey) -> Result<Option<Receipt>, &'static str> {
        if key.attempt < 0 || key.execution < 0 {
            return Err("model_step");
        }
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
        Ok(result.rows_affected() == 1)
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
        if bytes.is_empty() {
            return Err(UNCERTAIN);
        }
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
                    encode_output(Ok(text), self.loopback_credential(), input.job.config["output_format"] == "json")?,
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
        let (end, output) = session_result(bytes, input.job.config["output_format"] == "json")?;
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
        let body = read_completion_body(response)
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
        let body = chat_body(prepared.model, messages, input.job.config["stream"] == true)?;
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
                let structured = input.job.config["output_format"] == "json";
                let encoded = encode_output(Ok(text), self.loopback_credential(), structured)?;
                let (end, output) = session_result(&encoded, structured)?;
                (encoded, end, output, usage)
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
        if input.claim_no < 0 {
            return Err("model_step");
        }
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
        let body = body_for(model, prepared.messages.ok_or("model_config")?, input.job.config["stream"] == true)?;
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
        let encoded = encode_output(result, self.loopback_credential(), input.job.config["output_format"] == "json")?;
        if encoded.is_empty() {
            return Err(UNCERTAIN);
        }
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
mod tests;
