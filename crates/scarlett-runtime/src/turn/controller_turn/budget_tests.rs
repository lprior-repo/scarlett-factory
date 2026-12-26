use super::*;
use crate::turn::approval_park::{
    ApprovalHub, Field, GateScope, ParkWait, ParkingApprovalGate, Response,
};
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CLOCK: &str = "2026-01-01T00:00:00.000Z";
const GATE_TIMEOUT: Duration = Duration::from_secs(5);

struct FakeProvider {
    steps: Vec<Vec<Value>>,
    state: Mutex<(usize, Vec<Value>)>,
    cancel: CancelFlag,
}

impl FakeProvider {
    fn calls(&self) -> usize {
        self.state.lock().expect("provider state").0
    }
    fn bodies(&self) -> Vec<Value> {
        self.state.lock().expect("provider state").1.clone()
    }
}

impl AsyncChatProvider for FakeProvider {
    fn stream<'a>(
        &'a self,
        body: &'a Value,
        _cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>> {
        Box::pin(async move {
            let chunks = {
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| FactoryError::new("provider state poisoned"))?;
                state.1.push(body.clone());
                let chunks = self
                    .steps
                    .get(state.0)
                    .cloned()
                    .ok_or_else(|| FactoryError::new("provider script exhausted"))?;
                state.0 += 1;
                chunks
            };
            if let Some(status) = chunks.first().and_then(|chunk| chunk["_refused"].as_u64()) {
                return Err(FactoryError::answered("busy", u16::try_from(status).ok()));
            }
            if let Some(error) = chunks.first().and_then(|chunk| chunk["_unsent"].as_str()) {
                return Err(FactoryError::new(error));
            }
            let cancel = Arc::clone(&self.cancel);
            let stream = futures::stream::iter(chunks.into_iter().map(move |chunk| {
                if chunk.get("_cancel").is_some() {
                    cancel.store(true, Ordering::Relaxed);
                }
                if let Some(error) = chunk["_cancel_stream"].as_str() {
                    cancel.store(true, Ordering::Relaxed);
                    return Err(FactoryError::new(error));
                }
                if let Some(error) = chunk["_error"].as_str() {
                    let status = chunk["_status"]
                        .as_u64()
                        .and_then(|s| u16::try_from(s).ok());
                    return Err(FactoryError::answered(error, status));
                }
                Ok(chunk)
            }));
            Ok(AsyncChatReply::Stream(Box::pin(stream)))
        })
    }
}

struct SeqIds(Cell<usize>);

impl IdSource for SeqIds {
    fn next_id(&mut self) -> String {
        let id = format!("id-{}", self.0.get());
        self.0.set(self.0.get() + 1);
        id
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> String {
        CLOCK.to_owned()
    }
}

struct EchoTools {
    runs: usize,
    cancel_after: Option<usize>,
    cancel: CancelFlag,
}

impl AsyncToolRunner for EchoTools {
    fn run<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        Box::pin(async move {
            self.runs += 1;
            if self.cancel_after == Some(self.runs) {
                self.cancel.store(true, Ordering::Relaxed);
            }
            match name {
                "echo" => Ok(json!({"echoed": args["text"]})),
                other => Err(FactoryError::new(format!("unknown tool {other}"))),
            }
        })
    }
}

struct NoHistory;

impl ThreadHistory for NoHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
        Ok(Vec::new())
    }
}

struct SavedRows {
    saves: usize,
}

struct PendingHistory(Mutex<VecDeque<Vec<(String, Value)>>>);

impl ThreadHistory for PendingHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
        Ok(Vec::new())
    }

    fn take_pending_user_messages(&self) -> Result<Vec<(String, Value)>, FactoryError> {
        self.0
            .lock()
            .map(|mut batches| batches.pop_front().unwrap_or_default())
            .map_err(|_| FactoryError::new("pending history poisoned"))
    }
}

impl AsyncRowSink for SavedRows {
    fn save<'a>(&'a mut self, rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            assert!(!rows.is_empty());
            self.saves += 1;
            Ok(())
        })
    }
    fn reserve_request<'a>(
        &'a mut self,
        _: &'a str,
        current: RequestBudget,
        tokens: usize,
    ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>> {
        Box::pin(async move { Ok(current.after_request(tokens)) })
    }
}

#[derive(Default)]
struct PersistedRows {
    rows: Vec<Value>,
    saves: usize,
}

impl AsyncRowSink for PersistedRows {
    fn save<'a>(&'a mut self, rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            assert!(!rows.is_empty());
            self.rows = rows.to_vec();
            self.saves += 1;
            Ok(())
        })
    }
    fn reserve_request<'a>(
        &'a mut self,
        _: &'a str,
        current: RequestBudget,
        tokens: usize,
    ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>> {
        Box::pin(async move { Ok(current.after_request(tokens)) })
    }
}

const SMALL_BUDGET_TOKENS: usize = 786_432;

struct SmallBudget<S>(S);

impl<S: AsyncRowSink> AsyncRowSink for SmallBudget<S> {
    fn save<'a>(&'a mut self, rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
        self.0.save(rows)
    }
    fn reserve_request<'a>(
        &'a mut self,
        turn: &'a str,
        current: RequestBudget,
        tokens: usize,
    ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>> {
        Box::pin(async move {
            let left = self.0.reserve_request(turn, current, tokens).await?;
            Ok(left.filter(|left| {
                left.remaining_tokens >= CONTROLLER_REQUEST_TOKEN_BUDGET - SMALL_BUDGET_TOKENS
            }))
        })
    }
}

#[derive(Clone, Default)]
struct DurableBudgetStore(Arc<Mutex<BTreeMap<String, RequestBudget>>>);

struct DurableBudgetRows {
    store: DurableBudgetStore,
}

impl DurableBudgetRows {
    fn new(store: DurableBudgetStore) -> Self {
        Self { store }
    }
}

