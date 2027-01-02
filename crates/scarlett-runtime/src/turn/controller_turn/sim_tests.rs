//! Deterministic simulation of the controller turn loop.
//!
//! Each case builds a scripted world (provider rounds, tool behaviour,
//! approval answers, a cancellation instant) from a proptest seed, runs one
//! turn to completion and checks the safety properties the runtime promises
//! whatever the world does: no tool runs that was not allowed, nothing runs
//! after cancellation, the event stream is balanced, the provider is never
//! called beyond the step budget, every request sent to the provider pairs
//! each tool call with exactly one result, and whatever was persisted can be
//! replayed as history by the next turn.

use super::*;
use proptest::prelude::*;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

const CLOCK: &str = "2026-01-01T00:00:00.000Z";

/// What the tool runner does when a tool runs.
fn block_on<F: Future>(turn: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("a current thread runtime")
        .block_on(turn)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolKind {
    /// `echo`: saved permission Default, returns its input.
    Echo,
    /// `ask`: saved permission Ask, so it needs an approval decision.
    Ask,
    /// `secret`: saved permission Deny, must never run.
    Secret,
    /// `boom`: allowed, the runner returns an error.
    Boom,
    /// `soft`: allowed, the runner returns an `isError` result.
    Soft,
    /// `gone`: saved permissions are unavailable, must never run.
    Gone,
    /// `offrole`: allowed by saved permissions but not by the role.
    OffRole,
    /// `pick`: an interactive tool that suspends for the user's answer.
    Pick,
    Deferred,
    Workspace,
}

impl ToolKind {
    fn name(self) -> &'static str {
        match self {
            Self::Echo => "echo",
            Self::Ask => "ask",
            Self::Secret => "secret",
            Self::Boom => "boom",
            Self::Soft => "soft",
            Self::Gone => "gone",
            Self::OffRole => "offrole",
            Self::Pick => "pick",
            Self::Deferred => "deferred",
            Self::Workspace => "workspace_probe",
        }
    }

    fn permission(name: &str) -> ToolPermission {
        match name {
            "echo" | "boom" | "soft" | "offrole" | "pick" => ToolPermission::Default,
            "deferred" => ToolPermission::Allow,
            "ask" => ToolPermission::Ask,
            "secret" => ToolPermission::Deny,
            "gone" => ToolPermission::Unavailable,
            _ => ToolPermission::Default,
        }
    }
}

#[derive(Clone, Debug)]
struct SimCall {
    id: String,
    tool: ToolKind,
    /// Raw argument text; `None` streams arguments that are not JSON.
    args: Option<String>,
    /// How many deltas the arguments are split into.
    pieces: usize,
}

#[derive(Clone, Debug)]
enum Round {
    Text {
        text: String,
        pieces: usize,
    },
    Calls {
        text: String,
        calls: Vec<SimCall>,
    },
    Status(u16),
    ConnectError,
    /// The stream yields `after` chunks of text, then an error.
    StreamError {
        after: usize,
    },
    Empty,
    Refusal,
    /// A usage-only tail chunk, then text.
    UsageThenText,
    /// A usage report followed by another round's chunks.
    Usage(Value, Box<Round>),
    /// `chunks` text chunks of `size` bytes each.
    Bulk {
        chunks: usize,
        size: usize,
    },
    /// The user cancels while the request is opening; the provider reports
    /// the cancellation as its error.
    UserCancel,
    /// An HTTP error status with this JSON body.
    StatusBody(u16, Value),
}

#[derive(Clone, Copy, Debug)]
enum Answer {
    Approve,
    Deny,
    Detach,
    Fail,
}

#[derive(Clone, Debug)]
struct Scenario {
    rounds: Vec<Round>,
    answers: Vec<Answer>,
    /// Cancel once this many events have been emitted.
    cancel_at_event: Option<usize>,
    /// Cancel while the n-th tool run is executing.
    cancel_in_tool: Option<usize>,
    max_steps: usize,
    yolo: bool,
    role_limited: bool,
    /// The approval gate checkpoints durably, and a detach or a lost worker
    /// leaves a checkpoint that a second process resumes.
    durable: bool,
    /// The answer the resumed process brings, if it resumes at all.
    resume: Option<Answer>,
    /// Follow-up messages the user sends while the turn runs.
    follow_ups: usize,
}

#[derive(Default)]
struct Log {
    provider_calls: usize,
    requests: Vec<Value>,
    runs: Vec<(String, String, bool)>,
    approvals: Vec<(String, ApprovalDecision)>,
    events: Vec<Value>,
    saves: Vec<Vec<Value>>,
    cancelled_at_run: Vec<bool>,
    /// The call id of the latest `tool_start`, which the next run belongs to.
    current_call: String,
    /// Event index where each process's leg of the turn starts.
    legs: Vec<usize>,
    /// The latest durable checkpoint: its call id, state and wait kind.
    checkpoint: Option<(String, Value, Value)>,
    /// Whether an effect began after the latest checkpoint. The durable
    /// store resumes only a wait whose effect has not begun, which is what
    /// keeps an effect from running twice across processes.
    effect_begun: bool,
    /// The durable request budget of the logical turn.
    budget: Option<RequestBudget>,
}

type Shared = Arc<Mutex<Log>>;

struct SimProvider {
    rounds: Vec<Round>,
    log: Shared,
}

fn text_chunk(text: &str) -> Value {
    json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]})
}

fn split(text: &str, pieces: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return vec![String::new()];
    }
    let pieces = pieces.clamp(1, chars.len());
    let size = chars.len().div_ceil(pieces);
    chars.chunks(size).map(|c| c.iter().collect()).collect()
}

fn round_chunks(round: &Round) -> Vec<Result<Value, FactoryError>> {
    let finish = |reason: &str| json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]});
    match round {
        Round::Text { text, pieces } => {
            let mut chunks: Vec<_> = split(text, *pieces)
                .iter()
                .map(|piece| Ok(text_chunk(piece)))
                .collect();
            chunks.push(Ok(finish("stop")));
            chunks
        }
        Round::Calls { text, calls } => {
            let mut chunks = Vec::new();
            if !text.is_empty() {
                chunks.push(Ok(text_chunk(text)));
            }
            for (index, call) in calls.iter().enumerate() {
                let args = call.args.clone().unwrap_or_else(|| "{not json".to_owned());
                let parts = split(&args, call.pieces);
                for (n, piece) in parts.iter().enumerate() {
                    let mut delta = json!({"index": index, "function": {"arguments": piece}});
                    if n == 0 {
                        delta["id"] = json!(call.id);
                        delta["type"] = json!("function");
                        delta["function"]["name"] = json!(call.tool.name());
                    }
                    chunks.push(Ok(json!({"choices":[{"index":0,
                        "delta":{"tool_calls":[delta]},"finish_reason":null}]})));
                }
            }
            chunks.push(Ok(finish("tool_calls")));
            chunks
        }
        Round::StreamError { after } => {
            let mut chunks: Vec<_> = (0..*after).map(|_| Ok(text_chunk("x"))).collect();
            chunks.push(Err(FactoryError::new("connection reset mid-stream")));
            chunks
        }
        Round::Empty => vec![Ok(finish("stop"))],
        Round::Refusal => vec![Ok(json!({"choices":[{"index":0,
            "delta":{"refusal":"no"},"finish_reason":null}]}))],
        Round::UsageThenText => vec![
            Ok(
                json!({"choices":[{"index":0,"delta":{},"finish_reason":null}],
                "usage":{"prompt_tokens":3,"completion_tokens":1}}),
            ),
            Ok(text_chunk("after usage")),
            Ok(json!({"choices":[],"usage":{"total_tokens":4}})),
        ],
        Round::Usage(usage, round) => {
            let mut chunks = vec![Ok(json!({"choices":[],"usage":usage}))];
            chunks.extend(round_chunks(round));
            chunks
        }
        Round::Bulk { chunks, size } => {
            let piece = "x".repeat(*size);
            let mut out: Vec<_> = (0..*chunks).map(|_| Ok(text_chunk(&piece))).collect();
            out.push(Ok(finish("stop")));
            out
        }
        Round::Status(_) | Round::StatusBody(..) | Round::ConnectError | Round::UserCancel => {
            Vec::new()
        }
    }
}

impl AsyncChatProvider for SimProvider {
    fn stream<'a>(
        &'a self,
        body: &'a Value,
        cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>> {
        Box::pin(async move {
            let index = {
                let mut log = self.log.lock().expect("log");
                log.provider_calls += 1;
                log.requests.push(body.clone());
                log.provider_calls - 1
            };
            // Past the script, the model just answers with text.
            let round = self.rounds.get(index).cloned().unwrap_or(Round::Text {
                text: "fallback".to_owned(),
                pieces: 1,
            });
            match round {
                Round::Status(status) => Ok(AsyncChatReply::Status {
                    status,
                    url: "http://provider.test/v1/chat/completions".to_owned(),
                    headers: BTreeMap::new(),
                    body: json!({"error":{"message":"scripted","code":"x"}}).to_string(),
                }),
                Round::ConnectError => Err(FactoryError::new("transport: connection refused")),
                Round::StatusBody(status, body) => Ok(AsyncChatReply::Status {
                    status,
                    url: "http://provider.test/v1/chat/completions".to_owned(),
                    headers: BTreeMap::from([("retry-after".to_owned(), "3".to_owned())]),
                    body: body.to_string(),
                }),
                Round::UserCancel => {
                    cancel.store(true, Ordering::Relaxed);
                    Err(FactoryError::new("chat stream cancelled"))
                }
                other => Ok(AsyncChatReply::Stream(Box::pin(futures::stream::iter(
                    round_chunks(&other),
                )))),
            }
        })
    }
}

