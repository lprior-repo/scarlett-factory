use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::provider::WireRequest;
use crate::turn::round_driver::{self, RoundControl};

pub const MAX_STEPS: usize = 5;

#[derive(Debug)]
pub enum Error {
    /// A tool could not be run. `completed` holds the earlier rounds, whose
    /// tools already ran and whose history the caller must keep.
    Resolve {
        error: FactoryError,
        completed: Option<Box<Steps>>,
    },
    Step(FactoryError),
    Continuation {
        error: FactoryError,
        completed: Box<Steps>,
    },
    Suspended {
        step: Box<Step>,
        round: usize,
    },
}

impl From<FactoryError> for Error {
    fn from(error: FactoryError) -> Self {
        Self::Step(error)
    }
}

impl From<Error> for FactoryError {
    fn from(error: Error) -> Self {
        match error {
            Error::Resolve { error, .. }
            | Error::Step(error)
            | Error::Continuation { error, .. } => error,
            Error::Suspended { .. } => FactoryError::new("Tool approval required"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub item_id: String,
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    pub result: Result<Value, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub request_body: Value,
    pub response: Value,
    pub headers: Value,
    pub calls: Vec<ToolCall>,
}

fn function_calls(response: &Value) -> impl Iterator<Item = &Value> {
    response
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("function_call"))
}

pub fn has_tool_calls(response: &Value) -> bool {
    function_calls(response).next().is_some()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Steps {
    head: Step,
    rest: Vec<Step>,
}

impl Steps {
    pub fn new(head: Step, rest: Vec<Step>) -> Self {
        Self { head, rest }
    }

    pub fn count(&self) -> usize {
        1 + self.rest.len()
    }

    pub fn head(&self) -> &Step {
        &self.head
    }

    pub fn terminal(&self) -> &Step {
        match self.rest.last() {
            Some(step) => step,
            None => &self.head,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Step> {
        std::iter::once(&self.head).chain(&self.rest)
    }

    pub fn rest_mut(&mut self) -> &mut [Step] {
        &mut self.rest
    }
}

pub type Resolution = Result<Option<Result<Value, String>>, FactoryError>;

pub enum Decision<'a> {
    Execute,
    Deny(&'a str),
    Suspend,
}

pub trait Resolver: Sync {
    fn resolve(&self, name: &str, arguments: &str) -> impl Future<Output = Resolution> + Send;

    fn resolve_for_call(
        &self,
        _round: usize,
        _call_id: &str,
        name: &str,
        arguments: &str,
    ) -> impl Future<Output = Resolution> + Send {
        self.resolve(name, arguments)
    }

    fn first_round(&self) -> usize {
        1
    }

    fn decision(&self, _round: usize, _id: &str, _name: &str) -> Decision<'_> {
        Decision::Execute
    }
}

struct ResponseRounds<'a, F, S, R> {
    send: S,
    wire: &'a WireRequest,
    resolve: &'a R,
    available: &'a [&'a str],
    next: Option<(Value, Option<(Value, Value)>)>,
    head: Option<Step>,
    rest: Vec<Step>,
    _future: std::marker::PhantomData<fn() -> F>,
}

#[expect(
    clippy::manual_async_fn,
    reason = "callers need the explicit `Send` bound, which `async fn` cannot state"
)]
pub fn run_classified<'a, F>(
    send: impl Fn(WireRequest) -> F + Send + 'a,
    wire: &'a WireRequest,
    first: (Value, Value),
    resolve: &'a impl Resolver,
    available: &'a [&'a str],
) -> impl Future<Output = Result<Steps, Error>> + Send + 'a
where
    F: Future<Output = Result<(Value, Value), FactoryError>> + Send + 'a,
{
    async move { run_response_rounds(send, wire, first, resolve, available).await }
}

async fn run_response_rounds<
    F: Future<Output = Result<(Value, Value), FactoryError>> + Send,
    S: Fn(WireRequest) -> F + Send,