impl AsyncRowSink for DurableBudgetRows {
    fn save<'a>(&'a mut self, _rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }
    fn reserve_request<'a>(
        &'a mut self,
        logical_turn_id: &'a str,
        current: RequestBudget,
        request_tokens: usize,
    ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>> {
        Box::pin(async move {
            let mut budgets = self
                .store
                .0
                .lock()
                .map_err(|_| FactoryError::new("durable budget state poisoned"))?;
            let budget = budgets.entry(logical_turn_id.to_owned()).or_insert(current);
            let Some(next) = budget.after_request(request_tokens) else {
                return Ok(None);
            };
            *budget = next;
            Ok(Some(next))
        })
    }
}

struct AutoApprove {
    decisions: usize,
}

impl AsyncApprovalGate for AutoApprove {
    fn arm<'a>(
        &'a mut self,
        _: &'a str,
        _: &'a str,
        _: &'a Value,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }
    fn decide<'a>(
        &'a mut self,
        _: &'a str,
        _: &'a str,
        _: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
        Box::pin(async move {
            self.decisions += 1;
            Ok(ApprovalDecision::Approved)
        })
    }
}

struct DenyGate {
    decisions: usize,
    reason: String,
}

impl AsyncApprovalGate for DenyGate {
    fn arm<'a>(
        &'a mut self,
        _: &'a str,
        _: &'a str,
        _: &'a Value,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }
    fn decide<'a>(
        &'a mut self,
        _: &'a str,
        _: &'a str,
        _: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
        Box::pin(async move {
            self.decisions += 1;
            Ok(ApprovalDecision::Denied {
                reason: self.reason.clone(),
            })
        })
    }
}

fn tool_chunk(id: &str, args: &str) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [
        {"index": 0, "id": id, "function": {"name": "echo", "arguments": args}},
    ]}}]})
}

fn two_call_chunk(first: &str, second: &str, args: &str) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [
        {"index": 0, "id": first, "function": {"name": "echo", "arguments": args}},
        {"index": 1, "id": second, "function": {"name": "echo", "arguments": args}},
    ]}}]})
}

fn text_chunk(text: &str) -> Value {
    json!({"choices": [{"delta": {"content": text}}]})
}

fn cancel_chunk(text: &str) -> Value {
    json!({"_cancel": true, "choices": [{"delta": {"content": text}}]})
}

fn config(instructions: &str, max_steps: usize, yolo: bool) -> TurnConfig {
    TurnConfig {
        model: "test-model".to_owned(),
        provider: "test-provider".to_owned(),
        instructions: instructions.to_owned(),
        logical_turn_id: "budget-test-turn".to_owned(),
        thread_id: "t1".to_owned(),
        resource_id: "r1".to_owned(),
        tools: Vec::new(),
        max_steps,
        yolo,
    }
}

fn end_reason(events: &[Value]) -> Option<&str> {
    events
        .iter()
        .rev()
        .find(|event| event["type"] == json!("agent_end"))
        .and_then(|event| event["reason"].as_str())
}

fn messages_of(body: &Value) -> &[Value] {
    body["messages"]
        .as_array()
        .expect("request carries messages")
        .as_slice()
}

async fn run_durable_budget_turn(
    config: &TurnConfig,
    store: DurableBudgetStore,
    steps: Vec<Vec<Value>>,
) -> Result<(usize, Option<String>, usize, usize), FactoryError> {
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps,
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = DurableBudgetRows::new(store);
    let mut events = Vec::new();
    drive(
        &provider,
        config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await?;
    Ok((
        provider.calls(),
        end_reason(&events).map(str::to_owned),
        gate.decisions,
        tools.runs,
    ))
}

#[tokio::test]
async fn durable_budget_survives_reconstructed_turns_for_approval_and_yolo()
-> Result<(), FactoryError> {
    let mut first_request = build_chat_request("test-model", &[], &[]);
    first_request["messages"] = json!([
        {"role": "system", "content": "sys"},
        {"role": "user", "content": "hi"},
    ]);
    let first_request_tokens = estimated_request_tokens(
        crate::turn::thread_history::serialized_size(&first_request)?,
    );
    let args = json!({"text": "hello"}).to_string();

    let store = DurableBudgetStore::default();
    let mut config = config("sys", 5, false);
    config.logical_turn_id = "opened-turn".to_owned();
    let (calls, reason, _, _) = run_durable_budget_turn(
        &config,
        store.clone(),
        vec![vec![text_chunk("first response")]],
    )
    .await?;
    assert_eq!(calls, 1);
    assert_eq!(reason.as_deref(), Some("complete"));
    let after_first = RequestBudget {
        remaining_tokens: CONTROLLER_REQUEST_TOKEN_BUDGET - first_request_tokens,
        remaining_rounds: 4,
    };
    assert_eq!(
        *store
            .0
            .lock()
            .map_err(|_| FactoryError::new("durable budget state poisoned"))?
            .get("opened-turn")
            .expect("the initial reservation opens durable budget"),
        after_first,
    );

    config.max_steps = 1;
    let (calls, reason, _, _) = run_durable_budget_turn(
        &config,
        store.clone(),
        vec![vec![text_chunk("resumed response")]],
    )
    .await?;
    assert_eq!(
        calls, 1,
        "a resumed request uses the stored remaining rounds"
    );
    assert_eq!(reason.as_deref(), Some("complete"));
    let after_resume = RequestBudget {
        remaining_tokens: CONTROLLER_REQUEST_TOKEN_BUDGET - first_request_tokens * 2,
        remaining_rounds: 3,
    };
    assert_eq!(
        *store
            .0
            .lock()
            .map_err(|_| FactoryError::new("durable budget state poisoned"))?
            .get("opened-turn")
            .expect("resumed requests debit the existing budget"),
        after_resume,
    );

    for yolo in [false, true] {
        for exhaust_tokens in [false, true] {
            let initial_budget = RequestBudget {
                remaining_tokens: if exhaust_tokens {
                    first_request_tokens
                } else {
                    CONTROLLER_REQUEST_TOKEN_BUDGET
                },
                remaining_rounds: if exhaust_tokens { 2 } else { 1 },
            };
            let store = DurableBudgetStore::default();
            store
                .0
                .lock()
                .map_err(|_| FactoryError::new("durable budget state poisoned"))?
                .insert("logical-turn".to_owned(), initial_budget);
            let mut config = self::config("sys", 5, yolo);
            config.logical_turn_id = "logical-turn".to_owned();

            let (calls, reason, approvals, tool_runs) = run_durable_budget_turn(
                &config,
                store.clone(),
                vec![vec![tool_chunk("c0", &args)]],
            )
            .await?;
            assert_eq!(calls, 1);
            assert_eq!(reason.as_deref(), Some("budget_exhausted"));
            assert_eq!(approvals, if yolo { 0 } else { 1 });
            assert_eq!(tool_runs, 1, "the authorized tool still runs in yolo");
            let expected_after_request = initial_budget
                .after_request(first_request_tokens)
                .expect("the first request fits the initial budget");
            assert_eq!(
                *store
                    .0
                    .lock()
                    .map_err(|_| FactoryError::new("durable budget state poisoned"))?
                    .get("logical-turn")
                    .expect("the durable reservation is stored"),
                expected_after_request,
            );
            assert_eq!(expected_after_request.remaining_tokens == 0, exhaust_tokens);
            assert_eq!(
                expected_after_request.remaining_rounds == 0,
                !exhaust_tokens
            );

            let (calls, reason, _, _) = run_durable_budget_turn(
                &config,
                store.clone(),
                vec![vec![text_chunk("must not be sent")]],
            )
            .await?;
            assert_eq!(
                calls, 0,
                "reconstructing a turn must not restore its budget"
            );
            assert_eq!(reason.as_deref(), Some("budget_exhausted"));
            assert_eq!(
                *store
                    .0
                    .lock()
                    .map_err(|_| FactoryError::new("durable budget state poisoned"))?
                    .get("logical-turn")
                    .expect("the exhausted budget remains durable"),
                expected_after_request,
            );

            let mut independent = config.clone();
            independent.logical_turn_id = "independent-turn".to_owned();
            let (calls, reason, _, _) = run_durable_budget_turn(
                &independent,
                store,
                vec![vec![text_chunk("independent turn")]],
            )
            .await?;
            assert_eq!(calls, 1, "a distinct logical turn receives its own budget");
            assert_eq!(reason.as_deref(), Some("complete"));
        }
    }
    Ok(())
}

struct EventSink<F>(F);

impl<F> AsyncEventSink for EventSink<F>
where
    F: FnMut(Value) + Send,
{
    fn emit<'a>(&'a mut self, event: Value) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            (self.0)(event);
            Ok(())
        })
    }
}