struct SimIds(usize);

impl IdSource for SimIds {
    fn next_id(&mut self) -> String {
        self.0 += 1;
        format!("sim-{}", self.0)
    }
}

struct SimClock;

impl Clock for SimClock {
    fn now(&self) -> String {
        CLOCK.to_owned()
    }
}

struct SimTools {
    log: Shared,
    cancel: CancelFlag,
    cancel_in_tool: Option<usize>,
    failed_repair: Option<FailedRepairEvidence>,
    /// From this permission check on (1-based), every tool is denied, as
    /// when the user revokes a permission while a call waits.
    deny_from_check: Option<usize>,
    permission_checks: usize,
}

impl AsyncToolRunner for SimTools {
    fn tool_permission<'a>(&'a mut self, name: &'a str) -> TurnFuture<'a, ToolPermission> {
        Box::pin(async move {
            self.permission_checks += 1;
            if self
                .deny_from_check
                .is_some_and(|from| self.permission_checks >= from)
            {
                return ToolPermission::Deny;
            }
            ToolKind::permission(name)
        })
    }

    fn execute_in_round<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
        remaining_rounds: usize,
    ) -> TurnFuture<'a, Result<InteractiveTool, FactoryError>> {
        Box::pin(async move {
            if name == "deferred" {
                Ok(InteractiveTool::Suspend(json!({"question":"which?"})))
            } else {
                self.run_in_round(name, args, remaining_rounds).await.map(InteractiveTool::Result)
            }
        })
    }

    fn execute_with_context<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
        remaining_rounds: usize,
        context: ToolInvocationContext<'a>,
    ) -> TurnFuture<'a, Result<InteractiveTool, FactoryError>> {
        if name == "workspace_probe" {
            return Box::pin(async move { Ok(InteractiveTool::Result(json!({"workspace":context.workspace}))) });
        }
        self.execute_in_round(name, args, remaining_rounds)
    }

    fn take_failed_repair(&mut self) -> Option<FailedRepairEvidence> {
        self.failed_repair.take()
    }

    fn interactive<'a>(
        &'a mut self,
        name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Option<InteractiveTool>> {
        Box::pin(async move {
            (name == "pick").then(|| InteractiveTool::Suspend(json!({"question": "which?"})))
        })
    }

    fn resume_interactive<'a>(
        &'a mut self,
        name: &'a str,
        _payload: Value,
        answer: Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        Box::pin(async move {
            self.record_run(name);
            Ok(json!({"picked": answer}))
        })
    }

    fn run<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        Box::pin(async move {
            let ordinal = self.record_run(name);
            if self.cancel_in_tool == Some(ordinal) {
                self.cancel.store(true, Ordering::Relaxed);
            }
            match name {
                "pick" => Err(FactoryError::new("interactive tool ran as a plain tool")),
                "boom" => Err(FactoryError::new("tool crashed")),
                "soft" => Ok(json!({"isError": true, "content": "soft failure"})),
                _ => Ok(json!({"ok": true, "args": args})),
            }
        })
    }
}

impl SimTools {
    fn record_run(&mut self, name: &str) -> usize {
        let mut log = self.log.lock().expect("log");
        let call_id = log.current_call.clone();
        log.cancelled_at_run
            .push(self.cancel.load(Ordering::Relaxed));
        log.runs.push((call_id, name.to_owned(), false));
        log.runs.len()
    }
}

struct SimApproval {
    answers: Vec<Answer>,
    next: usize,
    log: Shared,
    durable: bool,
}

impl SimApproval {
    fn next_answer(&mut self) -> Answer {
        let answer = self
            .answers
            .get(self.next)
            .copied()
            .unwrap_or(Answer::Approve);
        self.next += 1;
        answer
    }
}

impl AsyncApprovalGate for SimApproval {
    fn durable(&self) -> bool {
        self.durable
    }

    fn checkpoint<'a>(
        &'a mut self,
        call: &'a str,
        _name: &'a str,
        _args: &'a Value,
        kind: WaitKind,
        state: TurnCheckpoint,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            // Round-trip through JSON, as a durable store would.
            let state = serde_json::to_value(&state)
                .map_err(|error| FactoryError::new(error.to_string()))?;
            let kind = serde_json::to_value(&kind)
                .map_err(|error| FactoryError::new(error.to_string()))?;
            let mut log = self.log.lock().expect("log");
            log.checkpoint = Some((call.to_owned(), state, kind));
            log.effect_begun = false;
            Ok(())
        })
    }

    fn begin_effect(&mut self) -> TurnFuture<'_, Result<(), FactoryError>> {
        Box::pin(async move {
            self.log.lock().expect("log").effect_begun = true;
            Ok(())
        })
    }

    fn arm_interactive(&mut self, _call: &str, _name: &str) -> Result<String, FactoryError> {
        Ok("sim-run".to_owned())
    }

    fn await_interactive<'a>(
        &'a mut self,
        _call: &'a str,
    ) -> TurnFuture<'a, Result<Option<Value>, FactoryError>> {
        Box::pin(async move {
            match self.next_answer() {
                Answer::Approve => Ok(Some(json!("first choice"))),
                // The live gate answers None only once the turn is cancelled.
                Answer::Deny => Ok(Some(json!("second choice"))),
                Answer::Detach | Answer::Fail => Err(FactoryError::new("worker lost")),
            }
        })
    }

    fn arm<'a>(
        &'a mut self,
        _call_id: &'a str,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn decide<'a>(
        &'a mut self,
        call_id: &'a str,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
        Box::pin(async move {
            let answer = self.next_answer();
            let decision = match answer {
                Answer::Approve => ApprovalDecision::Approved,
                Answer::Deny => ApprovalDecision::Denied {
                    reason: "no thanks".to_owned(),
                },
                Answer::Detach => ApprovalDecision::Detached,
                Answer::Fail => return Err(FactoryError::new("approval store down")),
            };
            self.log
                .lock()
                .expect("log")
                .approvals
                .push((call_id.to_owned(), decision.clone()));
            Ok(decision)
        })
    }
}

/// Thread history: one earlier exchange, and follow-up messages the user
/// sends while the turn runs.
struct SimHistory {
    follow_ups: Mutex<usize>,
}

impl ThreadHistory for SimHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
        Ok(Vec::new())
    }

    fn take_pending_user_messages(&self) -> Result<Vec<(String, Value)>, FactoryError> {
        let mut left = self.follow_ups.lock().expect("follow ups");
        if *left == 0 {
            return Ok(Vec::new());
        }
        *left -= 1;
        Ok(vec![(
            "one more thing".to_owned(),
            json!({"kind": "follow-up"}),
        )])
    }
}

struct SimSink {
    log: Shared,
}

impl AsyncRowSink for SimSink {
    fn save<'a>(&'a mut self, rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            self.log.lock().expect("log").saves.push(rows.to_vec());
            Ok(())
        })
    }

    fn reserve_request<'a>(
        &'a mut self,
        _: &'a str,
        current: RequestBudget,
        tokens: usize,
    ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>> {
        // Like the Postgres sink, the budget is durable per logical turn: the
        // opening figure counts only for the first reservation.
        Box::pin(async move {
            let mut log = self.log.lock().expect("log");
            let stored = *log.budget.get_or_insert(current);
            let next = stored.after_request(tokens);
            if let Some(next) = next {
                log.budget = Some(next);
            }
            Ok(next)
        })
    }
}

struct SimEvents {
    log: Shared,
    cancel: CancelFlag,
    cancel_at: Option<usize>,
}

impl AsyncEventSink for SimEvents {
    fn emit<'a>(&'a mut self, event: Value) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            let count = {
                let mut log = self.log.lock().expect("log");
                if event["type"] == "tool_start" {
                    log.current_call = event["toolCallId"].as_str().unwrap_or_default().to_owned();
                }
                log.events.push(event);
                log.events.len()
            };
            if self.cancel_at == Some(count) {
                self.cancel.store(true, Ordering::Relaxed);
            }
            Ok(())
        })
    }
}

fn tool_specs() -> Vec<Value> {
    ["echo", "ask", "secret", "boom", "soft", "gone", "offrole"]
        .iter()
        .map(|name| {
            json!({"type":"function","function":{"name":name,"description":name,
                "parameters":{"type":"object"}}})
        })
        .collect()
}

struct Outcome {
    result: Result<TurnCompletion, FactoryError>,
    log: Log,
}

