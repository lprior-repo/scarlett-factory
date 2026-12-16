//! Unary stored-memory turn extraction at the parity boundary.
//!
//! One fenced admission, one bounded Responses exchange, one settlement
//! transaction. The receipt classification mirrors the strict queue-only
//! terminal contract of `factory-turn/src/responses_terminal.rs`
//! (MaxQueueTerminal, 2f56cc2c4) without depending on that module: the
//! same status taxonomy, the same legacy-fallback artifact shapes, the
//! same scan priority (first structural defect > refusal > calls > …),
//! and the same clamped detail bounds. Divergences from the production
//! generate path are flagged at [`StoredUnaryTurnResult`].

use axum::http::HeaderMap;
use chrono::{DateTime, Duration, Utc};
use factory_turn::{
    FactoryError,
    provider_endpoint::WireEndpoint,
    rig_http::once::{OnceError, ResponsesOnce},
    turn_wire::WireKind,
};
use mastra_pg::{
    agent_turn_admission::{
        EffectPermission, QueueAdmissionError, SettlementOutcome, SettlementReceipt,
        settle_admission_turn,
    },
    mastra_memory::NewMessage,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::super::factory_request_auth::RequestAuth;

use super::{
    memory, output_text,
    request::{Turn, uses_developer_instructions},
    usage::{js_numbers, usage},
};

pub(super) const MAX_DETAIL_CALLS: usize = 4;
pub(super) const DETAIL_TEXT_LIMIT: usize = 256;
pub(super) const DETAIL_ID_LIMIT: usize = 128;

/// Fenced unary turn request pinned to one provider wire.
pub struct UnaryTurnRequest<'a> {
    pub auth: &'a RequestAuth,
    pub agent_id: &'a str,
    pub model_id: &'a str,
    pub instructions: &'a [&'a str],
    pub user_text: &'a str,
}

/// Provider override for the single Responses exchange.
#[derive(Clone, Debug)]
pub struct PinnedUnary<'a> {
    pub provider: WireKind,
    pub api_key: Option<&'a str>,
    pub base_url: Option<&'a str>,
}

/// Structured receipt classification for one unary Responses exchange.
#[derive(Clone, Debug, PartialEq)]
pub enum UnaryTurnOutcome {
    Completed(CompletedUnaryTurn),
    ToolUse(ToolUseReceipt),
    KnownFailed(KnownUnaryFailure),
    Indeterminate(IndeterminateUnary),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompletedUnaryTurn {
    pub response_id: String,
    pub assembled_text: String,
    pub stored_text: String,
    pub item_id: String,
    pub usage: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum KnownUnaryFailure {
    Refusal {
        refusals: Vec<String>,
    },
    ProviderFailed {
        status: String,
        code: Option<String>,
        message: Option<String>,
    },
    ProviderError {
        code: Option<String>,
        message: Option<String>,
    },
    Incomplete {
        reason: Option<String>,
    },
    EndedWhile {
        status: String,
    },
    HttpError {
        status: u16,
        code: Option<String>,
        message: Option<String>,
    },
    NonSuccessUnstructured,
    Executor {
        kind: &'static str,
        error: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum IndeterminateUnary {
    PayloadUnparseable,
    PayloadNotObject,
    MissingStatus,
    MalformedStatus,
    UnknownStatus,
    SuccessUnconfirmed,
    Redirect,
    NonSuccessUnparseable,
    MissingResponseId,
    MissingOutput,
    MalformedOutput,
    NonAssistantRole,
    MalformedTextPart,
    EmptyAssistantText,
    LegacyFallbackBody,
    LegacyFallbackSynthetic,
}

#[derive(Debug)]
pub enum StoredUnaryTurnError {
    UnsupportedProvider(WireKind),
    Admission { source: QueueAdmissionError },
    Endpoint(FactoryError),
    Wire(OnceError),
}

impl std::fmt::Display for StoredUnaryTurnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedProvider(kind) => {
                write!(f, "unary stored turn requires OpenAI wire, got {kind:?}")
            }
            Self::Admission { source } => write!(f, "unary admission settlement failed: {source}"),
            Self::Endpoint(source) => write!(f, "unary endpoint configuration failed: {source}"),
            Self::Wire(source) => write!(f, "unary responses wire failure: {source}"),
        }
    }
}

impl std::error::Error for StoredUnaryTurnError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Admission { source } => Some(source),
            Self::Endpoint(source) => Some(source),
            Self::Wire(source) => Some(source),
            Self::UnsupportedProvider(_) => None,
        }
    }
}

/// One settled unary turn at the parity boundary.
pub struct StoredUnaryTurnResult {
    pub settled: bool,
    pub receipt: Option<SettlementReceipt>,
    pub outcome: Option<UnaryTurnOutcome>,
    pub transport: Option<OnceError>,
}

impl StoredUnaryTurnResult {
    /// Divergence flags against the production generate path:
    /// 1. Production runs a multi-call tool loop; the narrow unary profile
    ///    settles unsolicited calls as `KnownFailed::unsolicited_tool_use`.
    /// 2. Production assembles assistant text via `output_text` first-part
    ///    projection; this boundary stores the strict `text_parts` join.
    /// 3. Observer context injection is skipped (narrow profile, no OM read).
    pub fn divergence_flags(&self) -> [&'static str; 3] {
        [
            "tool-loop-vs-unsolicited-settlement",
            "output-text-projection-vs-strict-text-join",
            "observer-context-skipped",
        ]
    }
}