async fn drive<F>(
    provider: &FakeProvider,
    config: &TurnConfig,
    gate: &mut dyn AsyncApprovalGate,
    tools: &mut dyn AsyncToolRunner,
    sink: &mut dyn AsyncRowSink,
    cancel: &CancelFlag,
    emit: F,
) -> Result<TurnCompletion, FactoryError>
where
    F: FnMut(Value) + Send,
{
    drive_with_history(
        provider, config, gate, tools, sink, cancel, &NoHistory, emit,
    )
    .await
}

async fn drive_with_history<F>(
    provider: &FakeProvider,
    config: &TurnConfig,
    gate: &mut dyn AsyncApprovalGate,
    tools: &mut dyn AsyncToolRunner,
    sink: &mut dyn AsyncRowSink,
    cancel: &CancelFlag,
    history: &(dyn ThreadHistory + Sync),
    emit: F,
) -> Result<TurnCompletion, FactoryError>
where
    F: FnMut(Value) + Send,
{
    let mut ids = SeqIds(Cell::new(0));
    let clock = FixedClock;
    let deps = AsyncTurnDeps {
        provider,
        ids: &mut ids,
        clock: &clock,
        tools,
        approval: gate,
        cancel: Arc::clone(cancel),
        history,
        sink,
    };
    let mut events = EventSink(emit);
    send_async_streaming(config, "hi", deps, &mut events).await
}

#[tokio::test]
async fn pending_follow_up_restarts_after_stream_completion() -> Result<(), FactoryError> {
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: vec![
            vec![text_chunk("initial answer")],
            vec![text_chunk("follow-up answer")],
            vec![text_chunk("final answer")],
        ],
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let history = PendingHistory(Mutex::new(VecDeque::from([
        vec![(
            "please continue".to_owned(),
            json!({"text":"please continue","requestContext":{"turn":1}}),
        )],
        vec![(
            "one more thing".to_owned(),
            json!({"text":"one more thing","files":["notes.txt"]}),
        )],
    ])));
    let mut sink = PersistedRows::default();
    let mut events = Vec::new();
    let completion = drive_with_history(
        &provider,
        &config("", 3, false),
        &mut AutoApprove { decisions: 0 },
        &mut EchoTools {
            runs: 0,
            cancel_after: None,
            cancel: Arc::clone(&cancel),
        },
        &mut sink,
        &cancel,
        &history,
        |event| events.push(event),
    )
    .await?;

    let bodies = provider.bodies();
    assert_eq!(provider.calls(), 3);
    assert_eq!(end_reason(&events), Some("complete"));
    assert_eq!(
        messages_of(&bodies[1])[2],
        json!({"role":"assistant","content":"initial answer"}),
    );
    assert_eq!(
        messages_of(&bodies[1])[3],
        json!({"role":"user","content":"please continue"}),
    );
    assert_eq!(
        events
            .iter()
            .find(|event| {
                event["type"] == "message_start"
                    && event["message"]["role"] == "signal"
                    && event["message"]["content"]["metadata"]["signal"]["requestContext"]["turn"]
                        == 1
            })
            .is_some(),
        true,
        "follow-up event retains its supplied signal metadata",
    );
    assert_eq!(
        messages_of(&bodies[2])[4],
        json!({"role":"assistant","content":"follow-up answer"}),
    );
    assert_eq!(
        messages_of(&bodies[2])[5],
        json!({"role":"user","content":"one more thing"}),
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "message_start"
                && event["message"]["role"] == "signal")
            .count(),
        3,
    );
    assert_eq!(sink.saves, 1);
    for (message, metadata) in [
        (
            "please continue",
            json!({"text":"please continue","requestContext":{"turn":1}}),
        ),
        (
            "one more thing",
            json!({"text":"one more thing","files":["notes.txt"]}),
        ),
    ] {
        assert!(sink.rows.iter().any(|row| {
            row["role"] == "signal"
                && row["content"]["parts"][0]["text"] == message
                && row["content"]["metadata"]["signal"]["requestContext"]
                    == metadata["requestContext"]
                && row["content"]["metadata"]["signal"]["files"] == metadata["files"]
        }));
    }
    assert_eq!(completion.rows, sink.rows);
    Ok(())
}

