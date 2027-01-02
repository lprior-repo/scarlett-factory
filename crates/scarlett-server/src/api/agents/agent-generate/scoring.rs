use scarlett_runtime::turn::responses_tool_loop;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::super::request_auth::RequestAuth;
use super::super::stored_judge_runtime::{self, CompletedRun, StoredJudgeConfig};
use super::request::{Part, Turn};
use super::{AgentProvider, WireKind};

pub(super) struct Identity<'a> {
    pub agent_id: &'a str,
    pub agent_name: &'a str,
    pub run_id: &'a str,
    pub provider: AgentProvider,
}

pub(super) struct Selection<'a> {
    judges: Option<(&'a StoredJudgeConfig, &'a Map<String, Value>)>,
    return_data: bool,
    thread_scope: Option<(String, String)>,
    trace_id: Option<&'a str>,
    parent_span_id: Option<&'a str>,
    project_id: Option<String>,
}

impl<'a> Selection<'a> {
    pub(super) fn new(
        input: &'a Value,
        config: &'a StoredJudgeConfig,
        thread_scope: Option<(&str, &str)>,
    ) -> Option<Self> {
        let return_data = input["returnScorerData"].as_bool() == Some(true);
        let judges = input["scorers"]
            .as_object()
            .filter(|scorers| {
                !scorers.is_empty() && input["structuredOutput"].is_null()
                    && (config.enabled() || scorers.values().any(|entry| {
                        entry["scorer"].as_str().is_some_and(stored_judge_runtime::builtin::local)
                    }))
            })
            .map(|scorers| (config, scorers));
        if judges.is_none() && !return_data {
            return None;
        }
        Some(Self {
            judges,
            return_data,
            thread_scope: thread_scope
                .map(|(resource, thread)| (resource.to_owned(), thread.to_owned())),
            trace_id: correlation_id(&input["tracingOptions"]["traceId"], 32),
            parent_span_id: correlation_id(&input["tracingOptions"]["parentSpanId"], 16),
            project_id: None,
        })
    }

    pub(super) fn with_project_id(mut self, project_id: String) -> Self {
        self.project_id = Some(project_id);
        self
    }

    pub(super) async fn complete(
        self,
        pool: &PgPool,
        auth: &RequestAuth,
        Identity {
            agent_id,
            agent_name,
            run_id,
            provider,
        }: Identity<'_>,
        turns: &[Turn<'_>],
        instructions: &[&str],
        body: &mut Value,
    ) {
        let can_judge =
            self.judges.is_some() && !run_id.is_empty() && finished_text(provider, body);
        if !self.return_data && !can_judge {
            return;
        }
        let input = scoring_input(turns, instructions, body);
        let output = body["response"]["uiMessages"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let mut skipped = Vec::new();
        if let (Some((config, scorers)), Some(project_id)) = (
            self.judges.filter(|_| can_judge),
            self.project_id.as_deref(),
        ) {
            let run = CompletedRun {
                auth,
                project_id,
                agent_id,
                agent_name,
                run_id,
                thread_scope: self
                    .thread_scope
                    .as_ref()
                    .map(|(resource, thread)| (resource.as_str(), thread.as_str())),
                trace_id: self.trace_id,
                parent_span_id: self.parent_span_id,
                input: &input,
                output,
            };
            skipped = stored_judge_runtime::score_generate_output(pool, config, scorers, &run).await;
        }
        if self.return_data {
            let data = json!({"input": input, "output": output});
            body["scoringData"] = data;
        }
        if !skipped.is_empty() { body["scorerOutcomes"] = Value::Array(skipped); }
    }
}

fn correlation_id(value: &Value, len: usize) -> Option<&str> {
    value.as_str().filter(|id| {
        id.len() == len
            && id.bytes().all(|byte| byte.is_ascii_hexdigit())
            && id.bytes().any(|byte| byte != b'0')
    })
}

fn finished_text(provider: AgentProvider, body: &Value) -> bool {
    if body["finishReason"] != "stop"
        || !body["text"]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty())
    {
        return false;
    }
    let terminal = &body["response"]["body"];
    match provider {
        AgentProvider::Native(WireKind::OpenAi) => {
            terminal["status"] == "completed" && !responses_tool_loop::has_tool_calls(terminal)
        }
        AgentProvider::Native(WireKind::Anthropic) => {
            matches!(
                terminal["stop_reason"].as_str(),
                Some("end_turn" | "stop_sequence")
            )
        }
        AgentProvider::Chat(_) => terminal["choices"][0]["finish_reason"] == "stop",
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::units) struct ScoringInput<'a> {
    input_messages: Vec<Value>,
    remembered_messages: Vec<Remembered<'a>>,
    system_messages: Vec<Value>,
    tagged_system_messages: Map<String, Value>,
}

fn scoring_input<'a>(
    turns: &[Turn<'_>],
    instructions: &[&str],
    body: &'a Value,
) -> ScoringInput<'a> {
    let input: Vec<_> = turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(input_message)
        .collect();
    let remembered: Vec<_> = body["rememberedMessages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(remembered_message)
        .collect();
    let system: Vec<_> = instructions
        .iter()
        .map(|text| json!({"role": "system", "content": text}))
        .chain(
            turns
                .iter()
                .filter(|turn| turn.role == "system")
                .map(|turn| json!({"role": "system", "content": turn.text()})),
        )
        .collect();
    ScoringInput {
        input_messages: input,
        remembered_messages: remembered,
        system_messages: system,
        tagged_system_messages: Map::new(),
    }
}

fn input_message(turn: &Turn<'_>) -> Value {
    let parts: Vec<_> = turn
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) => Some(json!({"type": "text", "text": text})),
            Part::File(file) if file.older_data && file.data.is_empty() => None,
            Part::File(file) => Some(file.message_part(json!({"mimeType": file.mime}))),
        })
        .collect();
    json!({"role": turn.role, "parts": parts})
}

#[derive(Serialize)]
struct Remembered<'a> {
    id: &'a Value,
    role: &'a Value,
    parts: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<&'a Value>,
}

fn remembered_message(message: &Value) -> Remembered<'_> {
    let content = &message["content"];
    Remembered {
        id: &message["id"],
        role: &message["role"],
        parts: &content["parts"],
        metadata: content.get("metadata"),
    }
}