pub async fn execute_stored_unary_turn(
    pool: &PgPool,
    permission: &EffectPermission,
    pinned: &PinnedUnary<'_>,
    turn: UnaryTurnRequest<'_>,
) -> Result<StoredUnaryTurnResult, StoredUnaryTurnError> {
    if pinned.provider != WireKind::OpenAi {
        return Err(StoredUnaryTurnError::UnsupportedProvider(pinned.provider));
    }

    let memory_resource = json!({
        "memory": {
            "resource": permission.resource_id(),
            "thread": permission.thread_id(),
        }
    });
    let headers = HeaderMap::new();
    let call = memory::Call {
        provider: WireKind::OpenAi,
        agent_id: turn.agent_id,
        model_id: turn.model_id,
        instructions: turn.instructions,
        stream: false,
    };
    let turns = [Turn::from_text("user", turn.user_text)];

    let stored =
        match memory::prepare(pool, turn.auth, &memory_resource, &call, &turns, &headers).await {
            Ok(Some(memory::Memory::Stored { run, wire })) => (run, wire),
            Ok(Some(memory::Memory::Ephemeral { .. })) => {
                return Ok(StoredUnaryTurnResult {
                    settled: false,
                    receipt: None,
                    outcome: None,
                    transport: None,
                });
            }
            Ok(None) => {
                return Ok(StoredUnaryTurnResult {
                    settled: false,
                    receipt: None,
                    outcome: None,
                    transport: None,
                });
            }
            Err(rejected) => {
                let detail = json!({
                    "kind": "prepare_rejected",
                    "status": rejected.status().as_u16(),
                });
                let outcome = SettlementOutcome::KnownFailed { detail };
                let receipt = settle_admission_turn(
                    pool,
                    permission.resource_id(),
                    permission.thread_id(),
                    permission,
                    &outcome,
                    &[],
                    None,
                )
                .await
                .map_err(|source| StoredUnaryTurnError::Admission { source })?;
                return Ok(StoredUnaryTurnResult {
                    settled: true,
                    receipt: Some(receipt),
                    outcome: None,
                    transport: None,
                });
            }
        };
    let (run, mut wire) = stored;

    if uses_developer_instructions(turn.model_id) {
        if let Some(body) = wire.body.as_object_mut() {
            if let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) {
                for item in items {
                    if item.get("role").and_then(Value::as_str) == Some("system") {
                        if let Some(object) = item.as_object_mut() {
                            object.insert("role".into(), json!("developer"));
                        }
                    }
                }
            }
        }
    }

    let api_key: String = pinned
        .api_key
        .map(str::to_owned)
        .unwrap_or_else(|| WireKind::OpenAi.api_key());
    if api_key.is_empty() {
        let outcome = SettlementOutcome::KnownFailed {
            detail: json!({"kind": "missing_credential"}),
        };
        let receipt = settle_admission_turn(
            pool,
            permission.resource_id(),
            permission.thread_id(),
            permission,
            &outcome,
            &[],
            None,
        )
        .await
        .map_err(|source| StoredUnaryTurnError::Admission { source })?;
        return Ok(StoredUnaryTurnResult {
            settled: true,
            receipt: Some(receipt),
            outcome: Some(UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::Executor {
                kind: "missing_credential",
                error: None,
            })),
            transport: None,
        });
    }

    let base_url = match pinned.base_url {
        Some(base) => base.to_owned(),
        None => WireKind::OpenAi
            .configured_base()
            .map_err(StoredUnaryTurnError::Endpoint)?,
    };
    let once = match ResponsesOnce::new(&base_url) {
        Ok(once) => once,
        Err(error) => {
            let detail = json!({"kind": "once_build", "error": error.to_string()});
            let receipt = settle_admission_turn(
                pool,
                permission.resource_id(),
                permission.thread_id(),
                permission,
                &SettlementOutcome::KnownFailed { detail },
                &[],
                None,
            )
            .await
            .map_err(|source| StoredUnaryTurnError::Admission { source })?;
            return Ok(StoredUnaryTurnResult {
                settled: true,
                receipt: Some(receipt),
                outcome: Some(UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::Executor {
                    kind: "once_build",
                    error: Some(error.to_string()),
                })),
                transport: None,
            });
        }
    };
    let receipt = match once.send_json(&api_key, &wire.body).await {
        Ok(receipt) => receipt,
        Err(OnceError::Build(error)) => {
            let detail = json!({"kind": "pre_io_build", "error": error});
            let receipt = settle_admission_turn(
                pool,
                permission.resource_id(),
                permission.thread_id(),
                permission,
                &SettlementOutcome::KnownFailed { detail },
                &[],
                None,
            )
            .await
            .map_err(|source| StoredUnaryTurnError::Admission { source })?;
            return Ok(StoredUnaryTurnResult {
                settled: true,
                receipt: Some(receipt),
                outcome: Some(UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::Executor {
                    kind: "pre_io_build",
                    error: Some(error),
                })),
                transport: None,
            });
        }
        Err(other) => {
            return Ok(StoredUnaryTurnResult {
                settled: false,
                receipt: None,
                outcome: None,
                transport: Some(other),
            });
        }
    };

    let mut body: Value = match serde_json::from_slice::<Value>(&receipt.body) {
        Ok(value) => value,
        Err(_) => {
            let indeterminate = if receipt.status == 200 {
                IndeterminateUnary::PayloadUnparseable
            } else {
                IndeterminateUnary::NonSuccessUnparseable
            };
            return Ok(StoredUnaryTurnResult {
                settled: false,
                receipt: None,
                outcome: Some(UnaryTurnOutcome::Indeterminate(indeterminate)),
                transport: None,
            });
        }
    };
    js_numbers(&mut body);
    let outcome = classify_unary_receipt(receipt.status, &body);

    let user_at = Utc::now();
    let assistant_at = run.reply_at(user_at);
    let (assistant_ms, created_at_iso) = memory::stamp(assistant_at);

    match outcome {
        UnaryTurnOutcome::Completed(completed) => {
            let prior = run.continuation();
            let text = completed.assembled_text.clone();
            let mut parts = prior
                .and_then(|message| message["content"]["parts"].as_array())
                .cloned()
                .unwrap_or_default();
            parts.push(memory::assistant_text_part(
                &text,
                Some(completed.item_id.as_str()),
                assistant_ms,
                run.estimated,
            ));
            let mut content = json!({
                "format": 2,
                "content": text,
                "metadata": run.assistant_metadata(),
                "parts": parts,
            });
            let merge = run
                .inputs
                .last()
                .is_some_and(|input| input.role == "assistant");
            let plain = run.inputs.len() - usize::from(merge);
            let mut rows = input_rows_owned(&run, user_at, plain);
            if merge {
                let (input_ms, _) = memory::stamp(user_at + Duration::milliseconds(plain as i64));
                let mut merged = vec![json!({
                    "type": "text",
                    "text": run.inputs[plain].text,
                    "createdAt": input_ms,
                })];
                if let Some(stored_parts) = content["parts"].as_array() {
                    merged.extend(stored_parts.iter().cloned());
                }
                content["parts"] = Value::Array(merged);
            }
            let (row_id, row_created_at) = match prior {
                Some(message) => (
                    message["id"].as_str().unwrap_or_default().to_owned(),
                    message["createdAt"]
                        .as_str()
                        .unwrap_or(&created_at_iso)
                        .to_owned(),
                ),
                None => (Uuid::new_v4().to_string(), created_at_iso),
            };
            rows.push(OwnedRow {
                id: row_id,
                role: "assistant".to_owned(),
                content: content.to_string(),
                created_at: row_created_at,
            });
            let detail = json!({
                "kind": "completed",
                "responseId": completed.response_id.clone(),
                "textPrefix": clamp_text(&text),
            });
            finish(
                pool,
                permission,
                &run,
                SettlementOutcome::Completed { detail },
                rows,
                prior,
                UnaryTurnOutcome::Completed(completed),
            )
            .await
        }
        UnaryTurnOutcome::ToolUse(tool_use) => {
            let calls: Vec<Value> = tool_use
                .calls
                .iter()
                .take(MAX_DETAIL_CALLS)
                .map(|call| {
                    json!({
                        "name": call.name,
                        "callId": call.call_id,
                        "arguments": clamp_text(&call.arguments),
                    })
                })
                .collect();
            let detail = json!({
                "kind": "unsolicited_tool_use",
                "responseId": tool_use.response_id,
                "calls": calls,
            });
            let rows = input_rows_owned(&run, user_at, run.inputs.len());
            finish(
                pool,
                permission,
                &run,
                SettlementOutcome::KnownFailed { detail },
                rows,
                None,
                UnaryTurnOutcome::ToolUse(tool_use),
            )
            .await
        }
        UnaryTurnOutcome::KnownFailed(failure) => {
            let detail = failure_detail(&failure);
            let refusal = matches!(failure, KnownUnaryFailure::Refusal { .. });
            let prior = refusal.then(|| run.continuation()).flatten();
            let rows = failure_rows(
                &run,
                &failure,
                user_at,
                assistant_ms,
                &created_at_iso,
                prior,
            );
            finish(
                pool,
                permission,
                &run,
                SettlementOutcome::KnownFailed { detail },
                rows,
                prior,
                UnaryTurnOutcome::KnownFailed(failure),
            )
            .await
        }
        UnaryTurnOutcome::Indeterminate(indeterminate) => Ok(StoredUnaryTurnResult {
            settled: false,
            receipt: None,
            outcome: Some(UnaryTurnOutcome::Indeterminate(indeterminate)),
            transport: None,
        }),
    }
}