#[tokio::test]
async fn empty_stream_never_reports_a_completed_coding_turn() {
    for chunks in [
        vec![],
        vec![text_chunk("")],
        vec![json!({
            "choices": [{"delta": {}, "finish_reason": "length"}]
        })],
    ] {
        let cancel = Arc::new(AtomicBool::new(false));
        let provider = FakeProvider {
            steps: vec![chunks],
            state: Mutex::new((0, Vec::new())),
            cancel: Arc::clone(&cancel),
        };
        let mut events = Vec::new();
        let mut sink = SavedRows { saves: 0 };
        let result = drive(
            &provider,
            &config("", 1, false),
            &mut AutoApprove { decisions: 0 },
            &mut EchoTools {
                runs: 0,
                cancel_after: None,
                cancel: Arc::clone(&cancel),
            },
            &mut sink,
            &cancel,
            |event| events.push(event),
        )
        .await;
        assert_eq!(
            result.err().map(|error| error.to_string()).as_deref(),
            Some("provider ended without assistant text or tool calls")
        );
        assert_ne!(end_reason(&events), Some("complete"));
        assert_eq!(sink.saves, 1);
    }
}

#[tokio::test(start_paused = true)]
async fn empty_reply_is_asked_again_and_gives_up_after_four_retries() -> Result<(), FactoryError> {
    let empty = || vec![json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})];
    let tool = || vec![tool_chunk("c0", "{}")];
    let answer = || vec![text_chunk("done")];
    for (steps, calls, runs, outcome) in [
        (vec![tool(), empty(), empty(), answer()], 4, 1, None),
        (
            vec![empty(), tool(), empty(), empty(), answer()],
            5,
            1,
            None,
        ),
        (
            vec![
                tool(),
                empty(),
                empty(),
                empty(),
                empty(),
                empty(),
                answer(),
            ],
            6,
            1,
            Some("provider ended without assistant text or tool calls"),
        ),
    ] {
        let cancel = Arc::new(AtomicBool::new(false));
        let provider = FakeProvider {
            steps,
            state: Mutex::new((0, Vec::new())),
            cancel: Arc::clone(&cancel),
        };
        let mut tools = EchoTools {
            runs: 0,
            cancel_after: None,
            cancel: Arc::clone(&cancel),
        };
        let mut events = Vec::new();
        let result = drive(
            &provider,
            &config("", 8, true),
            &mut AutoApprove { decisions: 0 },
            &mut tools,
            &mut SavedRows { saves: 0 },
            &cancel,
            |event| events.push(event),
        )
        .await;
        assert_eq!(
            result.err().map(|error| error.to_string()).as_deref(),
            outcome
        );
        assert_eq!((provider.calls(), tools.runs), (calls, runs));
        let bodies = provider.bodies();
        let last = bodies.last().map(messages_of).unwrap_or_default();
        assert_eq!(
            last.iter()
                .rev()
                .take_while(|message| message["content"] == super::EMPTY_REPLY_NOTICE)
                .count(),
            1
        );
        assert_eq!(end_reason(&events) == Some("complete"), outcome.is_none());
    }
    Ok(())
}

#[test]
fn a_reply_fault_names_the_position_and_never_quotes_the_reply() {
    for (error, fault) in [
        (
            "JsonError: EOF while parsing an object at line 1 column 9",
            "JsonError: EOF while parsing an object at line 1 column 9",
        ),
        (
            "JsonError: invalid type: string \"sk-secret\", expected a map at line 1 column 9",
            "JsonError: invalid type: string … at line 1 column 9",
        ),
        (
            "HttpError: Http client error: error sending request for url (http://10.0.0.7:8080/v1) [connection refused]",
            "connection refused",
        ),
        (
            "HttpError: Http client error: error decoding response body from http://10.0.0.7:8080/v1",
            "HttpError: Http client error: error decoding response body from [url]",
        ),
        (
            "HttpError: Invalid status code 401 Unauthorized with message: {\"error\":{\"code\":\"invalid_api_key\"}}",
            "HttpError: Invalid status code 401 Unauthorized",
        ),
        (
            "HttpError: Invalid status code 500 Internal Server Error with message: gateway down",
            "HttpError: Invalid status code 500 Internal Server Error",
        ),
        (
            "HttpError: Http client error: error sending request for url (https://10.0.0.7:8080/v1) [connection refused]",
            "connection refused",
        ),
        (
            "HttpError: Http client error: error sending request for url (http://user:sk-secret@host/v1) [connection refused]",
            "connection refused",
        ),
    ] {
        assert_eq!(super::reply_fault(&FactoryError::new(error)), fault);
    }
}