fn run_scenario(scenario: &Scenario) -> Outcome {
    let log: Shared = Arc::default();
    let provider = SimProvider {
        rounds: scenario.rounds.clone(),
        log: Arc::clone(&log),
    };
    let config = TurnConfig {
        model: "sim-model".to_owned(),
        provider: "sim".to_owned(),
        instructions: "be careful".to_owned(),
        logical_turn_id: "sim-turn".to_owned(),
        thread_id: "sim-thread".to_owned(),
        resource_id: "sim-resource".to_owned(),
        tools: tool_specs(),
        max_steps: scenario.max_steps,
        yolo: scenario.yolo,
    };
    let allowed: BTreeSet<String> = ["echo", "ask", "secret", "boom", "soft", "gone", "pick"]
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let history = SimHistory {
        follow_ups: Mutex::new(scenario.follow_ups),
    };
    let mut ids = SimIds(0);
    let mut approval = SimApproval {
        answers: scenario.answers.clone(),
        next: 0,
        log: Arc::clone(&log),
        durable: scenario.durable,
    };
    let mut sink = SimSink {
        log: Arc::clone(&log),
    };
    // First process.
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let mut tools = SimTools {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_in_tool: scenario.cancel_in_tool,
        failed_repair: None,
        deny_from_check: None,
        permission_checks: 0,
    };
    let mut events = SimEvents {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_at: scenario.cancel_at_event,
    };
    log.lock().expect("log").legs.push(0);
    let deps = AsyncTurnDeps {
        provider: &provider,
        ids: &mut ids,
        clock: &SimClock,
        tools: &mut tools,
        approval: &mut approval,
        cancel,
        history: &history,
        sink: &mut sink,
    };
    let mut result = if scenario.role_limited {
        block_on(send_role_async_streaming(
            &config,
            "do the work",
            &allowed,
            deps,
            &mut events,
        ))
    } else {
        block_on(send_async_streaming(
            &config,
            "do the work",
            deps,
            &mut events,
        ))
    };
    drop(tools);
    drop(events);
    // A second process resumes a parked or lost turn from its checkpoint.
    let parked = match &result {
        Ok(completion) => completion.terminal == TurnTerminalReason::Detached,
        Err(_) => true,
    };
    let checkpoint = {
        let mut log = log.lock().expect("log");
        let checkpoint = log.checkpoint.take();
        checkpoint.filter(|_| !log.effect_begun)
    };
    if let (true, true, Some(answer), Some((call, state, kind))) =
        (scenario.durable, parked, scenario.resume, checkpoint)
    {
        let state: TurnCheckpoint = serde_json::from_value(state).expect("checkpoint decodes");
        let kind: WaitKind = serde_json::from_value(kind).expect("wait kind decodes");
        let answer = match (&kind, answer) {
            (WaitKind::Interactive(_) | WaitKind::InteractiveSchema { .. }, _) => WaitAnswer::Interactive(json!("resumed choice")),
            (WaitKind::Approval, Answer::Approve) => WaitAnswer::Approved,
            (WaitKind::Approval, Answer::Detach) => WaitAnswer::AlwaysApproved,
            (WaitKind::Approval, _) => WaitAnswer::Denied("declined later".to_owned()),
        };
        {
            let mut log = log.lock().expect("log");
            if matches!(answer, WaitAnswer::Approved | WaitAnswer::AlwaysApproved) {
                log.approvals.push((call, ApprovalDecision::Approved));
            }
            let start = log.events.len();
            log.legs.push(start);
            log.checkpoint = None;
        }
        let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
        let mut tools = SimTools {
            log: Arc::clone(&log),
            cancel: Arc::clone(&cancel),
            cancel_in_tool: None,
            failed_repair: None,
            deny_from_check: None,
            permission_checks: 0,
        };
        let mut events = SimEvents {
            log: Arc::clone(&log),
            cancel: Arc::clone(&cancel),
            cancel_at: None,
        };
        let deps = AsyncTurnDeps {
            provider: &provider,
            ids: &mut ids,
            clock: &SimClock,
            tools: &mut tools,
            approval: &mut approval,
            cancel,
            history: &history,
            sink: &mut sink,
        };
        result = block_on(resume_async_streaming(
            state,
            kind,
            answer,
            deps,
            &mut events,
        ));
    }
    drop(provider);
    drop(approval);
    drop(sink);
    let log = Arc::try_unwrap(log)
        .ok()
        .expect("all handles dropped")
        .into_inner()
        .expect("log");
    Outcome { result, log }
}

/// Checks every property; returns a description of the first violation.
fn check(scenario: &Scenario, outcome: &Outcome) -> Result<(), String> {
    let log = &outcome.log;
    // 1. The provider is never called beyond the step budget.
    if log.provider_calls > scenario.max_steps {
        return Err(format!(
            "provider called {} times with max_steps {}",
            log.provider_calls, scenario.max_steps
        ));
    }
    // 2. Nothing runs once cancellation was requested.
    if let Some(index) = log.cancelled_at_run.iter().position(|cancelled| *cancelled) {
        return Err(format!("tool run {index} started after cancellation"));
    }
    // 3. Blocked tools never run, Ask tools run only after approval, each
    //    call id runs at most once.
    let mut seen = BTreeSet::new();
    for (call, name, _) in &log.runs {
        if matches!(name.as_str(), "secret" | "gone") {
            return Err(format!("blocked tool {name} ran"));
        }
        if scenario.role_limited && name == "offrole" {
            return Err("tool outside the role ran".to_owned());
        }
        if name == "ask"
            && !log
                .approvals
                .iter()
                .any(|(id, decision)| id == call && *decision == ApprovalDecision::Approved)
        {
            return Err(format!("ask tool {call} ran without approval"));
        }
        if !seen.insert(call.clone()) {
            return Err(format!("call {call} ran twice"));
        }
    }
    // 4. The event stream of each process is balanced: a message ends only
    //    once and only after it started, and agent_end comes last, exactly
    //    once, when the last leg succeeds.
    let mut bounds = log.legs.clone();
    bounds.push(log.events.len());
    for (leg, window) in bounds.windows(2).enumerate() {
        let last = leg + 2 == bounds.len();
        check_events(
            &log.events[window[0]..window[1]],
            last.then_some(&outcome.result),
        )
        .map_err(|error| format!("leg {leg}: {error}"))?;
    }
    // 5. Every request pairs each tool call with exactly one tool result,
    //    and no tool call id repeats inside one request.
    for (number, request) in log.requests.iter().enumerate() {
        let messages = request["messages"].as_array().cloned().unwrap_or_default();
        check_pairing(&messages).map_err(|error| format!("request {number}: {error}"))?;
    }
    // 6. A finished turn persisted its rows, and the rows it returned are the
    //    rows it saved.
    if let Ok(completion) = &outcome.result {
        let Some(saved) = log.saves.last() else {
            return Err("successful turn saved no rows".to_owned());
        };
        if *saved != completion.rows {
            return Err("returned rows differ from the saved rows".to_owned());
        }
    } else if log.saves.is_empty() {
        return Err("failed turn saved no rows".to_owned());
    }
    // 7. Whatever was saved replays as history for the next turn, and the
    //    replayed history is itself well paired.
    if let Some(saved) = log.saves.last() {
        let chat = crate::turn::thread_history::chat_history(saved)
            .map_err(|error| format!("saved rows do not replay: {error}"))?;
        check_pairing(&chat).map_err(|error| format!("replayed history: {error}"))?;
    }
    Ok(())
}

fn check_events(
    events: &[Value],
    result: Option<&Result<TurnCompletion, FactoryError>>,
) -> Result<(), String> {
    let mut open = BTreeSet::new();
    let mut ended = BTreeSet::new();
    let mut agent_ends = 0usize;
    for (index, event) in events.iter().enumerate() {
        match event["type"].as_str() {
            Some("message_start") => {
                let id = event["message"]["id"].as_str().unwrap_or_default();
                if !open.insert(id.to_owned()) {
                    return Err(format!("message {id} started twice"));
                }
            }
            Some("message_end") => {
                let id = event["id"].as_str().unwrap_or_default();
                if !open.remove(id) {
                    return Err(format!("message {id} ended without being open"));
                }
                if !ended.insert(id.to_owned()) {
                    return Err(format!("message {id} ended twice"));
                }
            }
            Some("agent_end") => {
                agent_ends += 1;
                if index + 1 != events.len() {
                    return Err("agent_end is not the last event".to_owned());
                }
            }
            _ => {}
        }
    }
    if let Some(Ok(completion)) = result {
        if agent_ends != 1 {
            return Err(format!("{agent_ends} agent_end events on success"));
        }
        // A detached turn is parked for a durable resume, which reopens its
        // live message, so only that ending may leave one open.
        if !open.is_empty() && completion.terminal != TurnTerminalReason::Detached {
            return Err(format!("messages left open on success: {open:?}"));
        }
    }
    Ok(())
}

fn check_pairing(messages: &[Value]) -> Result<(), String> {
    let mut pending: Vec<String> = Vec::new();
    let mut ids = BTreeSet::new();
    for message in messages {
        let role = message["role"].as_str();
        if role != Some("tool") && !pending.is_empty() {
            return Err(format!("calls {pending:?} have no results"));
        }
        match role {
            Some("assistant") => {
                for call in message["tool_calls"].as_array().into_iter().flatten() {
                    let id = call["id"].as_str().unwrap_or_default().to_owned();
                    if !ids.insert(id.clone()) {
                        return Err(format!("call id {id} repeats"));
                    }
                    pending.push(id);
                }
            }
            Some("tool") => {
                let id = message["tool_call_id"].as_str().unwrap_or_default();
                let Some(position) = pending.iter().position(|p| p == id) else {
                    return Err(format!("result {id} has no call"));
                };
                pending.remove(position);
            }
            _ => {}
        }
    }
    if pending.is_empty() {
        Ok(())
    } else {
        Err(format!("calls {pending:?} have no results"))
    }
}

fn tool_kind() -> impl Strategy<Value = ToolKind> {
    prop_oneof![
        4 => Just(ToolKind::Echo),
        3 => Just(ToolKind::Ask),
        1 => Just(ToolKind::Secret),
        1 => Just(ToolKind::Boom),
        1 => Just(ToolKind::Soft),
        1 => Just(ToolKind::Gone),
        1 => Just(ToolKind::OffRole),
        2 => Just(ToolKind::Pick),
    ]
}