>(
    send: S,
    wire: &WireRequest,
    first: (Value, Value),
    resolve: &impl Resolver,
    available: &[&str],
) -> Result<Steps, Error> {
    let mut rounds = ResponseRounds {
        send,
        wire,
        resolve,
        available,
        next: Some((wire.body.clone(), Some(first))),
        head: None,
        rest: Vec::new(),
        _future: std::marker::PhantomData,
    };
    let outcome = round_driver::drive(&mut rounds, MAX_STEPS).await?;
    match outcome {
        round_driver::DriveOutcome::Stopped(()) | round_driver::DriveOutcome::LimitReached => {}
    }
    let ResponseRounds { head, rest, .. } = rounds;
    let head =
        head.ok_or_else(|| Error::Step(FactoryError::new("provider loop produced no steps")))?;
    Ok(Steps::new(head, rest))
}

impl<F, S, R> round_driver::RoundDriver for ResponseRounds<'_, F, S, R>
where
    F: Future<Output = Result<(Value, Value), FactoryError>> + Send,
    S: Fn(WireRequest) -> F + Send,
    R: Resolver,
{
    type Output = ();
    type Error = Error;

    fn round(
        &mut self,
        index: usize,
    ) -> impl Future<Output = Result<RoundControl<Self::Output>, Self::Error>> + Send {
        response_round(self, index)
    }
}

async fn response_round<F, S, R>(
    state: &mut ResponseRounds<'_, F, S, R>,
    index: usize,
) -> Result<RoundControl<()>, Error>
where
    F: Future<Output = Result<(Value, Value), FactoryError>> + Send,
    S: Fn(WireRequest) -> F + Send,
    R: Resolver,
{
    let (body, response) = state
        .next
        .take()
        .ok_or_else(|| Error::Step(FactoryError::new("missing next request")))?;
    let response = match response {
        Some(response) => response,
        None => (state.send)(WireRequest {
            path: state.wire.path.clone(),
            headers: state.wire.headers.clone(),
            body: body.clone(),
        })
        .await
        .map_err(|error| match state.head.take() {
            Some(head) => Error::Continuation {
                error,
                completed: Box::new(Steps::new(head, std::mem::take(&mut state.rest))),
            },
            None => Error::Step(error),
        })?,
    };
    let (step, next) = advance(
        body,
        response,
        state.resolve,
        state.available,
        state.resolve.first_round() + index,
    )
    .await
    .map_err(|error| match error {
        Error::Resolve { error, .. } => Error::Resolve {
            error,
            completed: state
                .head
                .take()
                .map(|head| Box::new(Steps::new(head, std::mem::take(&mut state.rest)))),
        },
        other => other,
    })?;
    if state.head.is_none() {
        state.head = Some(step);
    } else {
        state.rest.push(step);
    }
    state.next = next.map(|body| (body, None));
    Ok(if state.next.is_some() {
        RoundControl::Continue
    } else {
        RoundControl::Break(())
    })
}

async fn advance(
    body: Value,
    (response, headers): (Value, Value),
    resolve: &impl Resolver,
    available: &[&str],
    count: usize,
) -> Result<(Step, Option<Value>), Error> {
    if function_calls(&response).any(|item| {
        let field = |key: &str| match item.get(key).and_then(Value::as_str) {
            Some(value) => value,
            None => "",
        };
        matches!(
            resolve.decision(count, field("call_id"), field("name")),
            Decision::Suspend
        )
    }) {
        return Err(Error::Suspended {
            step: Box::new(Step {
                request_body: body,
                response,
                headers,
                calls: Vec::new(),
            }),
            round: count,
        });
    }
    let calls = answer_calls(&response, resolve, available, count).await?;
    let next = if calls.is_empty() || count >= MAX_STEPS {
        None
    } else {
        Some(append_turn(&body, &calls)?)
    };
    Ok((
        Step {
            request_body: body,
            response,
            headers,
            calls,
        },
        next,
    ))
}