#[tokio::test(start_paused = true)]
async fn a_reply_broken_before_output_is_asked_again_and_any_other_failure_ends_the_turn()
-> Result<(), FactoryError> {
    let broken = |error: &str| vec![json!({ "_error": error })];
    let busy = |status: u16| vec![json!({"_error": "busy", "_status": status})];
    let refused = |status: u16| vec![json!({"_refused": status})];
    let unsent = |error: &str| vec![json!({"_unsent": error})];
    let unpaid = crate::pg::work_item_funding::FundingError::AttemptAllowanceExceeded.to_string();
    let json_error = "JsonError: missing field `choices`";
    let answer = || vec![text_chunk("done")];
    let started = || vec![text_chunk("half"), json!({ "_error": json_error })];
    for (steps, calls, outcome) in [
        (vec![broken(json_error), answer()], 2, None),
        (
            vec![
                broken("ResponseError: the reply ended before the provider ended it"),
                broken("TimeoutError: the streamed reply sent no event for 60s"),
                answer(),
            ],
            3,
            None,
        ),
        (
            vec![
                broken(json_error),
                broken(json_error),
                broken(json_error),
                broken(json_error),
                answer(),
            ],
            5,
            None,
        ),
        (
            vec![
                broken(json_error),
                broken(json_error),
                broken(json_error),
                broken(json_error),
                broken(json_error),
                answer(),
            ],
            5,
            Some(json_error),
        ),
        (vec![started(), answer()], 1, Some(json_error)),
        (vec![busy(503), refused(503), busy(429), answer()], 4, None),
        (
            vec![busy(503), refused(503), busy(503), refused(503), answer()],
            4,
            Some("busy"),
        ),
        (vec![busy(503), unsent(&unpaid)], 2, Some("busy")),
        (vec![busy(503), unsent("other")], 2, Some("other")),
        (vec![unsent(&unpaid)], 1, Some(unpaid.as_str())),
        (
            vec![busy(503), broken(json_error), unsent(&unpaid)],
            3,
            Some(unpaid.as_str()),
        ),
        (vec![refused(401), answer()], 1, Some("busy")),
        (vec![busy(400), answer()], 1, Some("busy")),
        (
            vec![vec![text_chunk("half"), busy(503).remove(0)], answer()],
            1,
            Some("busy"),
        ),
        (
            vec![broken("invalid authentication: 401"), answer()],
            1,
            Some("invalid authentication: 401"),
        ),
    ] {
        let cancel = Arc::new(AtomicBool::new(false));
        let provider = FakeProvider {
            steps,
            state: Mutex::new((0, Vec::new())),
            cancel: Arc::clone(&cancel),
        };
        let mut events = Vec::new();
        let result = drive(
            &provider,
            &config("", 8, true),
            &mut AutoApprove { decisions: 0 },
            &mut EchoTools {
                runs: 0,
                cancel_after: None,
                cancel: Arc::clone(&cancel),
            },
            &mut SavedRows { saves: 0 },
            &cancel,
            |event| events.push(event),
        )
        .await;
        assert_eq!(
            result.err().map(|error| error.to_string()).as_deref(),
            outcome
        );
        assert_eq!(provider.calls(), calls);
        let bodies = provider.bodies();
        assert!(
            bodies
                .iter()
                .all(|body| messages_of(body) == messages_of(&bodies[0]))
        );
    }
    Ok(())
}

fn tool_rounds(count: usize, args: &str) -> Vec<Vec<Value>> {
    (0..count)
        .map(|i| vec![tool_chunk(&format!("c{i}"), args)])
        .collect()
}

#[tokio::test]
async fn controller_request_at_byte_budget_is_sent_and_one_byte_over_is_rejected()
-> Result<(), FactoryError> {
    let mut request = build_chat_request("test-model", &[], &[]);
    request["messages"] = json!([
        {"role": "system", "content": ""},
        {"role": "user", "content": "hi"},
    ]);
    let empty_instructions_bytes = crate::turn::thread_history::serialized_size(&request)?;
    let limit_bytes = CONTROLLER_REQUEST_TOKEN_BUDGET * REQUEST_BYTES_PER_ESTIMATED_TOKEN;
    let instruction_len = limit_bytes
        .checked_sub(empty_instructions_bytes)
        .ok_or_else(|| FactoryError::new("base request exceeds controller byte budget"))?;

    let run = |instructions: String| async move {
        let cancel = Arc::new(AtomicBool::new(false));
        let provider = FakeProvider {
            steps: vec![vec![text_chunk("ok")]],
            state: Mutex::new((0, Vec::new())),
            cancel: Arc::clone(&cancel),
        };
        let mut gate = AutoApprove { decisions: 0 };
        let mut tools = EchoTools {
            runs: 0,
            cancel_after: None,
            cancel: Arc::clone(&cancel),
        };
        let mut sink = SavedRows { saves: 0 };
        let config = config(&instructions, 1, true);
        let mut events = Vec::new();
        let completion = drive(
            &provider,
            &config,
            &mut gate,
            &mut tools,
            &mut sink,
            &cancel,
            |event| events.push(event),
        )
        .await?;
        let _rows = completion.rows;
        Ok::<_, FactoryError>((provider.calls(), events))
    };

    let (calls, events) = run("I".repeat(instruction_len)).await?;
    assert_eq!(calls, 1, "the exact byte limit is accepted");
    assert_eq!(end_reason(&events), Some("complete"));

    let (calls, events) = run("I".repeat(instruction_len + 1)).await?;
    assert_eq!(
        calls, 0,
        "the first byte over limit is rejected before send"
    );
    assert_eq!(end_reason(&events), Some("budget_exhausted"));
    Ok(())
}

#[tokio::test]
async fn request_budget_rounds_byte_estimates_up_and_debits_tokens_and_rounds() {
    assert_eq!(estimated_request_tokens(0), 0);
    assert_eq!(estimated_request_tokens(1), 1);
    assert_eq!(estimated_request_tokens(3), 1);
    assert_eq!(estimated_request_tokens(4), 2);

    let budget = RequestBudget {
        remaining_tokens: 2,
        remaining_rounds: 1,
    };
    assert_eq!(
        budget.after_request(2),
        Some(RequestBudget {
            remaining_tokens: 0,
            remaining_rounds: 0,
        })
    );
    assert_eq!(budget.after_request(3), None);
    assert_eq!(
        RequestBudget {
            remaining_tokens: 2,
            remaining_rounds: 0
        }
        .after_request(0),
        None
    );
    assert_eq!(
        RequestBudget {
            remaining_tokens: 0,
            remaining_rounds: 1
        }
        .after_request(0),
        Some(RequestBudget {
            remaining_tokens: 0,
            remaining_rounds: 0,
        })
    );
    assert_eq!(
        estimated_request_tokens(usize::MAX),
        usize::MAX.div_ceil(REQUEST_BYTES_PER_ESTIMATED_TOKEN),
    );
}
#[tokio::test]
async fn cumulative_budget_exhausts_early_with_approvals() {
    let instructions = "I".repeat(30_000);
    let args = json!({"text": "x".repeat(6_000)}).to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: tool_rounds(50, &args),
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SmallBudget(SavedRows { saves: 0 });
    let config = config(&instructions, 50, false);
    let mut events = Vec::new();
    let completion = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await
    .expect("turn exits through the budget break");
    let rows = completion.rows;
    assert_eq!(end_reason(&events), Some("budget_exhausted"));
    let calls = provider.calls();
    assert!(
        (2..=20).contains(&calls),
        "cumulative charging must exhaust before max_steps, got {calls} calls"
    );
    assert_eq!(
        gate.decisions, calls,
        "every tool round must consult the gate"
    );
    assert_eq!(tools.runs, calls);
    assert_eq!(sink.0.saves, 1);
    assert!(!rows.is_empty());
    let bodies = provider.bodies();
    assert_eq!(bodies.len(), calls);
    for (round, body) in bodies.iter().enumerate() {
        assert_eq!(
            messages_of(body).len(),
            2 + 2 * round,
            "round {round} must carry the accumulated chat exactly once"
        );
    }
    let last = messages_of(bodies.last().expect("bodies"));
    let tool_rows = last.iter().filter(|m| m["role"] == json!("tool")).count();
    assert_eq!(tool_rows, calls - 1);
}