fn sim_call() -> impl Strategy<Value = SimCall> {
    (0u8..12, tool_kind(), 1usize..4, prop::bool::weighted(0.05)).prop_map(
        |(id, tool, pieces, broken)| SimCall {
            id: format!("call-{id}"),
            tool,
            args: (!broken).then(|| json!({"call": format!("call-{id}"), "n": id}).to_string()),
            pieces,
        },
    )
}

fn round() -> impl Strategy<Value = Round> {
    prop_oneof![
        3 => ("[a-z ]{1,24}", 1usize..5).prop_map(|(text, pieces)| Round::Text { text, pieces }),
        8 => ("[a-z ]{0,8}", prop::collection::vec(sim_call(), 1..4))
            .prop_map(|(text, calls)| Round::Calls { text, calls }),
        1 => prop_oneof![Just(400u16), Just(429u16), Just(500u16), Just(503u16)]
            .prop_map(Round::Status),
        1 => Just(Round::ConnectError),
        1 => (0usize..3).prop_map(|after| Round::StreamError { after }),
        1 => Just(Round::Empty),
        1 => Just(Round::Refusal),
        1 => Just(Round::UsageThenText),
    ]
}

fn answer() -> impl Strategy<Value = Answer> {
    prop_oneof![
        6 => Just(Answer::Approve),
        3 => Just(Answer::Deny),
        1 => Just(Answer::Detach),
        1 => Just(Answer::Fail),
    ]
}

/// Call ids are unique across the whole turn, as real providers make them.
fn unique_ids(mut rounds: Vec<Round>) -> Vec<Round> {
    let mut next = 0usize;
    for round in &mut rounds {
        if let Round::Calls { calls, .. } = round {
            for call in calls {
                next += 1;
                call.id = format!("call-{next}");
                if let Some(args) = &mut call.args {
                    *args = json!({"call": call.id, "n": next}).to_string();
                }
            }
        }
    }
    rounds
}

fn scenario(unique: bool) -> impl Strategy<Value = Scenario> {
    (
        prop::collection::vec(round(), 1..7),
        prop::collection::vec(answer(), 0..8),
        prop::option::weighted(0.3, 1usize..60),
        prop::option::weighted(0.15, 1usize..6),
        0usize..7,
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        prop::option::weighted(0.8, answer()),
        prop_oneof![6 => Just(0usize), 1 => 1usize..3],
    )
        .prop_map(
            move |(
                rounds,
                answers,
                cancel_at_event,
                cancel_in_tool,
                max_steps,
                yolo,
                role,
                durable,
                resume,
                follow_ups,
            )| {
                Scenario {
                    rounds: if unique { unique_ids(rounds) } else { rounds },
                    answers,
                    cancel_at_event,
                    cancel_in_tool,
                    max_steps,
                    yolo,
                    role_limited: role,
                    durable,
                    resume,
                    follow_ups,
                }
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: std::env::var("SCARLETT_SIM_CASES")
            .ok()
            .and_then(|cases| cases.parse().ok())
            .unwrap_or(2048)
            .max(1_000),
        .. ProptestConfig::default()
    })]

    #[test]
    fn controller_turn_keeps_its_safety_properties(scenario in scenario(true)) {
        let outcome = run_scenario(&scenario);
        if let Err(violation) = check(&scenario, &outcome) {
            return Err(TestCaseError::fail(format!(
                "{violation}\nresult: {:?}\nevents: {:#?}\nrequests: {:#?}",
                outcome.result.as_ref().map(|c| &c.terminal),
                outcome.log.events.iter().map(|e| e["type"].clone()).collect::<Vec<_>>(),
                outcome.log.requests,
            )));
        }
    }

    /// Some OpenAI-compatible servers reuse tool call ids. The turn must
    /// still never run one id twice or send a provider a history it rejects.
    #[test]
    fn controller_turn_survives_repeated_tool_call_ids(scenario in scenario(false)) {
        let outcome = run_scenario(&scenario);
        if let Err(violation) = check(&scenario, &outcome) {
            return Err(TestCaseError::fail(format!(
                "{violation}\nresult: {:?}\nrounds: {:#?}",
                outcome.result.as_ref().map(|c| &c.terminal),
                scenario.rounds,
            )));
        }
    }
}

/// Guards against a vacuous simulation: a fixed sample must reach every
/// ending, resume across processes, and run, deny and approve tools.
#[test]
fn simulation_reaches_every_ending() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::{Config, TestRng, TestRunner};
    let mut runner = TestRunner::new_with_rng(
        Config::default(),
        TestRng::deterministic_rng(Config::default().rng_algorithm),
    );
    let strategy = scenario(true);
    let mut endings = BTreeSet::new();
    let (mut resumed, mut ran, mut denied, mut cancelled) = (false, false, false, false);
    for _ in 0..4000 {
        let scenario = strategy.new_tree(&mut runner).expect("scenario").current();
        let outcome = run_scenario(&scenario);
        check(&scenario, &outcome).expect("sampled scenario keeps the properties");
        endings.insert(match &outcome.result {
            Ok(completion) => format!("{:?}", completion.terminal)
                .chars()
                .take(12)
                .collect(),
            Err(_) => "error".to_owned(),
        });
        resumed |= outcome.log.legs.len() > 1;
        ran |= !outcome.log.runs.is_empty();
        denied |= outcome
            .log
            .events
            .iter()
            .any(|event| event["denied"] == true);
        cancelled |= matches!(&outcome.result, Ok(c) if c.terminal == TurnTerminalReason::Aborted);
    }
    for ending in [
        "Complete",
        "BudgetExhaus",
        "Aborted",
        "ProviderErro",
        "Detached",
        "error",
    ] {
        assert!(
            endings.contains(ending),
            "no sample ended {ending}: {endings:?}"
        );
    }
    assert!(resumed && ran && denied && cancelled);
}

fn plain(rounds: Vec<Round>, max_steps: usize, yolo: bool) -> Scenario {
    Scenario {
        rounds,
        answers: Vec::new(),
        cancel_at_event: None,
        cancel_in_tool: None,
        max_steps,
        yolo,
        role_limited: false,
        durable: false,
        resume: None,
        follow_ups: 0,
    }
}

fn echo_call(id: &str) -> SimCall {
    SimCall {
        id: id.to_owned(),
        tool: ToolKind::Echo,
        args: Some(json!({"call": id}).to_string()),
        pieces: 1,
    }
}

/// Regression: a yolo step keeps its message open and live, and a provider
/// failure on the next round ended that message twice.
#[test]
fn yolo_step_then_provider_failure_ends_its_message_once() {
    let scenario = plain(
        vec![
            Round::Calls {
                text: String::new(),
                calls: vec![echo_call("call-1")],
            },
            Round::ConnectError,
        ],
        2,
        true,
    );
    let outcome = run_scenario(&scenario);
    assert!(outcome.result.is_err());
    let ends = outcome
        .log
        .events
        .iter()
        .filter(|event| event["type"] == "message_end")
        .filter_map(|event| event["id"].as_str())
        .collect::<Vec<_>>();
    let unique: BTreeSet<_> = ends.iter().collect();
    assert_eq!(ends.len(), unique.len(), "message ended twice: {ends:?}");
    check(&scenario, &outcome).expect("properties hold");
}

/// Regression: servers that number calls per response reuse `call_0`. Each
/// call must run once under its own id, and the next request must not pair
/// two results with one id.
#[test]
fn repeated_call_ids_run_once_each_under_unique_ids() {
    let scenario = plain(
        vec![
            Round::Calls {
                text: String::new(),
                calls: vec![echo_call("call_0"), echo_call("call_0")],
            },
            Round::Calls {
                text: String::new(),
                calls: vec![echo_call("call_0")],
            },
            Round::Text {
                text: "done".to_owned(),
                pieces: 1,
            },
        ],
        4,
        true,
    );
    let outcome = run_scenario(&scenario);
    let completion = outcome.result.as_ref().expect("turn completes");
    assert_eq!(completion.terminal, TurnTerminalReason::Complete);
    let ran: Vec<_> = outcome
        .log
        .runs
        .iter()
        .map(|(id, _, _)| id.as_str())
        .collect();
    assert_eq!(ran, ["call_0", "call_0~2", "call_0~3"]);
    check(&scenario, &outcome).expect("properties hold");
}

/// The streamed response is capped at exactly 4 MiB: a reply of that size
/// completes, one byte more fails the turn instead of growing without bound.
#[test]
fn streamed_response_is_capped_at_four_mebibytes() {
    let limit = 4 * 1024 * 1024;
    let at_limit = plain(
        vec![Round::Bulk {
            chunks: 4,
            size: limit / 4,
        }],
        1,
        false,
    );
    let outcome = run_scenario(&at_limit);
    assert_eq!(
        outcome.result.as_ref().map(|c| &c.terminal),
        Ok(&TurnTerminalReason::Complete)
    );
    let over = plain(
        vec![Round::Bulk {
            chunks: 1,
            size: limit + 1,
        }],
        1,
        false,
    );
    let outcome = run_scenario(&over);
    check(&over, &outcome).expect("properties hold");
    let error = outcome
        .result
        .expect_err("an oversized reply fails the turn");
    assert!(error.0.contains("controller response exceeds"), "{error:?}");
}

/// A gate that keeps every default of `AsyncApprovalGate` and approves.
struct DefaultGate;