struct OwnedRow {
    id: String,
    role: String,
    content: String,
    created_at: String,
}

fn input_rows_owned(run: &memory::Run, user_at: DateTime<Utc>, plain: usize) -> Vec<OwnedRow> {
    run.input_rows(user_at)
        .take(plain)
        .map(|(input, at, content)| OwnedRow {
            id: input.id.clone(),
            role: input.role.clone(),
            content: content.to_string(),
            created_at: memory::stamp(at).1,
        })
        .collect()
}

async fn finish(
    pool: &PgPool,
    permission: &EffectPermission,
    run: &memory::Run,
    settlement: SettlementOutcome,
    rows: Vec<OwnedRow>,
    prior: Option<&Value>,
    outcome: UnaryTurnOutcome,
) -> Result<StoredUnaryTurnResult, StoredUnaryTurnError> {
    let (resource_id, thread_id) = run.thread_scope();
    let messages: Vec<NewMessage<'_>> = rows
        .iter()
        .map(|row| NewMessage {
            id: &row.id,
            thread_id,
            resource_id,
            role: &row.role,
            content: &row.content,
            created_at: Some(&row.created_at),
        })
        .collect();
    let receipt = settle_admission_turn(
        pool,
        resource_id,
        thread_id,
        permission,
        &settlement,
        &messages,
        prior,
    )
    .await
    .map_err(|source| StoredUnaryTurnError::Admission { source })?;
    Ok(StoredUnaryTurnResult {
        settled: true,
        receipt: Some(receipt),
        outcome: Some(outcome),
        transport: None,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolUseReceipt {
    pub response_id: String,
    pub calls: Vec<ToolCallReceipt>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCallReceipt {
    pub name: String,
    pub call_id: String,
    pub arguments: String,
}

fn classify_unary_receipt(status: u16, raw: &Value) -> UnaryTurnOutcome {
    if status == 200 {
        return classify_success_body(raw);
    }
    if (201..=299).contains(&status) {
        return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::SuccessUnconfirmed);
    }
    if (300..=399).contains(&status) {
        return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::Redirect);
    }
    let error = raw.get("error");
    let code = error
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str);
    let message = error
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str);
    if code.is_some() || message.is_some() {
        return UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::HttpError {
            status,
            code: code.map(str::to_owned),
            message: message.map(str::to_owned),
        });
    }
    UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::NonSuccessUnstructured)
}