#[tokio::test]
async fn cumulative_budget_survives_parked_approval_resumes() {
    let instructions = "I".repeat(30_000);
    let args = json!({"text": "x".repeat(6_000)}).to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: tool_rounds(50, &args),
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), "t1", "r1");
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SmallBudget(PersistedRows::default());
    let config = config(&instructions, 50, false);
    let mut events = Vec::new();
    let completion = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| {
            if event["type"] == "tool_approval_required" {
                let response = hub
                    .respond_to_approval(Response {
                        decision: Some("approve"),
                        call: event["toolCallId"].as_str(),
                        thread: Some("t1"),
                        run: Some("r1"),
                        decline_reason: None,
                    })
                    .expect("respond to parked request");
                assert_eq!(response, json!({"accepted": true}));
            }
            events.push(event);
        },
    )
    .await
    .expect("the retained budget is a normal bounded exit");
    let rows = completion.rows;
    let calls = provider.calls();
    assert_eq!(end_reason(&events), Some("budget_exhausted"));
    assert!((2..=20).contains(&calls));
    assert_eq!(tools.runs, calls);
    assert_eq!(
        calls,
        events
            .iter()
            .filter(|event| event["type"] == "tool_approval_required")
            .count()
    );
    assert_eq!(sink.0.saves, 1);
    let last_request = provider.bodies();
    let last_messages = messages_of(last_request.last().expect("provider request"));
    assert_eq!(
        last_messages
            .iter()
            .filter(|message| message["role"] == "tool")
            .count(),
        calls - 1
    );
    let persisted = crate::turn::thread_history::chat_history(&sink.0.rows)
        .expect("approved prefix is reloadable after budget exhaustion");
    assert_eq!(
        persisted
            .iter()
            .filter(|message| message["role"] == "tool")
            .count(),
        calls
    );
    assert_eq!(rows, sink.0.rows);
}

#[tokio::test]
async fn exhausted_budget_never_consults_gate_in_yolo() {
    let instructions = "I".repeat(30_000);
    let args = json!({"text": "x".repeat(6_000)}).to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: tool_rounds(50, &args),
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SmallBudget(SavedRows { saves: 0 });
    let config = config(&instructions, 50, true);
    let mut events = Vec::new();
    drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await
    .expect("turn exits through the budget break");
    assert_eq!(end_reason(&events), Some("budget_exhausted"));
    let calls = provider.calls();
    assert!((2..=20).contains(&calls), "exhaustion needs {calls} calls");
    assert_eq!(gate.decisions, 0, "yolo must skip the approval gate");
    assert_eq!(tools.runs, calls);
    assert_eq!(sink.0.saves, 1);
}

#[tokio::test]
async fn declined_calls_still_charge_cumulatively() {
    let instructions = "I".repeat(90_000);
    let args = json!({"text": "x".repeat(18_000)}).to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: tool_rounds(50, &args),
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = DenyGate {
        decisions: 0,
        reason: "nope".to_owned(),
    };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SmallBudget(SavedRows { saves: 0 });
    let config = config(&instructions, 50, false);
    let mut events = Vec::new();
    drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await
    .expect("turn exits through the budget break");
    assert_eq!(end_reason(&events), Some("budget_exhausted"));
    let calls = provider.calls();
    assert!(
        (2..=12).contains(&calls),
        "declines must keep charging, got {calls}"
    );
    assert_eq!(gate.decisions, calls);
    assert_eq!(tools.runs, 0, "declined tools never run");
    assert_eq!(sink.0.saves, 1);
    let bodies = provider.bodies();
    let last = messages_of(bodies.last().expect("bodies"));
    let declined = last
        .iter()
        .filter(|m| m["role"] == json!("tool"))
        .last()
        .expect("a declined tool row");
    assert_eq!(declined["content"], json!("nope"));
}

#[tokio::test]
async fn provider_cancellation_error_preserves_partial_text_under_its_live_id() {
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: vec![vec![
            text_chunk("partial"),
            json!({"_cancel_stream":"chat stream cancelled"}),
        ]],
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut events = Vec::new();
    let completion = drive(
        &provider,
        &config("sys", 10, false),
        &mut AutoApprove { decisions: 0 },
        &mut tools,
        &mut SavedRows { saves: 0 },
        &cancel,
        |event| events.push(event),
    )
    .await
    .expect("cancellation settles the partial turn");
    assert_eq!(end_reason(&events), Some("aborted"));
    let live = events
        .iter()
        .find_map(|event| {
            (event["type"] == "message_start" && event["message"]["role"] == "assistant")
                .then(|| &event["message"]["id"])
        })
        .expect("live assistant message");
    assert!(
        completion
            .rows
            .iter()
            .any(|row| &row["id"] == live && row.to_string().contains("partial"))
    );
}