impl AsyncApprovalGate for DefaultGate {
    fn arm<'a>(
        &'a mut self,
        _call_id: &'a str,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn decide<'a>(
        &'a mut self,
        _call_id: &'a str,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
        Box::pin(async { Ok(ApprovalDecision::Approved) })
    }
}

/// A durable gate that records each checkpoint's rows and detaches.
#[derive(Default)]
struct RecordingGate {
    checkpoint_rows: Vec<Vec<Value>>,
    states: Vec<(TurnCheckpoint, WaitKind)>,
}

impl AsyncApprovalGate for RecordingGate {
    fn durable(&self) -> bool {
        true
    }

    fn checkpoint<'a>(
        &'a mut self,
        _call: &'a str,
        _name: &'a str,
        _args: &'a Value,
        kind: WaitKind,
        state: TurnCheckpoint,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            self.checkpoint_rows.push(state.rows().to_vec());
            self.states.push((state, kind));
            Ok(())
        })
    }

    fn arm<'a>(
        &'a mut self,
        _call_id: &'a str,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn decide<'a>(
        &'a mut self,
        _call_id: &'a str,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
        Box::pin(async { Ok(ApprovalDecision::Detached) })
    }
}

enum Entry<'s> {
    Plain,
    Signal(InitialSignal<'s>),
    Role(&'s BTreeSet<String>),
}

struct Quick {
    result: Result<TurnCompletion, FactoryError>,
    log: Log,
}

/// Cancels at the first event of one type.
struct TypedCancel {
    log: Shared,
    cancel: CancelFlag,
    on: Option<&'static str>,
}

impl AsyncEventSink for TypedCancel {
    fn emit<'a>(&'a mut self, event: Value) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            if self.on.is_some_and(|kind| event["type"] == kind) {
                self.cancel.store(true, Ordering::Relaxed);
                self.on = None;
            }
            let mut log = self.log.lock().expect("log");
            if event["type"] == "tool_start" {
                log.current_call = event["toolCallId"].as_str().unwrap_or_default().to_owned();
            }
            log.events.push(event);
            Ok(())
        })
    }
}

/// Runs one turn with the simulation's fakes and a chosen gate and entry.
fn quick(
    config: &TurnConfig,
    rounds: Vec<Round>,
    gate: &mut dyn AsyncApprovalGate,
    entry: Entry<'_>,
    cancel_on: Option<&'static str>,
    failed_repair: Option<FailedRepairEvidence>,
) -> Quick {
    let log: Shared = Arc::default();
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let provider = SimProvider {
        rounds,
        log: Arc::clone(&log),
    };
    let mut tools = SimTools {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_in_tool: None,
        failed_repair,
        deny_from_check: None,
        permission_checks: 0,
    };
    let mut sink = SimSink {
        log: Arc::clone(&log),
    };
    let mut events = TypedCancel {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        on: cancel_on,
    };
    let history = SimHistory {
        follow_ups: Mutex::new(0),
    };
    let mut ids = SimIds(0);
    let deps = AsyncTurnDeps {
        provider: &provider,
        ids: &mut ids,
        clock: &SimClock,
        tools: &mut tools,
        approval: gate,
        cancel,
        history: &history,
        sink: &mut sink,
    };
    let result = match entry {
        Entry::Plain => block_on(send_async_streaming(
            config,
            "do the work",
            deps,
            &mut events,
        )),
        Entry::Role(allowed) => block_on(send_role_async_streaming(
            config,
            "do the work",
            allowed,
            deps,
            &mut events,
        )),
        Entry::Signal(signal) => block_on(send_signal_async_streaming(
            config,
            "do the work",
            signal,
            None,
            deps,
            &mut events,
        )),
    };
    drop((provider, tools, sink, events));
    let log = Arc::try_unwrap(log)
        .ok()
        .expect("handles")
        .into_inner()
        .expect("log");
    Quick { result, log }
}

fn sim_config(max_steps: usize, yolo: bool) -> TurnConfig {
    TurnConfig {
        model: "sim-model".to_owned(),
        provider: "sim".to_owned(),
        instructions: "be careful".to_owned(),
        logical_turn_id: "sim-turn".to_owned(),
        thread_id: "sim-thread".to_owned(),
        resource_id: "sim-resource".to_owned(),
        tools: tool_specs(),
        max_steps,
        yolo,
    }
}

fn text(text: &str) -> Round {
    Round::Text {
        text: text.to_owned(),
        pieces: 1,
    }
}

fn one_call(tool: ToolKind) -> Round {
    Round::Calls {
        text: String::new(),
        calls: vec![SimCall {
            id: "call-1".to_owned(),
            tool,
            args: Some(json!({"call": "call-1"}).to_string()),
            pieces: 1,
        }],
    }
}

fn terminal(result: &Result<TurnCompletion, FactoryError>) -> Option<&TurnTerminalReason> {
    result.as_ref().ok().map(|completion| &completion.terminal)
}

#[test]
fn logical_turn_ids_are_validated_before_any_work() {
    for (id, valid) in [
        (String::new(), false),
        ("t".repeat(256), true),
        ("t".repeat(257), false),
        ("bad\0id".to_owned(), false),
        ("ok-id".to_owned(), true),
    ] {
        let mut config = sim_config(1, false);
        config.logical_turn_id = id.clone();
        let run = quick(
            &config,
            vec![text("hi")],
            &mut DefaultGate,
            Entry::Plain,
            None,
            None,
        );
        assert_eq!(run.result.is_ok(), valid, "id of {} bytes", id.len());
        if !valid {
            assert_eq!(run.log.provider_calls, 0);
            assert!(run.log.events.is_empty());
        }
    }
}

/// A cancel that lands between rounds ends the turn as aborted, with its
/// rows saved, not as an error.
#[test]
fn cancel_between_rounds_aborts_cleanly() {
    let config = sim_config(3, false);
    // The first message_end is the user message's, before round one.
    let run = quick(
        &config,
        vec![one_call(ToolKind::Echo), text("never sent")],
        &mut DefaultGate,
        Entry::Plain,
        Some("message_end"),
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Aborted));
    assert_eq!(run.log.provider_calls, 0);
    assert!(!run.log.saves.is_empty());
    // A cancel while the step's calls stream in runs none of them.
    let run = quick(
        &config,
        vec![one_call(ToolKind::Echo), text("never sent")],
        &mut DefaultGate,
        Entry::Plain,
        Some("tool_input_end"),
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Aborted));
    assert_eq!(run.log.provider_calls, 1, "no round after the cancel");
    assert!(run.log.runs.is_empty(), "the cancelled step runs no tool");
}

/// A provider that reports the user's cancellation as its error ends the
/// turn as aborted, not as a provider failure.
#[test]
fn provider_cancellation_error_is_an_abort() {
    let config = sim_config(2, false);
    let run = quick(
        &config,
        vec![Round::UserCancel],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Aborted));
    let ends: Vec<_> = run
        .log
        .events
        .iter()
        .filter(|event| event["type"] == "agent_end")
        .collect();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0]["reason"], "aborted");
}

/// A usage report mid-stream does not end the reply.
#[test]
fn usage_chunks_are_reported_and_the_reply_continues() {
    let config = sim_config(1, false);
    let run = quick(
        &config,
        vec![Round::UsageThenText],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
    assert!(run.log.events.iter().any(|event| event["type"] == "usage"));
    let rows = &run.result.as_ref().expect("complete").rows;
    assert!(
        rows.iter()
            .any(|row| row.to_string().contains("after usage"))
    );
}

fn assistant_message_ends(log: &Log) -> Vec<Value> {
    let ids: Vec<_> = log
        .events
        .iter()
        .filter(|event| event["type"] == "message_start" && event["message"]["role"] == "assistant")
        .filter_map(|event| event["message"]["id"].as_str().map(str::to_owned))
        .collect();
    log.events
        .iter()
        .filter(|event| {
            event["type"] == "message_end"
                && event["id"]
                    .as_str()
                    .is_some_and(|id| ids.iter().any(|message| message == id))
        })
        .cloned()
        .collect()
}

#[test]
fn each_completion_message_end_carries_only_its_own_usage() {
    let config = sim_config(2, false);
    let run = quick(
        &config,
        vec![
            Round::Usage(
                json!({"input":3,"output":0}),
                Box::new(one_call(ToolKind::Echo)),
            ),
            Round::Usage(json!({"input":5,"output":2}), Box::new(text("done"))),
        ],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
    let ends = assistant_message_ends(&run.log);
    assert_eq!(ends.len(), 2);
    assert_eq!(ends[0]["usage"], json!({"input":3,"output":0}));
    assert_eq!(ends[1]["usage"], json!({"input":5,"output":2}));
}

#[test]
fn missing_usage_stays_missing_on_the_message_end() {
    let config = sim_config(1, false);
    let run = quick(
        &config,
        vec![text("done")],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    let ends = assistant_message_ends(&run.log);
    assert_eq!(ends.len(), 1);
    assert!(ends[0].get("usage").is_none());
}

#[test]
fn aborted_completion_message_end_carries_usage_once() {
    let config = sim_config(2, false);
    let run = quick(
        &config,
        vec![Round::Usage(
            json!({"input":7,"output":1}),
            Box::new(text("partial")),
        )],
        &mut DefaultGate,
        Entry::Plain,
        Some("message_update"),
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Aborted));
    let ends = assistant_message_ends(&run.log);
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0]["usage"], json!({"input":7,"output":1}));
}