fn classify_success_body(body: &Value) -> UnaryTurnOutcome {
    if body.as_str().is_some() {
        return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::LegacyFallbackBody);
    }
    let object = match body.as_object() {
        Some(object) => object,
        None => return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::PayloadNotObject),
    };
    if object.len() == 1
        && object
            .get("output")
            .and_then(Value::as_array)
            .is_some_and(|output| output.is_empty())
    {
        return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::LegacyFallbackSynthetic);
    }
    let status = match body.get("status") {
        None => return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MissingStatus),
        Some(Value::String(status)) => status.as_str(),
        Some(_) => return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MalformedStatus),
    };
    match status {
        "incomplete" => {
            let reason = body
                .pointer("/incomplete_details/reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            return UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::Incomplete { reason });
        }
        "failed" | "cancelled" => {
            return UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::ProviderFailed {
                status: status.to_owned(),
                code: body.get("code").and_then(Value::as_str).map(str::to_owned),
                message: body
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }
        "queued" | "in_progress" => {
            return UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::EndedWhile {
                status: status.to_owned(),
            });
        }
        "completed" => {}
        _ => return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::UnknownStatus),
    }
    if body.get("error").is_some_and(|error| !error.is_null()) {
        return UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::ProviderError {
            code: body
                .get("error")
                .and_then(|error| error.get("code"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            message: body
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned),
        });
    }
    let response_id = match body.get("id").and_then(Value::as_str) {
        Some(id) => id.to_owned(),
        None => return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MissingResponseId),
    };
    let output = match body.get("output") {
        None => return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MissingOutput),
        Some(Value::Array(output)) => output.clone(),
        Some(_) => return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MalformedOutput),
    };
    scan_output(&response_id, body, &output)
}