#[tokio::test]
async fn provider_failure_racing_cancellation_still_reports_the_failure() {
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: vec![vec![
            text_chunk("partial"),
            json!({"_cancel_stream":"upstream failed"}),
        ]],
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let mut events = Vec::new();
    let result = drive(
        &provider,
        &config("sys", 10, false),
        &mut AutoApprove { decisions: 0 },
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await;
    assert_eq!(
        result.expect_err("upstream failure is not an abort").0,
        "upstream failed"
    );
    assert_eq!(sink.saves, 1);
    assert_ne!(end_reason(&events), Some("aborted"));
}

#[tokio::test]
async fn cancellation_mid_stream_ends_aborted_with_partial_text() {
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: vec![vec![text_chunk("partial"), cancel_chunk("more")]],
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let config = config("sys", 10, false);
    let mut events = Vec::new();
    let completion = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await
    .expect("aborted turn still returns rows");
    let rows = completion.rows;
    assert_eq!(end_reason(&events), Some("aborted"));
    assert_eq!(provider.calls(), 1);
    assert_eq!(gate.decisions, 0);
    assert_eq!(tools.runs, 0);
    assert_eq!(sink.saves, 1);
    assert!(
        rows.iter()
            .any(|row| row.to_string().contains("partialmore"))
    );
}

#[tokio::test]
async fn cancellation_after_completed_tool_persists_its_result_without_starting_next_call() {
    let cancel = Arc::new(AtomicBool::new(false));
    let args = json!({"text": "hello"}).to_string();
    let provider = FakeProvider {
        steps: vec![vec![two_call_chunk("c0", "c1", &args)]],
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: Some(1),
        cancel: Arc::clone(&cancel),
    };
    let mut sink = PersistedRows::default();
    let config = config("sys", 10, false);
    let mut events = Vec::new();
    let completion = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await
    .expect("completed tool prefix is persisted on cancellation");
    assert_eq!(completion.terminal, TurnTerminalReason::Aborted);
    assert_eq!(end_reason(&events), Some("aborted"));
    assert_eq!(provider.calls(), 1);
    assert_eq!(gate.decisions, 1);
    assert_eq!(tools.runs, 1, "the second call never starts");
    assert_eq!(sink.saves, 1);
    let persisted = crate::turn::thread_history::chat_history(&sink.rows)
        .expect("completed tool prefix reloads");
    assert_eq!(persisted.len(), 3);
    assert_eq!(persisted[1]["tool_calls"][0]["id"], json!("c0"));
    assert_eq!(persisted[2]["tool_call_id"], json!("c0"));
    assert!(
        persisted[2]["content"]
            .as_str()
            .is_some_and(|body| body.contains("hello"))
    );
}

#[tokio::test]
async fn streamed_text_and_tool_arguments_share_a_cumulative_byte_limit() {
    let cancel = Arc::new(AtomicBool::new(false));
    let text = "x".repeat(CONTROLLER_RESPONSE_BYTES_LIMIT - 1);
    let provider = FakeProvider {
        steps: vec![vec![text_chunk(&text), tool_chunk("c0", "{}")]],
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = PersistedRows::default();
    let config = config("sys", 10, false);
    let mut events = Vec::new();
    let error = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await
    .expect_err("combined output beyond the byte cap is rejected");
    assert!(error.to_string().contains("controller response exceeds"));
    assert_eq!(sink.saves, 1, "the provider failure is persisted");
    assert!(
        sink.rows
            .iter()
            .any(|row| row.to_string().contains("ProviderStreamError"))
    );
    assert!(
        !events
            .iter()
            .any(|event| event["type"] == "tool_input_delta")
    );
    assert_eq!(tools.runs, 0);
}

#[tokio::test]
async fn parked_approval_keeps_round_state_and_completes() {
    check_parked_rounds(2, false).await;
}

#[tokio::test]
async fn approval_can_be_answered_as_soon_as_its_prompt_is_emitted() {
    let cancel = Arc::new(AtomicBool::new(false));
    let args = json!({"text": "hello"}).to_string();
    let provider = FakeProvider {
        steps: vec![vec![tool_chunk("c0", &args)], vec![text_chunk("done")]],
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), "t1", "r1");
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let mut ids = SeqIds(Cell::new(0));
    let clock = FixedClock;
    let history = NoHistory;
    let config = config("sys", 2, false);
    let mut events = Vec::new();
    let result = send_async_streaming(
        &config,
        "hi",
        AsyncTurnDeps {
            provider: &provider,
            ids: &mut ids,
            clock: &clock,
            tools: &mut tools,
            approval: &mut gate,
            cancel,
            history: &history,
            sink: &mut sink,
        },
        &mut EventSink(|event: Value| {
            if event["type"] == "tool_approval_required" {
                let response: Value = hub
                    .respond_to_approval(Response {
                        decision: Some("approve"),
                        call: Some("c0"),
                        thread: Some("t1"),
                        run: Some("r1"),
                        decline_reason: None,
                    })
                    .expect("immediate approval response");
                assert_eq!(response, json!({"accepted": true}));
            }
            events.push(event);
        }),
    )
    .await
    .expect("turn accepts an immediate approval");
    assert_eq!(provider.calls(), 2);
    assert_eq!(tools.runs, 1);
    assert_eq!(end_reason(&events), Some("complete"));
    assert!(!result.rows.is_empty());
}

#[tokio::test]
async fn last_round_cannot_restart_after_approval_or_bypass() {
    check_parked_rounds(1, false).await;
    check_parked_rounds(1, true).await;
}

#[tokio::test]
async fn round_cap_is_distinct_from_completion_with_and_without_approval() {
    for yolo in [false, true] {
        check_round_cap(yolo, false).await;
        check_round_cap(yolo, true).await;
    }
}

async fn check_round_cap(yolo: bool, exhaust: bool) {
    const LIMIT: usize = 12;
    let args = json!({"text": "prefix"}).to_string();
    let tool_round_count = if exhaust { LIMIT } else { LIMIT - 1 };
    let mut steps = tool_rounds(tool_round_count, &args);
    if exhaust {
        steps.push(vec![text_chunk("not requested after exhaustion")]);
    } else {
        steps.push(vec![text_chunk("completed at the cap")]);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps,
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), "t1", "r1");
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = PersistedRows::default();
    let config = config("sys", LIMIT, yolo);
    let mut events = Vec::new();
    let completion = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| {
            if !yolo && event["type"] == "tool_approval_required" {
                let response = hub
                    .respond_to_approval(Response {
                        decision: Some("approve"),
                        call: event["toolCallId"].as_str(),
                        thread: Some("t1"),
                        run: Some("r1"),
                        decline_reason: None,
                    })
                    .expect("answer armed approval");
                assert_eq!(response, json!({"accepted": true}));
            }
            events.push(event);
        },
    )
    .await
    .expect("the bounded controller turn settles");
    let rows = completion.rows;
    assert_eq!(provider.calls(), LIMIT);
    assert_eq!(tools.runs, tool_round_count);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "tool_approval_required")
            .count(),
        if yolo { 0 } else { tool_round_count }
    );
    assert_eq!(
        end_reason(&events),
        Some(if exhaust {
            "budget_exhausted"
        } else {
            "complete"
        })
    );
    assert_eq!(rows, sink.rows);
    let persisted = crate::turn::thread_history::chat_history(&sink.rows)
        .expect("stored capped turn reloads as provider history");
    let tool_calls = persisted
        .iter()
        .map(|message| message["tool_calls"].as_array().map_or(0, Vec::len))
        .sum::<usize>();
    let tool_results = persisted
        .iter()
        .filter(|message| message["role"] == "tool")
        .count();
    assert_eq!(tool_calls, tool_round_count);
    assert_eq!(tool_results, tool_round_count);
}