async fn answer_calls(
    response: &Value,
    resolve: &impl Resolver,
    available: &[&str],
    round: usize,
) -> Result<Vec<ToolCall>, Error> {
    for item in function_calls(response) {
        for key in ["name", "id", "call_id", "arguments"] {
            if item.get(key).and_then(Value::as_str).is_none() {
                return Err(FactoryError::new(format!("function_call without {key}")).into());
            }
        }
    }
    let mut calls = Vec::new();
    for item in function_calls(response) {
        let field = |key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| FactoryError::new(format!("function_call without {key}")))
        };
        let name = field("name")?;
        let item_id = field("id")?;
        let call_id = field("call_id")?;
        let arguments = field("arguments")?;
        let result = match resolve.decision(round, &call_id, &name) {
            Decision::Deny(reason) => Err(reason.to_owned()),
            Decision::Execute => {
                let resolved = resolve
                    .resolve_for_call(round, &call_id, &name, &arguments)
                    .await
                    .map_err(|error| Error::Resolve {
                        error,
                        completed: None,
                    })?;
                match resolved {
                    Some(result) => result,
                    None => Err(unknown_tool_message(&name, available)),
                }
            }
            Decision::Suspend => {
                return Err(FactoryError::new("Tool decision changed during dispatch").into());
            }
        };
        calls.push(ToolCall {
            item_id,
            call_id,
            arguments,
            result,
            name,
        });
    }
    Ok(calls)
}

fn unknown_tool_message(name: &str, available: &[&str]) -> String {
    format!(
        "Tool \"{name}\" not found. Available tools: {}. Call tools by their exact name only — never add prefixes, namespaces, or colons.",
        available.join(", ")
    )
}