fn scan_output(response_id: &str, body: &Value, output: &[Value]) -> UnaryTurnOutcome {
    let mut scan = Scan::default();
    for item in output {
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
        match item_type {
            "message" => {
                if item.get("role").and_then(Value::as_str) != Some("assistant") {
                    return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::NonAssistantRole);
                }
                match item.get("content") {
                    Some(Value::Array(content)) => scan_message(content, &mut scan),
                    _ => {
                        return UnaryTurnOutcome::Indeterminate(
                            IndeterminateUnary::MalformedOutput,
                        );
                    }
                }
            }
            "reasoning" => {
                let summary = item
                    .get("summary")
                    .and_then(Value::as_array)
                    .map(|summaries| {
                        summaries
                            .iter()
                            .filter_map(|part| part.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n\n")
                    });
                let text = summary.filter(|text| !text.is_empty()).or_else(|| {
                    item.get("content")
                        .and_then(Value::as_array)
                        .map(|parts| {
                            parts
                                .iter()
                                .filter_map(|part| part.get("text").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join("\n\n")
                        })
                        .filter(|text| !text.is_empty())
                });
                if let Some(text) = text {
                    scan.reasoning_parts.push(text);
                }
            }
            "function_call" | "custom_tool_call" => scan.calls.push(ToolCallReceipt {
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                call_id: item
                    .get("call_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                arguments: item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            }),
            _ => scan.unsupported_items.push(item_type.to_owned()),
        }
    }
    if !scan.defects.is_empty() {
        return UnaryTurnOutcome::Indeterminate(scan.defects.remove(0));
    }
    if !scan.refusals.is_empty() {
        return UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::Refusal {
            refusals: scan.refusals,
        });
    }
    if !scan.calls.is_empty() {
        return UnaryTurnOutcome::ToolUse(ToolUseReceipt {
            response_id: response_id.to_owned(),
            calls: scan.calls,
        });
    }
    let text_parts: Vec<String> = scan
        .texts
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect();
    if text_parts.is_empty() {
        return UnaryTurnOutcome::Indeterminate(IndeterminateUnary::EmptyAssistantText);
    }
    UnaryTurnOutcome::Completed(CompletedUnaryTurn {
        response_id: response_id.to_owned(),
        assembled_text: text_parts.join(""),
        stored_text: output_text(body).unwrap_or_default().to_owned(),
        item_id: body
            .pointer("/output/0/id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        usage: usage(body),
    })
}

#[derive(Default)]
struct Scan {
    defects: Vec<IndeterminateUnary>,
    refusals: Vec<String>,
    calls: Vec<ToolCallReceipt>,
    texts: Vec<String>,
    reasoning_parts: Vec<String>,
    unsupported_items: Vec<String>,
}

fn scan_message(content: &[Value], scan: &mut Scan) {
    for part in content {
        let part_type = part.get("type").and_then(Value::as_str).unwrap_or_default();
        match part_type {
            "text" | "input_text" => {
                scan.texts.push(
                    part.get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                );
            }
            "output_text" => match part.get("text").and_then(Value::as_str) {
                Some(text) => scan.texts.push(text.to_owned()),
                None => scan.defects.push(IndeterminateUnary::MalformedTextPart),
            },
            "refusal" => {
                let refusal = part
                    .get("refusal")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !refusal.is_empty() {
                    scan.refusals.push(refusal.to_owned());
                }
            }
            _ => {
                if part.get("refusal").and_then(Value::as_str).is_none() {
                    scan.defects.push(IndeterminateUnary::MalformedOutput);
                }
            }
        }
    }
}

fn failure_detail(failure: &KnownUnaryFailure) -> Value {
    match failure {
        KnownUnaryFailure::Refusal { refusals } => json!({
            "kind": "refusal",
            "textPrefix": clamp_text(&refusals.join("\n\n")),
        }),
        KnownUnaryFailure::ProviderFailed {
            status,
            code,
            message,
        } => json!({
            "kind": "provider_failed",
            "status": status,
            "code": code,
            "message": message.as_deref().map(clamp_text),
        }),
        KnownUnaryFailure::ProviderError { code, message } => json!({
            "kind": "provider_error",
            "code": code,
            "message": message.as_deref().map(clamp_text),
        }),
        KnownUnaryFailure::Incomplete { reason } => json!({
            "kind": "incomplete",
            "reason": reason.as_deref().map(clamp_text),
        }),
        KnownUnaryFailure::EndedWhile { status } => json!({
            "kind": "ended_while",
            "status": status,
        }),
        KnownUnaryFailure::HttpError {
            status,
            code,
            message,
        } => json!({
            "kind": "http_error",
            "status": status,
            "code": code,
            "message": message.as_deref().map(clamp_text),
        }),
        KnownUnaryFailure::NonSuccessUnstructured => json!({"kind": "non_success_unstructured"}),
        KnownUnaryFailure::Executor { kind, error } => json!({
            "kind": kind,
            "error": error.as_deref().map(clamp_text),
        }),
    }
}

fn failure_rows(
    run: &memory::Run,
    failure: &KnownUnaryFailure,
    user_at: DateTime<Utc>,
    assistant_ms: i64,
    created_at_iso: &str,
    prior: Option<&Value>,
) -> Vec<OwnedRow> {
    let mut rows = Vec::new();
    let assistant_row = match failure {
        KnownUnaryFailure::Refusal { refusals } => {
            let text = refusals.join("\n\n");
            let mut parts = prior_parts(prior);
            parts.push(memory::assistant_text_part(
                &text,
                None,
                assistant_ms,
                run.estimated,
            ));
            let content = json!({
                "format": 2,
                "content": text,
                "metadata": run.assistant_metadata(),
                "parts": parts,
            });
            Some(OwnedRow {
                id: Uuid::new_v4().to_string(),
                role: "assistant".to_owned(),
                content: content.to_string(),
                created_at: created_at_iso.to_owned(),
            })
        }
        KnownUnaryFailure::Executor { .. } => None,
        _ => {
            let text = failure_text(failure);
            let error = error_value(failure);
            let mut parts = prior_parts(prior);
            if !text.is_empty() {
                parts.push(memory::assistant_text_part(
                    &text,
                    None,
                    assistant_ms,
                    run.estimated,
                ));
            }
            parts.push(memory::assistant_error_part(&error, assistant_ms));
            let content = json!({
                "format": 2,
                "content": text,
                "metadata": run.assistant_metadata(),
                "parts": parts,
            });
            Some(OwnedRow {
                id: Uuid::new_v4().to_string(),
                role: "assistant".to_owned(),
                content: content.to_string(),
                created_at: created_at_iso.to_owned(),
            })
        }
    };
    let merge = assistant_row.is_some()
        && run
            .inputs
            .last()
            .is_some_and(|input| input.role == "assistant");
    let plain = run.inputs.len() - usize::from(merge);
    for (input, at, content) in run.input_rows(user_at).take(plain) {
        rows.push(OwnedRow {
            id: input.id.clone(),
            role: input.role.clone(),
            content: content.to_string(),
            created_at: memory::stamp(at).1,
        });
    }
    if let Some(mut row) = assistant_row {
        if merge {
            let (input_ms, _) = memory::stamp(user_at + Duration::milliseconds(plain as i64));
            let mut content: Value =
                serde_json::from_str(&row.content).unwrap_or_else(|_| json!({"parts": []}));
            let mut merged = vec![json!({
                "type": "text",
                "text": run.inputs[plain].text,
                "createdAt": input_ms,
            })];
            if let Some(stored_parts) = content["parts"].as_array() {
                merged.extend(stored_parts.iter().cloned());
            }
            content["parts"] = Value::Array(merged);
            row.content = content.to_string();
        }
        rows.push(row);
    }
    rows
}

fn prior_parts(prior: Option<&Value>) -> Vec<Value> {
    prior
        .and_then(|message| message["content"]["parts"].as_array())
        .cloned()
        .unwrap_or_default()
}

fn failure_text(failure: &KnownUnaryFailure) -> String {
    match failure {
        KnownUnaryFailure::Refusal { refusals } => refusals.join("\n\n"),
        KnownUnaryFailure::ProviderFailed { message, .. } => message.clone().unwrap_or_default(),
        KnownUnaryFailure::ProviderError { message, .. } => message.clone().unwrap_or_default(),
        KnownUnaryFailure::Incomplete { reason } => reason.clone().unwrap_or_default(),
        KnownUnaryFailure::HttpError { message, .. } => message.clone().unwrap_or_default(),
        KnownUnaryFailure::NonSuccessUnstructured => String::new(),
        KnownUnaryFailure::Executor { error, .. } => error.clone().unwrap_or_default(),
        KnownUnaryFailure::EndedWhile { status } => status.clone(),
    }
}

fn error_value(failure: &KnownUnaryFailure) -> Value {
    match failure {
        KnownUnaryFailure::ProviderFailed { code, message, .. } => json!({
            "code": code,
            "message": message,
        }),
        KnownUnaryFailure::ProviderError { code, message } => json!({
            "code": code,
            "message": message,
        }),
        KnownUnaryFailure::HttpError {
            status,
            code,
            message,
        } => json!({
            "status": status,
            "code": code,
            "message": message,
        }),
        KnownUnaryFailure::Incomplete { reason } => json!({"reason": reason}),
        _ => json!({"kind": "known_failure"}),
    }
}

fn clamp_text(text: &str) -> String {
    if text.chars().count() <= DETAIL_TEXT_LIMIT {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(DETAIL_TEXT_LIMIT).collect();
    format!("{prefix}… ({} chars total)", text.chars().count())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;
    use mastra_pg::{
        agent_turn_admission::{
            AdmissionReceipt, AdmissionRequest, AdmissionState, ClaimOutcome, admit_turn,
            begin_effect, claim_next_turn, ensure_admission_schema, read_admission,
        },
        mastra_memory::{Order, ensure_thread, list_messages},
    };
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn body(payload: Value) -> UnaryTurnOutcome {
        classify_unary_receipt(200, &payload)
    }

    async fn admit_and_claim(
        pool: &PgPool,
        turn: i64,
    ) -> mastra_pg::agent_turn_admission::RedactedAdmission {
        let admitted = admit_turn(
            pool,
            &AdmissionRequest {
                thread_id: "unary-thread",
                resource_id: "unary-resource",
                payload: json!({"turn": turn}),
                retry_key: None,
            },
        )
        .await
        .expect("admit turn");
        let AdmissionReceipt::Admitted(admission) = admitted else {
            panic!("expected admitted turn {turn}");
        };
        let claimed = claim_next_turn(
            pool,
            "unary-resource",
            "unary-thread",
            "unary-owner",
            60_000,
        )
        .await
        .expect("claim turn");
        let ClaimOutcome::Claimed(claimed_admission, _) = claimed else {
            panic!("expected claimed turn {turn}");
        };
        assert_eq!(claimed_admission.admission_id, admission.admission_id);
        claimed_admission
    }

    #[test]
    fn completed_body_yields_completed_with_joined_text_and_stored_projection() {
        let outcome = body(json!({
            "id": "resp_1",
            "status": "completed",
            "output": [
                {"type": "message", "role": "assistant", "content": [
                    {"type": "output_text", "text": "first part"},
                    {"type": "output_text", "text": "second"}
                ]}
            ]
        }));
        let UnaryTurnOutcome::Completed(completed) = outcome else {
            panic!("expected completed");
        };
        assert_eq!(completed.response_id, "resp_1");
        assert_eq!(completed.assembled_text, "first partsecond");
        assert_eq!(completed.stored_text, "first part");
        assert_eq!(completed.item_id, "");
    }

    #[test]
    fn refusal_body_yields_refusal_failure() {
        let outcome = body(json!({
            "id": "resp_1",
            "status": "completed",
            "output": [
                {"type": "message", "role": "assistant", "content": [
                    {"type": "refusal", "refusal": "cannot comply"}
                ]}
            ]
        }));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::Refusal {
                refusals: vec!["cannot comply".to_owned()]
            })
        );
    }

    #[test]
    fn function_call_yields_tool_use() {
        let outcome = body(json!({
            "id": "resp_1",
            "status": "completed",
            "output": [
                {"type": "function_call", "name": "shell", "call_id": "call_1", "arguments": "{\"cmd\":\"ls\"}"}
            ]
        }));
        let UnaryTurnOutcome::ToolUse(tool_use) = outcome else {
            panic!("expected tool use");
        };
        assert_eq!(tool_use.response_id, "resp_1");
        assert_eq!(tool_use.calls.len(), 1);
        assert_eq!(tool_use.calls[0].name, "shell");
    }

    #[test]
    fn incomplete_status_yields_incomplete_failure() {
        let outcome = body(json!({
            "id": "resp_1",
            "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"}
        }));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::Incomplete {
                reason: Some("max_output_tokens".to_owned())
            })
        );
    }

    #[test]
    fn failed_status_yields_provider_failed() {
        let outcome = body(json!({
            "id": "resp_1",
            "status": "failed",
            "code": "server_error",
            "message": "upstream died"
        }));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::ProviderFailed {
                status: "failed".to_owned(),
                code: Some("server_error".to_owned()),
                message: Some("upstream died".to_owned())
            })
        );
    }

    #[test]
    fn completed_with_error_object_yields_provider_error() {
        let outcome = body(json!({
            "id": "resp_1",
            "status": "completed",
            "error": {"code": "tool_error", "message": "tool blew up"},
            "output": [{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "x"}]}]
        }));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::ProviderError {
                code: Some("tool_error".to_owned()),
                message: Some("tool blew up".to_owned())
            })
        );
    }

    #[test]
    fn uppercase_status_is_unknown() {
        let outcome = body(json!({"id": "resp_1", "status": "COMPLETED", "output": []}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::UnknownStatus)
        );
    }

    #[test]
    fn missing_status_is_indeterminate() {
        let outcome = body(json!({"id": "resp_1", "output": []}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MissingStatus)
        );
    }

    #[test]
    fn numeric_status_is_malformed() {
        let outcome = body(json!({"id": "resp_1", "status": 2, "output": []}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MalformedStatus)
        );
    }

    #[test]
    fn missing_id_is_indeterminate() {
        let outcome = body(json!({"status": "completed", "output": []}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MissingResponseId)
        );
    }

    #[test]
    fn missing_output_is_indeterminate() {
        let outcome = body(json!({"id": "resp_1", "status": "completed"}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MissingOutput)
        );
    }

    #[test]
    fn non_array_output_is_malformed() {
        let outcome = body(json!({"id": "resp_1", "status": "completed", "output": "oops"}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::MalformedOutput)
        );
    }

    #[test]
    fn non_assistant_message_role_is_indeterminate() {
        let outcome = body(json!({
            "id": "resp_1",
            "status": "completed",
            "output": [{"type": "message", "role": "user", "content": [{"type": "output_text", "text": "hi"}]}]
        }));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::NonAssistantRole)
        );
    }

    #[test]
    fn empty_text_parts_are_empty_assistant_text() {
        let outcome = body(json!({
            "id": "resp_1",
            "status": "completed",
            "output": [{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": ""}]}]
        }));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::EmptyAssistantText)
        );
    }

    #[test]
    fn string_body_is_legacy_fallback() {
        let outcome = body(json!("legacy string artifact"));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::LegacyFallbackBody)
        );
    }

    #[test]
    fn exact_empty_output_object_is_legacy_fallback_synthetic() {
        let outcome = body(json!({"output": []}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::LegacyFallbackSynthetic)
        );
    }

    #[test]
    fn created_status_is_success_unconfirmed() {
        let outcome = classify_unary_receipt(201, &json!({"id": "resp_1"}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::SuccessUnconfirmed)
        );
    }

    #[test]
    fn redirect_status_is_indeterminate() {
        let outcome = classify_unary_receipt(301, &json!({"id": "resp_1"}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::Indeterminate(IndeterminateUnary::Redirect)
        );
    }

    #[test]
    fn server_error_with_error_object_is_http_error() {
        let outcome = classify_unary_receipt(
            500,
            &json!({"error": {"code": "rate_limited", "message": "slow down"}}),
        );
        assert_eq!(
            outcome,
            UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::HttpError {
                status: 500,
                code: Some("rate_limited".to_owned()),
                message: Some("slow down".to_owned())
            })
        );
    }

    #[test]
    fn server_error_without_error_object_is_unstructured() {
        let outcome = classify_unary_receipt(502, &json!({"detail": "bad gateway"}));
        assert_eq!(
            outcome,
            UnaryTurnOutcome::KnownFailed(KnownUnaryFailure::NonSuccessUnstructured)
        );
    }

    #[test]
    fn text_parts_join_without_separator() {
        let outcome = body(json!({
            "id": "resp_1",
            "status": "completed",
            "output": [{"type": "message", "role": "assistant", "content": [
                {"type": "output_text", "text": "a"},
                {"type": "text", "text": "b"}
            ]}]
        }));
        let UnaryTurnOutcome::Completed(completed) = outcome else {
            panic!("expected completed");
        };
        assert_eq!(completed.assembled_text, "ab");
    }

    #[test]
    fn clamp_text_bounds_detail_prefix() {
        let long = "x".repeat(300);
        let clamped = clamp_text(&long);
        assert!(clamped.starts_with(&"x".repeat(DETAIL_TEXT_LIMIT)));
        assert!(clamped.contains("300 chars total"));
    }

    #[tokio::test]
    async fn unary_turn_settles_in_one_transaction_and_replays_idempotently() {
        let tools = ToolPaths::from_path().expect("replay db tools");
        let database = ReplayDb::start(tools).await.expect("replay db start");
        let schema = include_str!("../whole-schema-mastra.sql");
        let threads = schema
            .find("CREATE TABLE IF NOT EXISTS public.mastra_threads")
            .expect("threads schema");
        let resources = schema
            .find("CREATE TABLE IF NOT EXISTS public.mastra_resources")
            .expect("resources schema");
        database
            .apply(&schema[threads..resources])
            .await
            .expect("core schema");
        let memory_start = schema
            .find("CREATE TABLE IF NOT EXISTS public.mastra_observational_memory")
            .expect("observational memory schema");
        let fences = schema
            .find("CREATE TABLE IF NOT EXISTS public.mastra_memory_run_fences")
            .expect("fences schema");
        database
            .apply(&schema[memory_start..fences])
            .await
            .expect("memory schema");

        let pool = sqlx::PgPool::connect(&database.url()).await.expect("pool");
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS model_provider_credentials (
                org_id TEXT NOT NULL,
                user_id TEXT NOT NULL,
                provider TEXT NOT NULL,
                type TEXT NOT NULL,
                api_key TEXT NOT NULL,
                base_url TEXT,
                PRIMARY KEY (org_id, user_id, provider)
            )"#,
        )
        .execute(&pool)
        .await
        .expect("credentials schema");
        ensure_admission_schema(&pool)
            .await
            .expect("admission schema");
        ensure_thread(&pool, "unary-thread", "unary-resource")
            .await
            .expect("thread");

        let counter = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let addr = listener.local_addr().expect("addr");
        let app = axum::Router::new()
            .route("/v1/responses", axum::routing::post(mock_provider))
            .with_state(counter.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let base_url = format!("http://{addr}");

        let auth = RequestAuth {
            user_id: "unary-user".to_owned(),
            org_id: "unary-org".to_owned(),
        };
        let pinned = PinnedUnary {
            provider: WireKind::OpenAi,
            api_key: Some("test-key"),
            base_url: Some(&base_url),
        };
        let turn = UnaryTurnRequest {
            auth: &auth,
            agent_id: "code-agent",
            model_id: "gpt-4o-mini",
            instructions: &["be terse"],
            user_text: "turn one",
        };

        let admission = admit_and_claim(&pool, 1).await;
        let permission = begin_effect(
            &pool,
            "unary-resource",
            "unary-thread",
            &admission.admission_id,
            admission.generation,
            "unary-owner",
            60_000,
        )
        .await
        .expect("begin effect turn 1");

        let result = execute_stored_unary_turn(&pool, &permission, &pinned, turn)
            .await
            .expect("turn 1");
        assert!(result.settled, "turn 1 must settle");
        let receipt = result.receipt.expect("turn 1 receipt");
        assert_eq!(receipt.state, AdmissionState::Completed);
        assert!(!receipt.already_settled);

        let messages = list_messages(&pool, "unary-thread", "unary-resource", 0, 10, Order::Desc)
            .await
            .expect("messages");
        assert_eq!(messages.len(), 2, "user + assistant rows");
        assert_eq!(messages[0]["role"].as_str(), Some("assistant"));
        assert_eq!(
            messages[0]["content"]["content"].as_str(),
            Some("stored reply text")
        );

        let stored_admission = read_admission(
            &pool,
            "unary-resource",
            "unary-thread",
            &admission.admission_id,
        )
        .await
        .expect("read admission")
        .expect("admission present");
        let detail = stored_admission.outcome_detail.expect("outcome detail");
        assert_eq!(detail["kind"].as_str(), Some("completed"));
        assert_eq!(detail["responseId"].as_str(), Some("resp_mock"));

        let admission2 = admit_and_claim(&pool, 2).await;
        let permission2 = begin_effect(
            &pool,
            "unary-resource",
            "unary-thread",
            &admission2.admission_id,
            admission2.generation,
            "unary-owner",
            60_000,
        )
        .await
        .expect("begin effect turn 2");
        let turn2 = UnaryTurnRequest {
            auth: &auth,
            agent_id: "code-agent",
            model_id: "gpt-4o-mini",
            instructions: &["be terse"],
            user_text: "turn two",
        };
        let result2 = execute_stored_unary_turn(&pool, &permission2, &pinned, turn2)
            .await
            .expect("turn 2");
        assert!(result2.settled, "turn 2 must settle");
        assert_eq!(
            result2.receipt.expect("turn 2 receipt").state,
            AdmissionState::KnownFailed
        );
        let stored2 = read_admission(
            &pool,
            "unary-resource",
            "unary-thread",
            &admission2.admission_id,
        )
        .await
        .expect("read admission 2")
        .expect("admission 2 present");
        assert_eq!(
            stored2.outcome_detail.expect("detail 2")["kind"].as_str(),
            Some("http_error")
        );

        let admission3 = admit_and_claim(&pool, 3).await;
        let stale = begin_effect(
            &pool,
            "unary-resource",
            "unary-thread",
            &admission3.admission_id,
            admission3.generation + 99,
            "unary-owner",
            60_000,
        )
        .await;
        assert!(matches!(
            stale,
            Err(QueueAdmissionError::StaleGeneration { .. })
        ));
        let stored3 = read_admission(
            &pool,
            "unary-resource",
            "unary-thread",
            &admission3.admission_id,
        )
        .await
        .expect("read admission 3")
        .expect("admission 3 present");
        let permission3 = begin_effect(
            &pool,
            "unary-resource",
            "unary-thread",
            &admission3.admission_id,
            stored3.generation,
            "unary-owner",
            60_000,
        )
        .await
        .expect("begin effect turn 3");
        settle_admission_turn(
            &pool,
            "unary-resource",
            "unary-thread",
            &permission3,
            &SettlementOutcome::KnownFailed {
                detail: json!({"kind": "abandoned_test"}),
            },
            &[],
            None,
        )
        .await
        .expect("settle turn 3");

        let admission4 = admit_and_claim(&pool, 4).await;
        let permission4 = begin_effect(
            &pool,
            "unary-resource",
            "unary-thread",
            &admission4.admission_id,
            admission4.generation,
            "unary-owner",
            60_000,
        )
        .await
        .expect("begin effect turn 4");
        let turn4 = UnaryTurnRequest {
            auth: &auth,
            agent_id: "code-agent",
            model_id: "gpt-4o-mini",
            instructions: &["be terse"],
            user_text: "turn four",
        };
        let result4 = execute_stored_unary_turn(&pool, &permission4, &pinned, turn4)
            .await
            .expect("turn 4");
        assert!(!result4.settled, "unparseable payload must not settle");
        assert_eq!(
            result4.outcome,
            Some(UnaryTurnOutcome::Indeterminate(
                IndeterminateUnary::PayloadUnparseable
            ))
        );
        let stored4 = read_admission(
            &pool,
            "unary-resource",
            "unary-thread",
            &admission4.admission_id,
        )
        .await
        .expect("read admission 4")
        .expect("admission 4 present");
        assert_eq!(stored4.state, AdmissionState::EffectStarted);

        let messages_after =
            list_messages(&pool, "unary-thread", "unary-resource", 0, 10, Order::Desc)
                .await
                .expect("messages after");
        assert_eq!(messages_after.len(), 4, "turn 4 writes no rows");

        let replay_receipt = settle_admission_turn(
            &pool,
            "unary-resource",
            "unary-thread",
            &permission,
            &SettlementOutcome::Completed {
                detail: json!({"kind": "completed", "responseId": "resp_mock", "textPrefix": "stored reply text"}),
            },
            &[],
            None,
        )
        .await
        .expect("replay settlement");
        assert!(replay_receipt.already_settled);
        assert_eq!(replay_receipt.state, AdmissionState::Completed);

        server.abort();
        database.stop().await.expect("db stop");
    }

    async fn mock_provider(
        axum::extract::State(counter): axum::extract::State<Arc<AtomicUsize>>,
    ) -> axum::response::Response {
        let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
        match n {
            2 => (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": {"code": "rate_limited", "message": "slow down"}})),
            )
                .into_response(),
            3 => (
                axum::http::StatusCode::OK,
                axum::body::Body::from("not json{{{"),
            )
                .into_response(),
            _ => (
                axum::http::StatusCode::OK,
                axum::Json(json!({
                    "id": "resp_mock",
                    "status": "completed",
                    "output": [
                        {"type": "message", "role": "assistant", "content": [
                            {"type": "output_text", "text": "stored reply text"}
                        ]}
                    ]
                })),
            )
                .into_response(),
        }
    }
}