async fn check_parked_rounds(limit: usize, yolo: bool) {
    let cancel = Arc::new(AtomicBool::new(false));
    let args = json!({"text": "hello"}).to_string();
    let provider = FakeProvider {
        steps: vec![vec![tool_chunk("c0", &args)], vec![text_chunk("done")]],
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = PersistedRows::default();
    let mut events = Vec::new();
    let config = config("sys", limit, yolo);
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), "t1", "r1");
    let responder = if yolo {
        hub.close().expect("bypass must not need a live gate");
        None
    } else {
        let responder_hub = Arc::clone(&hub);
        Some(tokio::task::spawn_blocking(move || {
            let parked = responder_hub.wait_for_parked_within(1, GATE_TIMEOUT);
            let response = responder_hub.respond_to_approval(Response {
                decision: Some("approve"),
                call: Some("c0"),
                thread: Some("t1"),
                run: Some("r1"),
                decline_reason: None,
            });
            if !matches!(parked, Ok(ParkWait::Parked)) {
                responder_hub.close().expect("close timed-out gate");
            }
            assert!(matches!(parked, Ok(ParkWait::Parked)));
            assert_eq!(
                response.expect("approval response"),
                json!({"accepted":true})
            );
        }))
    };
    let completion = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await
    .expect("turn settles");
    if let Some(responder) = responder {
        responder.await.expect("approval responder completes");
    }
    let rows = completion.rows;
    assert_eq!(provider.calls(), limit);
    assert_eq!(tools.runs, 1);
    assert_eq!(sink.saves, 1);
    let persisted = crate::turn::thread_history::chat_history(&sink.rows)
        .expect("persisted turn reloads into chat history");
    assert_eq!(persisted[0]["role"], json!("user"));
    assert_eq!(persisted[0]["content"], json!("hi"));
    assert_eq!(persisted[1]["tool_calls"][0]["id"], json!("c0"));
    assert_eq!(persisted[2]["tool_call_id"], json!("c0"));
    if limit == 1 {
        assert_eq!(end_reason(&events), Some("budget_exhausted"));
        assert_eq!(
            persisted.len(),
            3,
            "exhaustion saves the accepted tool prefix"
        );
        return;
    }
    assert_eq!(end_reason(&events), Some("complete"));
    let bodies = provider.bodies();
    let last = messages_of(&bodies[1]);
    assert_eq!(
        last.len(),
        4,
        "the resumed request carries the full prior chat"
    );
    assert_eq!(last[2]["tool_calls"][0]["id"], json!("c0"));
    assert_eq!(last[3]["tool_call_id"], json!("c0"));
    assert!(
        last[3]["content"]
            .as_str()
            .is_some_and(|content| content.contains("hello"))
    );
    assert!(!rows.is_empty());
}

#[tokio::test]
async fn parked_approval_cancelled_releases_gate_and_stops_turn() {
    let cancel = Arc::new(AtomicBool::new(false));
    let args = json!({"text": "hello"}).to_string();
    let provider = FakeProvider {
        steps: vec![vec![
            text_chunk("waiting for approval"),
            tool_chunk("c0", &args),
        ]],
        state: Mutex::new((0, Vec::new())),
        cancel: Arc::clone(&cancel),
    };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let mut events = Vec::new();
    let config = config("sys", 10, false);
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), "t1", "r1");
    let waiter_hub = Arc::clone(&hub);
    let waiter_cancel = Arc::clone(&cancel);
    let waiter = std::thread::spawn(move || {
        let parked = waiter_hub.wait_for_parked_within(1, GATE_TIMEOUT);
        waiter_cancel.store(true, Ordering::Relaxed);
        let released = waiter_hub.cancel(&GateScope {
            call: None,
            thread: Field::Is("t1"),
            run: Field::Is("r1"),
        });
        if !matches!(parked, Ok(ParkWait::Parked)) {
            waiter_hub.close().expect("close timed-out gate");
        }
        assert!(matches!(parked, Ok(ParkWait::Parked)));
        assert_eq!(released.expect("cancel gate"), vec!["c0".to_owned()]);
    });
    let outcome = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        |event| events.push(event),
    )
    .await;
    waiter.join().expect("cancellation thread completes");
    let outcome = outcome.expect("cancellation settles the parked turn");
    assert_eq!(end_reason(&events), Some("aborted"));
    let live = events
        .iter()
        .find_map(|event| {
            (event["type"] == "message_start" && event["message"]["role"] == "assistant")
                .then(|| &event["message"]["id"])
        })
        .expect("live assistant message");
    assert!(outcome.rows.iter().any(|row| {
        &row["id"] == live
            && row["content"]["parts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|part| part["text"] == "waiting for approval")
    }));
    assert_eq!(provider.calls(), 1);
    assert_eq!(tools.runs, 0, "the cancelled call never runs");
    assert_eq!(sink.saves, 1);
}