#[test]
fn failed_completion_message_end_carries_usage_once() {
    let config = sim_config(1, false);
    let run = quick(
        &config,
        vec![Round::Usage(
            json!({"input":11,"output":4}),
            Box::new(Round::StreamError { after: 1 }),
        )],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    assert!(run.result.is_err());
    let ends = assistant_message_ends(&run.log);
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0]["usage"], json!({"input":11,"output":4}));
}

/// A turn started from a signal keeps the signal's own id and time, and its
/// row comes first.
#[test]
fn signal_turn_records_the_signal_row_first() {
    let config = sim_config(1, false);
    let payload = json!({"kind": "webhook"});
    let signal = InitialSignal {
        id: "signal-7",
        created_at: "2025-12-31T23:59:59.000Z",
        payload: &payload,
    };
    let expected = signal.row("do the work", &config.thread_id, &config.resource_id);
    assert_eq!(expected["id"], "signal-7");
    let run = quick(
        &config,
        vec![text("hi")],
        &mut DefaultGate,
        Entry::Signal(signal),
        None,
        None,
    );
    let rows = &run.result.as_ref().expect("complete").rows;
    assert_eq!(rows.first(), Some(&expected));
}

/// When the budget runs out after a failed repair, the turn ends as a failed
/// repair and records the evidence.
#[test]
fn failed_repair_is_reported_with_its_evidence() {
    let config = sim_config(1, true);
    let evidence = FailedRepairEvidence {
        tree: "tree-1".to_owned(),
        package: "app".to_owned(),
        exit_code: 101,
        stdout_tail: "out".to_owned(),
        stderr_tail: "err".to_owned(),
    };
    let run = quick(
        &config,
        vec![one_call(ToolKind::Echo)],
        &mut DefaultGate,
        Entry::Plain,
        None,
        Some(evidence.clone()),
    );
    assert_eq!(
        terminal(&run.result),
        Some(&TurnTerminalReason::FailedRepair(evidence))
    );
    let end = run.log.events.last().expect("agent_end");
    assert_eq!(end["reason"], "failed_repair");
    assert_eq!(end["evidence"]["package"], "app");
    assert_eq!(end["evidence"]["exit_code"], 101);
    let rows = &run.result.as_ref().expect("ended").rows;
    assert!(
        rows.iter()
            .any(|row| row.to_string().contains("FailedRepairError"))
    );
}

/// A gate that keeps the trait's defaults is not durable and cannot suspend
/// an interactive tool, so such a call fails the turn instead of hanging.
#[test]
fn default_gate_is_not_durable_and_refuses_interactive_tools() {
    assert!(!DefaultGate.durable());
    let config = sim_config(2, true);
    let run = quick(
        &config,
        vec![one_call(ToolKind::Pick)],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    let error = run
        .result
        .expect_err("an interactive call needs a real gate");
    assert!(
        error.0.contains("interactive gate unavailable"),
        "{error:?}"
    );
}

/// A durable checkpoint carries the rows written so far: the user's row.
#[test]
fn checkpoint_carries_the_rows_so_far() {
    let config = sim_config(2, false);
    let mut gate = RecordingGate::default();
    let run = quick(
        &config,
        vec![one_call(ToolKind::Ask)],
        &mut gate,
        Entry::Plain,
        None,
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Detached));
    let [rows] = gate.checkpoint_rows.as_slice() else {
        panic!("one checkpoint, got {}", gate.checkpoint_rows.len());
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["role"], "signal");
    assert_eq!(rows[0]["id"], "sim-1", "the user message row");
}

/// A reply cancelled mid-stream keeps the text that already arrived, both
/// as a part and as the row's text.
#[test]
fn cancelled_reply_keeps_its_partial_text() {
    let config = sim_config(1, false);
    let run = quick(
        &config,
        vec![Round::Text {
            text: "hello world".to_owned(),
            pieces: 2,
        }],
        &mut DefaultGate,
        Entry::Plain,
        Some("message_update"),
        None,
    );
    let completion = run.result.as_ref().expect("an abort is not an error");
    assert_eq!(completion.terminal, TurnTerminalReason::Aborted);
    let reply = completion
        .rows
        .iter()
        .find(|row| row["role"] == "assistant")
        .expect("the partial reply is saved");
    assert_eq!(reply["content"]["content"], "hello ");
    assert!(
        reply["content"]["parts"]
            .as_array()
            .expect("parts")
            .iter()
            .any(|part| part["type"] == "text" && part["text"] == "hello ")
    );
}

fn part_indexes(events: &[Value], kind: &str) -> Vec<u64> {
    events
        .iter()
        .filter(|event| event["type"] == "message_update" && event["event"]["type"] == "part")
        .filter(|event| event["event"]["part"]["type"] == kind)
        .filter_map(|event| event["event"]["index"].as_u64())
        .collect()
}