fn append_turn(body: &Value, calls: &[ToolCall]) -> Result<Value, FactoryError> {
    let mut next = body.clone();
    let input = next
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| FactoryError::new("request has no input array"))?;
    for call in calls {
        input.push(json!({
            "arguments": call.arguments,
            "call_id": call.call_id,
            "name": call.name,
            "type": "function_call",
        }));
        let output = match &call.result {
            Ok(value) => {
                let mut sorted = value.clone();
                sorted.sort_all_objects();
                sorted.to_string()
            }
            Err(error) => json!({"error":error}).to_string(),
        };
        input.push(json!({
            "call_id": call.call_id,
            "output": output,
            "type": "function_call_output",
        }));
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;

    impl<F: Fn(&str, &str) -> Resolution + Sync> Resolver for F {
        async fn resolve(&self, name: &str, arguments: &str) -> Resolution {
            self(name, arguments)
        }
    }

    struct Scripted {
        replies: Mutex<VecDeque<(Value, Value)>>,
        sent: Mutex<Vec<Value>>,
    }

    impl Scripted {
        async fn send(&self, request: WireRequest) -> Result<(Value, Value), FactoryError> {
            let mut sent = self
                .sent
                .lock()
                .map_err(|_| FactoryError::new("poisoned"))?;
            sent.push(request.body.clone());
            let mut replies = self
                .replies
                .lock()
                .map_err(|_| FactoryError::new("poisoned"))?;
            replies
                .pop_front()
                .ok_or_else(|| FactoryError::new("no scripted reply"))
        }
    }

    fn call_reply(call_id: &str) -> Value {
        json!({
            "id": "resp",
            "output": [{
                "arguments": "{\"input\":\"x\"}",
                "call_id": call_id,
                "id": format!("fc_{call_id}"),
                "name": "ghost_tool",
                "type": "function_call",
            }],
        })
    }

    fn wire() -> WireRequest {
        WireRequest {
            path: "/v1/responses".to_owned(),
            headers: Default::default(),
            body: json!({"model": "gpt-4o-mini", "input": [{"role": "user", "content": "hi"}]}),
        }
    }

    fn ok(body: Value) -> (Value, Value) {
        (body, json!({}))
    }

    #[tokio::test]
    async fn unknown_tool_is_answered_with_not_found_and_the_loop_resends()
    -> Result<(), FactoryError> {
        let provider = Scripted {
            replies: Mutex::new(VecDeque::from([
                ok(call_reply("c1")),
                ok(json!({"id":"r2","output":[]})),
            ])),
            sent: Mutex::new(Vec::new()),
        };
        let mut wire = wire();
        wire.body["input"] = json!([{"role":"user", "content":"hi"}]);
        let first = provider.send(wire.clone()).await?;
        let steps = run_classified(
            |wire| provider.send(wire),
            &wire,
            first,
            &|_: &str, _: &str| Ok(None),
            &["ghost_tool"],
        )
        .await?;
        let all: Vec<&Step> = steps.iter().collect();
        let [first, second] = all.as_slice() else {
            return Err(FactoryError::new("expected two steps"));
        };
        let call = first
            .calls
            .first()
            .ok_or_else(|| FactoryError::new("no call"))?;
        assert_eq!(
            call.result.as_ref().err().map(String::as_str),
            Some(
                "Tool \"ghost_tool\" not found. Available tools: ghost_tool. Call tools by their exact name only — never add prefixes, namespaces, or colons."
            )
        );
        assert!(second.calls.is_empty());
        let sent = provider
            .sent
            .lock()
            .map_err(|_| FactoryError::new("poisoned"))?;
        let [initial, resent] = sent.as_slice() else {
            return Err(FactoryError::new("expected initial request and one resend"));
        };
        assert_eq!(initial["input"], json!([{"role":"user", "content":"hi"}]));
        let input = resent["input"]
            .as_array()
            .ok_or_else(|| FactoryError::new("no input"))?;
        assert_eq!(input.len(), 3);
        assert_eq!(input[2]["type"], "function_call_output");
        assert_eq!(input[2]["call_id"], "c1");
        Ok(())
    }

    #[tokio::test]
    async fn loop_stops_at_the_step_limit_without_a_further_request() -> Result<(), FactoryError> {
        let provider = Scripted {
            replies: Mutex::new(
                (0..MAX_STEPS)
                    .map(|i| ok(call_reply(&format!("c{i}"))))
                    .collect(),
            ),
            sent: Mutex::new(Vec::new()),
        };
        let steps = run_classified(
            |wire| provider.send(wire),
            &wire(),
            ok(call_reply("c0")),
            &|_: &str, _: &str| Ok(None),
            &["ghost_tool"],
        )
        .await?;
        assert_eq!(steps.count(), MAX_STEPS);
        assert!(steps.iter().all(|step| step.calls.len() == 1));
        let sent_count = provider
            .sent
            .lock()
            .map_err(|_| FactoryError::new("poisoned"))?
            .len();
        assert_eq!(sent_count, MAX_STEPS - 1);
        Ok(())
    }

    #[tokio::test]
    async fn multiple_calls_send_success_and_error_results_before_completion() -> Result<(), FactoryError> {
        let provider = Scripted {
            replies: Mutex::new(VecDeque::from([ok(json!({"id":"done","output":[]}))])),
            sent: Mutex::new(Vec::new()),
        };
        let first = json!({"id":"first","output":[
            {"type":"function_call","id":"item1","call_id":"call1","name":"good","arguments":"{}"},
            {"type":"function_call","id":"item2","call_id":"call2","name":"bad","arguments":"{}"}
        ]});
        let steps = run_classified(
            |wire| provider.send(wire), &wire(), ok(first),
            &|name: &str, _: &str| match name {
                "good" => Ok(Some(Ok(json!({"value":42})))),
                "bad" => Ok(Some(Err("tool failed".to_owned()))),
                _ => Ok(None),
            },
            &["good", "bad"],
        ).await?;
        assert_eq!(steps.count(), 2);
        assert_eq!(steps.terminal().response["id"], "done");
        let sent = provider
            .sent
            .lock()
            .map_err(|_| FactoryError::new("poisoned"))?;
        let [request] = sent.as_slice() else {
            return Err(FactoryError::new("expected one continuation request"));
        };
        let input = request["input"]
            .as_array()
            .ok_or_else(|| FactoryError::new("missing input"))?;
        let outputs: Vec<&Value> = input.iter().filter(|item| item["type"] == "function_call_output").collect();
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0]["call_id"], "call1");
        assert_eq!(outputs[0]["output"], json!({"value":42}).to_string());
        assert_eq!(outputs[1]["call_id"], "call2");
        assert_eq!(outputs[1]["output"], json!({"error":"tool failed"}).to_string());
        Ok(())
    }

    #[tokio::test]
    async fn malformed_batch_does_not_execute_an_earlier_tool() {
        let invoked = Mutex::new(Vec::new());
        let first = json!({"output":[
            {"type":"function_call","id":"item1","call_id":"call1","name":"good","arguments":"{}"},
            {"type":"function_call","id":"item2","call_id":"call2","name":"bad"}
        ]});
        let result = run_classified(
            |_| async { Ok((json!({"output":[]}), json!({}))) },
            &wire(), ok(first),
            &|name: &str, _: &str| {
                invoked.lock().unwrap().push(name.to_owned());
                Ok(Some(Ok(json!({"done":true}))))
            },
            &["good", "bad"],
        ).await;
        assert!(result.is_err());
        assert!(invoked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn registered_result_reaches_the_next_step() -> Result<(), FactoryError> {
        let provider = Scripted {
            replies: Mutex::new(VecDeque::from([ok(json!({"id":"r2","output":[]}))])),
            sent: Mutex::new(Vec::new()),
        };
        let mut first = call_reply("c1");
        first["output"][0]["name"] = json!("list-available-workflows");
        let expected = json!({"workflows":[{"id":"code-agent-input-processor"},{"id":"code-agent-output-processor"}]});
        let steps = run_classified(
            |wire| provider.send(wire),
            &wire(),
            ok(first),
            &|name: &str, _: &str| {
                Ok((name == "list-available-workflows").then(|| Ok(expected.clone())))
            },
            &["list-available-workflows"],
        )
        .await?;
        assert_eq!(steps.count(), 2);
        assert_eq!(steps.head().calls[0].result, Ok(expected.clone()));
        assert_eq!(
            steps.terminal().request_body["input"][2],
            json!({
                "type":"function_call_output","call_id":"c1","output":expected.to_string()
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn same_name_calls_with_distinct_ids_resolve_per_call_across_rounds() {
        let provider = Scripted {
            replies: Mutex::new(VecDeque::from([
                ok(
                    json!({"id":"r2","output":[{"arguments":"{}","call_id":"b2","id":"fc2","name":"dup","type":"function_call"}]}),
                ),
                ok(json!({"id":"r3","output":[]})),
            ])),
            sent: Mutex::new(Vec::new()),
        };
        struct PerCall {
            seen: Mutex<Vec<String>>,
        }
        impl Resolver for PerCall {
            async fn resolve(&self, _name: &str, _arguments: &str) -> Resolution {
                Err(FactoryError::new(
                    "resolve must not be used for per-call routing",
                ))
            }
            async fn resolve_for_call(
                &self,
                _round: usize,
                call_id: &str,
                _name: &str,
                _arguments: &str,
            ) -> Resolution {
                self.seen.lock().unwrap().push(call_id.to_owned());
                Ok(Some(Ok(json!({"seen": call_id}))))
            }
        }
        let resolver = PerCall {
            seen: Mutex::new(Vec::new()),
        };
        let steps = run_classified(
            |wire| provider.send(wire),
            &wire(),
            ok(json!({"id":"r1","output":[{"arguments":"{}","call_id":"a1","id":"fc1","name":"dup","type":"function_call"}]})),
            &resolver,
            &["dup"],
        )
        .await
        .unwrap();
        let all: Vec<&Step> = steps.iter().collect();
        let mut ids = Vec::new();
        for step in all {
            for call in &step.calls {
                ids.push(call.call_id.clone());
                assert_eq!(
                    call.result,
                    Ok(json!({"seen": call.call_id.clone()})),
                    "distinct ID must carry its own result"
                );
            }
        }
        assert_eq!(ids, ["a1", "b2"]);
        assert_eq!(
            steps.count(),
            3,
            "two tool rounds and one terminal response"
        );
        assert_eq!(
            steps.terminal().response,
            json!({"id":"r3","output":[]}),
            "full terminal reply is the third scripted response"
        );
        let resent = steps.terminal().request_body["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .map(|item| item["call_id"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            resent,
            ["a1", "b2"],
            "each distinct ID is answered and fed back in its own round"
        );
        let sent = resolver.seen.into_inner().unwrap();
        assert_eq!(sent, ["a1", "b2"]);
    }

    #[tokio::test]
    async fn registered_tool_fails_instead_of_inventing_a_result() {
        let provider = Scripted {
            replies: Mutex::new(VecDeque::new()),
            sent: Mutex::new(Vec::new()),
        };
        let result = run_classified(
            |wire| provider.send(wire),
            &wire(),
            ok(call_reply("c0")),
            &|_: &str, _: &str| Err(FactoryError::new("unavailable registered tool")),
            &["ghost_tool"],
        )
        .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn each_round_is_numbered_from_one() -> Result<(), FactoryError> {
        struct Rounds(Mutex<Vec<usize>>);
        impl Resolver for Rounds {
            async fn resolve(&self, _: &str, _: &str) -> Resolution {
                Ok(None)
            }
            async fn resolve_for_call(
                &self,
                round: usize,
                _: &str,
                _: &str,
                _: &str,
            ) -> Resolution {
                if let Ok(mut seen) = self.0.lock() {
                    seen.push(round);
                }
                Ok(None)
            }
        }
        let provider = Scripted {
            replies: Mutex::new(VecDeque::from([
                ok(call_reply("c1")),
                ok(call_reply("c2")),
                ok(json!({"id":"end","output":[]})),
            ])),
            sent: Mutex::new(Vec::new()),
        };
        let rounds = Rounds(Mutex::new(Vec::new()));
        let wire = wire();
        run_classified(
            |wire| provider.send(wire),
            &wire,
            ok(call_reply("c0")),
            &rounds,
            &["ghost_tool"],
        )
        .await?;
        let seen = rounds.0.lock().map(|seen| seen.clone()).unwrap_or_default();
        assert_eq!(seen, [1, 2, 3]);
        Ok(())
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            cases: proptest::test_runner::Config::default().cases.max(1_000),
            ..proptest::test_runner::Config::default()
        })]
        /// Whichever round the provider or a tool fails in, every earlier
        /// round comes back with the calls it ran, so their history is kept.
        #[test]
        fn a_failure_after_tools_ran_keeps_every_completed_round(
            rounds in 1_usize..=MAX_STEPS,
            fails_at in 0_usize..=MAX_STEPS,
            tool_fails in proptest::bool::ANY,
        ) {
            use std::sync::atomic::{AtomicUsize, Ordering};

            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))?;
            let ran = AtomicUsize::new(0);
            // Replies for rounds after the first; round `fails_at` never arrives
            // or its tool cannot be run.
            let replies: VecDeque<(Value, Value)> = (1..MAX_STEPS)
                .filter(|round| tool_fails || *round < fails_at)
                .map(|round| ok(if round < rounds {
                    call_reply(&format!("c{round}"))
                } else {
                    json!({"id":"end","output":[]})
                }))
                .collect();
            let provider = Scripted { replies: Mutex::new(replies), sent: Mutex::new(Vec::new()) };
            let failing = format!("c{fails_at}");
            struct Tools<'a> { ran: &'a AtomicUsize, failing: Option<&'a str> }
            impl Resolver for Tools<'_> {
                async fn resolve(&self, _: &str, _: &str) -> Resolution {
                    Ok(None)
                }
                async fn resolve_for_call(
                    &self, _: usize, call_id: &str, _: &str, _: &str,
                ) -> Resolution {
                    if self.failing == Some(call_id) {
                        return Err(FactoryError::new("tool backend down"));
                    }
                    self.ran.fetch_add(1, Ordering::Relaxed);
                    Ok(Some(Ok(json!({}))))
                }
            }
            let tools = Tools { ran: &ran, failing: tool_fails.then_some(failing.as_str()) };
            let wire = wire();
            let outcome = runtime.block_on(run_classified(
                |wire| provider.send(wire),
                &wire,
                ok(call_reply("c0")),
                &tools,
                &["ghost_tool"],
            ));
            let kept = match &outcome {
                Ok(steps) => steps.iter().map(|step| step.calls.len()).sum(),
                Err(Error::Continuation { completed, .. }
                    | Error::Resolve { completed: Some(completed), .. }) =>
                    completed.iter().map(|step| step.calls.len()).sum(),
                Err(_) => 0,
            };
            proptest::prop_assert_eq!(kept, ran.load(Ordering::Relaxed));
        }
    }
}