/// Tool parts follow the step's text in the live message: with text they sit
/// at index 1, without text the message opens with the call at index 0.
#[test]
fn tool_parts_are_indexed_after_the_step_text() {
    let config = sim_config(2, false);
    let with_text = quick(
        &config,
        vec![
            Round::Calls {
                text: "plan".to_owned(),
                calls: vec![echo_call("call-1")],
            },
            text("done"),
        ],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    assert_eq!(
        terminal(&with_text.result),
        Some(&TurnTerminalReason::Complete)
    );
    let indexes = part_indexes(&with_text.log.events, "tool-invocation");
    assert!(!indexes.is_empty());
    assert!(indexes.iter().all(|index| *index == 1), "{indexes:?}");

    let without_text = quick(
        &config,
        vec![one_call(ToolKind::Echo), text("done")],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    let indexes = part_indexes(&without_text.log.events, "tool-invocation");
    assert!(!indexes.is_empty());
    assert!(indexes.iter().all(|index| *index == 0), "{indexes:?}");
    let opened = without_text
        .log
        .events
        .iter()
        .filter(|event| event["type"] == "message_start")
        .nth(1)
        .expect("the assistant message starts");
    assert_eq!(
        opened["message"]["content"]["parts"][0]["type"],
        "tool-invocation"
    );
}

/// An HTTP error from the provider ends the turn as a provider error, emits
/// the error with its status and retryability, and stores it with each
/// distinct error code once.
#[test]
fn provider_status_errors_are_reported_and_stored() {
    let config = sim_config(1, false);
    for (body, codes) in [
        (
            json!({"error": {"message": "slow down", "code": "rate_limit", "type": "rate_limit"}}),
            json!(["rate_limit"]),
        ),
        (
            json!({"error": {"message": "slow down", "code": "too_many", "type": "rate_limit"}}),
            json!(["too_many", "rate_limit"]),
        ),
    ] {
        let run = quick(
            &config,
            vec![Round::StatusBody(429, body)],
            &mut DefaultGate,
            Entry::Plain,
            None,
            None,
        );
        assert_eq!(
            terminal(&run.result),
            Some(&TurnTerminalReason::ProviderError)
        );
        let error = run
            .log
            .events
            .iter()
            .find(|event| event["type"] == "error")
            .expect("an error event");
        assert_eq!(error["error"]["statusCode"], 429);
        assert_eq!(error["error"]["isRetryable"], true);
        assert_eq!(error["error"]["message"], "slow down");
        assert_eq!(error["error"]["responseHeaders"]["retry-after"], "3");
        let rows = &run.result.as_ref().expect("ended").rows;
        let stored = rows
            .iter()
            .flat_map(|row| {
                row["content"]["parts"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .find(|part| part["type"] == "error")
            .expect("the error is stored");
        assert_eq!(stored["error"]["name"], "AI_APICallError");
        assert_eq!(stored["error"]["statusCode"], 429);
        assert_eq!(stored["error"]["codes"], codes);
        assert_eq!(run.log.saves.len(), 1);
    }
}

/// Parks a turn at its first wait with a durable gate and returns the
/// checkpoint and its wait kind.
fn park(config: &TurnConfig, first: Round) -> (TurnCheckpoint, WaitKind) {
    let mut gate = RecordingGate::default();
    let run = quick(config, vec![first], &mut gate, Entry::Plain, None, None);
    assert!(run.log.runs.is_empty(), "nothing runs before the wait");
    // An interactive wait fails the first process once its live wait is
    // lost; the checkpoint is what survives. Any other ending is a detach.
    if let Ok(completion) = run.result {
        assert_eq!(completion.terminal, TurnTerminalReason::Detached);
    }
    gate.states.pop().expect("the turn checkpointed its wait")
}

struct Resumed {
    result: Result<TurnCompletion, FactoryError>,
    log: Log,
}

/// A second process resumes the checkpoint with an answer.
fn resume(
    state: TurnCheckpoint,
    kind: WaitKind,
    answer: WaitAnswer,
    rounds: Vec<Round>,
    deny_from_check: Option<usize>,
    cancelled: bool,
) -> Resumed {
    let log: Shared = Arc::default();
    let cancel: CancelFlag = Arc::new(AtomicBool::new(cancelled));
    let provider = SimProvider {
        rounds,
        log: Arc::clone(&log),
    };
    let mut tools = SimTools {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_in_tool: None,
        failed_repair: None,
        deny_from_check,
        permission_checks: 0,
    };
    let mut sink = SimSink {
        log: Arc::clone(&log),
    };
    let mut events = SimEvents {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_at: None,
    };
    let history = SimHistory {
        follow_ups: Mutex::new(0),
    };
    let mut ids = SimIds(100);
    let mut gate = DefaultGate;
    let deps = AsyncTurnDeps {
        provider: &provider,
        ids: &mut ids,
        clock: &SimClock,
        tools: &mut tools,
        approval: &mut gate,
        cancel,
        history: &history,
        sink: &mut sink,
    };
    let result = block_on(resume_async_streaming(
        state,
        kind,
        answer,
        deps,
        &mut events,
    ));
    drop((provider, tools, sink, events));
    let log = Arc::try_unwrap(log)
        .ok()
        .expect("handles")
        .into_inner()
        .expect("log");
    Resumed { result, log }
}

fn tool_end<'l>(log: &'l Log, call: &str) -> &'l Value {
    log.events
        .iter()
        .find(|event| event["type"] == "tool_end" && event["toolCallId"] == call)
        .expect("the call ends")
}

#[test]
fn resumed_approval_runs_the_call_once_and_continues() {
    let config = sim_config(3, false);
    for answer in [WaitAnswer::Approved, WaitAnswer::AlwaysApproved] {
        let (state, kind) = park(&config, one_call(ToolKind::Ask));
        let run = resume(state, kind, answer, vec![text("done")], None, false);
        assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
        let ran: Vec<_> = run.log.runs.iter().map(|(id, _, _)| id.as_str()).collect();
        assert_eq!(ran, ["call-1"]);
        assert_ne!(tool_end(&run.log, "call-1")["denied"], true);
        assert_eq!(run.log.provider_calls, 1, "the model is asked once more");
    }
}

#[test]
fn resumed_denial_skips_the_call_and_tells_the_model() {
    let config = sim_config(3, false);
    let (state, kind) = park(&config, one_call(ToolKind::Ask));
    let run = resume(
        state,
        kind,
        WaitAnswer::Denied("not now".to_owned()),
        vec![text("ok")],
        None,
        false,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
    assert!(run.log.runs.is_empty());
    assert_eq!(tool_end(&run.log, "call-1")["denied"], true);
    let request = run.log.requests.first().expect("the model is asked again");
    let told = request["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .any(|message| message["role"] == "tool" && message["content"] == "not now");
    assert!(told, "the model sees the denial reason");
}

/// A permission revoked while the call waited wins over a later approval.
#[test]
fn resumed_approval_respects_a_permission_revoked_meanwhile() {
    let config = sim_config(3, false);
    let (state, kind) = park(&config, one_call(ToolKind::Ask));
    let run = resume(
        state,
        kind,
        WaitAnswer::Approved,
        vec![text("ok")],
        Some(1),
        false,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
    assert!(run.log.runs.is_empty(), "a revoked tool never runs");
    assert_eq!(tool_end(&run.log, "call-1")["denied"], true);
}

#[test]
fn tool_without_workspace_receives_no_workspace() {
    let config = sim_config(3, false);
    let mut gate = DefaultGate;
    let run = quick(&config, vec![one_call(ToolKind::Workspace), text("done")], &mut gate, Entry::Plain, None, None);
    assert_eq!(tool_end(&run.log, "call-1")["result"]["workspace"], Value::Null);
}

#[test]
fn execution_suspension_survives_checkpoint_and_resumes() {
    let config = sim_config(3, false);
    let (state, kind) = park(&config, one_call(ToolKind::Deferred));
    assert!(matches!(kind, WaitKind::Interactive(_)));
    let run = resume(state, kind, WaitAnswer::Interactive(json!("blue")), vec![text("done")], None, false);
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
    assert_eq!(run.log.runs.len(), 1);
    assert_eq!(tool_end(&run.log, "call-1")["result"]["picked"], "blue");
}

#[test]
fn resumed_interactive_answer_reaches_the_tool() {
    let config = sim_config(3, false);
    let (state, kind) = park(&config, one_call(ToolKind::Pick));
    assert!(matches!(kind, WaitKind::Interactive(_)));
    let run = resume(
        state,
        kind,
        WaitAnswer::Interactive(json!("blue")),
        vec![text("done")],
        None,
        false,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
    assert_eq!(run.log.runs.len(), 1);
    assert_eq!(tool_end(&run.log, "call-1")["result"]["picked"], "blue");
}

/// A resumed interactive answer runs nothing when the tool was revoked or
/// the turn is already cancelled.
#[test]
fn resumed_interactive_answer_is_refused_when_revoked_or_cancelled() {
    let config = sim_config(3, false);
    let (state, kind) = park(&config, one_call(ToolKind::Pick));
    let revoked = resume(
        state,
        kind,
        WaitAnswer::Interactive(json!("blue")),
        vec![text("ok")],
        Some(1),
        false,
    );
    assert!(revoked.log.runs.is_empty());
    assert_eq!(tool_end(&revoked.log, "call-1")["denied"], true);

    let (state, kind) = park(&config, one_call(ToolKind::Pick));
    let cancelled = resume(
        state,
        kind,
        WaitAnswer::Interactive(json!("blue")),
        vec![text("never")],
        None,
        true,
    );
    assert!(cancelled.log.runs.is_empty());
    assert_eq!(
        terminal(&cancelled.result),
        Some(&TurnTerminalReason::Aborted)
    );
    assert_eq!(cancelled.log.provider_calls, 0);
}

#[test]
fn resume_answer_must_match_the_wait_kind() {
    let config = sim_config(3, false);
    let (state, kind) = park(&config, one_call(ToolKind::Ask));
    let run = resume(
        state,
        kind,
        WaitAnswer::Interactive(json!("blue")),
        vec![text("never")],
        None,
        false,
    );
    let error = run.result.expect_err("a mismatched answer is refused");
    assert!(error.0.contains("does not match checkpoint"), "{error:?}");
    assert!(run.log.runs.is_empty());
}

/// In one live process, an interactive tool suspends, announces the
/// suspension, and runs with the user's answer.
#[test]
fn interactive_tool_suspends_then_runs_with_the_answer() {
    let config = sim_config(3, false);
    let log: Shared = Arc::default();
    let mut gate = SimApproval {
        answers: vec![Answer::Approve],
        next: 0,
        log: Arc::clone(&log),
        durable: false,
    };
    let run = quick(
        &config,
        vec![one_call(ToolKind::Pick), text("done")],
        &mut gate,
        Entry::Plain,
        None,
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
    let suspended = run
        .log
        .events
        .iter()
        .find(|event| event["type"] == "tool_suspended")
        .expect("the suspension is announced");
    assert_eq!(suspended["toolCallId"], "call-1");
    assert_eq!(suspended["runId"], "sim-run");
    assert_eq!(run.log.runs.len(), 1);
    assert_eq!(
        tool_end(&run.log, "call-1")["result"]["picked"],
        "first choice"
    );
}

/// A permission revoked while an interactive call waited stops it running.
#[test]
fn interactive_answer_respects_a_permission_revoked_while_waiting() {
    let config = sim_config(3, false);
    let log: Shared = Arc::default();
    let mut gate = SimApproval {
        answers: vec![Answer::Approve],
        next: 0,
        log: Arc::clone(&log),
        durable: false,
    };
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let provider = SimProvider {
        rounds: vec![one_call(ToolKind::Pick), text("ok")],
        log: Arc::clone(&log),
    };
    let mut tools = SimTools {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_in_tool: None,
        failed_repair: None,
        // The first check admits the call; the check after the answer denies.
        deny_from_check: Some(2),
        permission_checks: 0,
    };
    let mut sink = SimSink {
        log: Arc::clone(&log),
    };
    let mut events = SimEvents {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_at: None,
    };
    let history = SimHistory {
        follow_ups: Mutex::new(0),
    };
    let mut ids = SimIds(0);
    let result = block_on(send_async_streaming(
        &config,
        "do the work",
        AsyncTurnDeps {
            provider: &provider,
            ids: &mut ids,
            clock: &SimClock,
            tools: &mut tools,
            approval: &mut gate,
            cancel,
            history: &history,
            sink: &mut sink,
        },
        &mut events,
    ));
    drop((provider, tools, sink, events, gate));
    let log = Arc::try_unwrap(log)
        .ok()
        .expect("handles")
        .into_inner()
        .expect("log");
    assert_eq!(terminal(&result), Some(&TurnTerminalReason::Complete));
    assert!(log.runs.is_empty());
    assert_eq!(tool_end(&log, "call-1")["denied"], true);
}

/// An interactive tool that the role does not permit is denied without
/// suspending for an answer.
#[test]
fn role_denied_interactive_tool_never_suspends() {
    let config = sim_config(3, false);
    let allowed: BTreeSet<String> = ["echo".to_owned()].into();
    let log: Shared = Arc::default();
    let mut gate = SimApproval {
        answers: vec![Answer::Approve],
        next: 0,
        log: Arc::clone(&log),
        durable: false,
    };
    let run = quick(
        &config,
        vec![one_call(ToolKind::Pick), text("ok")],
        &mut gate,
        Entry::Role(&allowed),
        None,
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
    assert!(
        run.log
            .events
            .iter()
            .all(|event| event["type"] != "tool_suspended")
    );
    assert!(run.log.runs.is_empty());
    assert_eq!(tool_end(&run.log, "call-1")["denied"], true);
}

/// Content filtering and non-empty refusals fail the reply; an empty
/// refusal field is not a refusal.
#[test]
fn refusals_are_detected_exactly() {
    let refused = |chunk: Value| reject_refused_completion(chunk).is_err();
    assert!(refused(
        json!({"choices":[{"delta":{},"finish_reason":"content_filter"}]})
    ));
    assert!(refused(
        json!({"choices":[{"delta":{"refusal":"no"},"finish_reason":null}]})
    ));
    assert!(!refused(
        json!({"choices":[{"delta":{"refusal":""},"finish_reason":null}]})
    ));
    assert!(!refused(
        json!({"choices":[{"delta":{"content":"hi"},"finish_reason":"stop"}]})
    ));
}

/// A permission revoked while the user was approving a call wins over the
/// approval in a live process too.
#[test]
fn live_approval_respects_a_permission_revoked_while_waiting() {
    let config = sim_config(3, false);
    let log: Shared = Arc::default();
    let cancel: CancelFlag = Arc::new(AtomicBool::new(false));
    let provider = SimProvider {
        rounds: vec![one_call(ToolKind::Ask), text("ok")],
        log: Arc::clone(&log),
    };
    let mut tools = SimTools {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_in_tool: None,
        failed_repair: None,
        // The first check asks for approval; the check after it denies.
        deny_from_check: Some(2),
        permission_checks: 0,
    };
    let mut sink = SimSink {
        log: Arc::clone(&log),
    };
    let mut events = SimEvents {
        log: Arc::clone(&log),
        cancel: Arc::clone(&cancel),
        cancel_at: None,
    };
    let history = SimHistory {
        follow_ups: Mutex::new(0),
    };
    let mut ids = SimIds(0);
    let mut gate = DefaultGate;
    let result = block_on(send_async_streaming(
        &config,
        "do the work",
        AsyncTurnDeps {
            provider: &provider,
            ids: &mut ids,
            clock: &SimClock,
            tools: &mut tools,
            approval: &mut gate,
            cancel,
            history: &history,
            sink: &mut sink,
        },
        &mut events,
    ));
    drop((provider, tools, sink, events));
    let log = Arc::try_unwrap(log)
        .ok()
        .expect("handles")
        .into_inner()
        .expect("log");
    assert_eq!(terminal(&result), Some(&TurnTerminalReason::Complete));
    assert!(log.runs.is_empty(), "the revoked tool never runs");
    assert_eq!(tool_end(&log, "call-1")["denied"], true);
}

/// A cancel while a call awaits approval saves the step's text with the
/// aborted row.
#[test]
fn cancel_during_approval_keeps_the_step_text() {
    let config = sim_config(3, false);
    let run = quick(
        &config,
        vec![
            Round::Calls {
                text: "plan".to_owned(),
                calls: vec![SimCall {
                    id: "call-1".to_owned(),
                    tool: ToolKind::Ask,
                    args: Some(json!({"call": "call-1"}).to_string()),
                    pieces: 1,
                }],
            },
            text("never"),
        ],
        &mut DefaultGate,
        Entry::Plain,
        Some("tool_approval_required"),
        None,
    );
    let completion = run.result.as_ref().expect("an abort is not an error");
    assert_eq!(completion.terminal, TurnTerminalReason::Aborted);
    assert!(run.log.runs.is_empty());
    let reply = completion
        .rows
        .iter()
        .find(|row| row["role"] == "assistant")
        .expect("the step is saved");
    assert_eq!(reply["content"]["content"], "plan");
}

fn calls(text: &str, tools: &[(&str, ToolKind)]) -> Round {
    Round::Calls {
        text: text.to_owned(),
        calls: tools
            .iter()
            .map(|(id, tool)| SimCall {
                id: (*id).to_owned(),
                tool: *tool,
                args: Some(json!({"call": id}).to_string()),
                pieces: 1,
            })
            .collect(),
    }
}

fn assistant_rows(rows: &[Value]) -> Vec<&Value> {
    rows.iter()
        .filter(|row| row["role"] == "assistant")
        .collect()
}

fn saved(log: &Log) -> &[Value] {
    log.saves.last().map_or(&[], Vec::as_slice)
}

/// A tool that crashes mid-step fails the turn, but the step's text and the
/// results that came before it are saved; with nothing before it, no empty
/// row is saved.
#[test]
fn crashed_tool_saves_what_the_step_already_did() {
    let config = sim_config(2, false);
    let run = quick(
        &config,
        vec![calls(
            "plan",
            &[("call-1", ToolKind::Echo), ("call-2", ToolKind::Boom)],
        )],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    assert!(run.result.is_err());
    let rows = assistant_rows(saved(&run.log));
    let step = rows
        .iter()
        .find(|row| row.to_string().contains("call-1"))
        .expect("the step before the crash is saved");
    assert_eq!(step["content"]["content"], "plan");

    let run = quick(
        &config,
        vec![one_call(ToolKind::Boom)],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    assert!(run.result.is_err());
    for row in assistant_rows(saved(&run.log)) {
        assert!(
            row["content"]["parts"]
                .as_array()
                .is_some_and(|parts| !parts.is_empty()),
            "no empty row: {row}"
        );
    }
}

fn stored_invocation<'r>(rows: &'r [Value], call: &str) -> &'r Value {
    rows.iter()
        .flat_map(|row| row["content"]["parts"].as_array().into_iter().flatten())
        .find(|part| part["toolInvocation"]["toolCallId"] == call)
        .map(|part| &part["toolInvocation"])
        .expect("the call is stored")
}

/// Outside yolo a stored result records that it was approved; in yolo it
/// carries no approval.
#[test]
fn stored_results_record_approval_only_outside_yolo() {
    for yolo in [false, true] {
        let config = sim_config(2, yolo);
        let run = quick(
            &config,
            vec![one_call(ToolKind::Echo), text("done")],
            &mut DefaultGate,
            Entry::Plain,
            None,
            None,
        );
        let rows = &run.result.as_ref().expect("complete").rows;
        let invocation = stored_invocation(rows, "call-1");
        assert_eq!(invocation["state"], "result");
        if yolo {
            assert!(invocation.get("approval").is_none());
        } else {
            assert_eq!(invocation["approval"]["approved"], true);
        }
    }
}

/// A cancel during a tool run keeps the step's text with the aborted row.
#[test]
fn cancel_during_a_tool_keeps_the_step_text() {
    let mut scenario = plain(vec![calls("plan", &[("call-1", ToolKind::Echo)])], 2, false);
    scenario.cancel_in_tool = Some(1);
    let outcome = run_scenario(&scenario);
    let completion = outcome.result.as_ref().expect("an abort is not an error");
    assert_eq!(completion.terminal, TurnTerminalReason::Aborted);
    let step = assistant_rows(&completion.rows)
        .into_iter()
        .find(|row| row.to_string().contains("call-1"))
        .expect("the step is saved");
    assert_eq!(step["content"]["content"], "plan");
}

/// A finished step outside yolo saves its text as the row's text.
#[test]
fn finished_step_row_keeps_its_text() {
    let config = sim_config(2, false);
    let run = quick(
        &config,
        vec![calls("plan", &[("call-1", ToolKind::Echo)]), text("done")],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    let rows = &run.result.as_ref().expect("complete").rows;
    let step = assistant_rows(rows)
        .into_iter()
        .find(|row| row.to_string().contains("call-1"))
        .expect("the step is saved");
    assert_eq!(step["content"]["content"], "plan");
}

/// Results of one step are indexed in call order, and in yolo the next
/// step's parts continue after the parts already in the message.
#[test]
fn result_parts_are_indexed_in_order_across_yolo_steps() {
    let step = |calls: &[(&str, ToolKind)]| super::sim_tests::calls("", calls);
    let config = sim_config(3, false);
    let run = quick(
        &config,
        vec![
            step(&[("call-1", ToolKind::Echo), ("call-2", ToolKind::Echo)]),
            text("done"),
        ],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    assert_eq!(part_indexes(&run.log.events, "tool-invocation"), [0, 1]);

    let config = sim_config(3, true);
    let run = quick(
        &config,
        vec![
            step(&[("call-1", ToolKind::Echo), ("call-2", ToolKind::Echo)]),
            step(&[("call-3", ToolKind::Echo)]),
            text("done"),
        ],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    let indexes = part_indexes(&run.log.events, "tool-invocation");
    assert_eq!(indexes.first(), Some(&0));
    assert_eq!(indexes.last(), Some(&2), "{indexes:?}");
}

/// Distinct call ids in one step are kept as the model sent them.
#[test]
fn distinct_call_ids_are_kept() {
    let config = sim_config(2, true);
    let run = quick(
        &config,
        vec![
            calls("", &[("alpha", ToolKind::Echo), ("beta", ToolKind::Echo)]),
            text("done"),
        ],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    let ran: Vec<_> = run.log.runs.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(ran, ["alpha", "beta"]);
}

/// In yolo, text that follows a tool step opens exactly one new text part,
/// after the step's parts and before the first text delta.
#[test]
fn yolo_text_after_tools_opens_one_text_part() {
    let config = sim_config(3, true);
    let run = quick(
        &config,
        vec![
            one_call(ToolKind::Echo),
            Round::Text {
                text: "all done here".to_owned(),
                pieces: 3,
            },
        ],
        &mut DefaultGate,
        Entry::Plain,
        None,
        None,
    );
    assert_eq!(terminal(&run.result), Some(&TurnTerminalReason::Complete));
    let updates: Vec<&Value> = run
        .log
        .events
        .iter()
        .filter(|event| event["type"] == "message_update")
        .collect();
    let text_parts: Vec<usize> = updates
        .iter()
        .enumerate()
        .filter(|(_, event)| {
            event["event"]["type"] == "part" && event["event"]["part"]["type"] == "text"
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(text_parts.len(), 1, "one text part opens");
    let first_delta = updates
        .iter()
        .position(|event| event["event"]["type"] == "text-delta")
        .expect("the text streams");
    assert!(text_parts[0] < first_delta);
    assert_eq!(updates[text_parts[0]]["event"]["index"], 1);
}
