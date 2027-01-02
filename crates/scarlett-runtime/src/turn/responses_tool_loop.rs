use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::provider::WireRequest;
pub use super::rig_agent_loop::{PendingCall, RoundError, ToolRun};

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

pub async fn run_classified<F>(
    send: impl Fn(WireRequest) -> F + Send,
    wire: &WireRequest,
    first: (Value, Value),
    resolve: &impl Resolver,
    available: &[&str],
) -> Result<Steps, Error>
where
    F: Future<Output = Result<(Value, Value), FactoryError>> + Send,
{
    let model = wire.body["model"].as_str().ok_or_else(|| FactoryError::new("Missing model"))?;
    let defs = wire.body["tools"].as_array().map_or(&[][..], Vec::as_slice);
    let start = resolve.first_round();
    let mut run = ToolRun::new(model, "openai", "Agent request", defs, available, start, false)?;
    let mut body = wire.body.clone();
    let mut response = first;
    let mut completed = Vec::new();
    for round in start..=MAX_STEPS {
        let step = Step { request_body: body, response: response.0, headers: response.1, calls: Vec::new() };
        let (step, continued) = settle_round(&mut run, step, resolve, round, &mut completed).await?;
        let next = if continued { Some(append_turn(&step.request_body, &step.calls)?) } else { None };
        completed.push(step);
        let Some(next) = next else { break };
        body = next;
        response = match send(WireRequest { path: wire.path.clone(), headers: wire.headers.clone(), body: body.clone() }).await {
            Ok(response) => response,
            Err(error) => return Err(match finish_steps(completed) {
                Some(completed) => Error::Continuation { error, completed: Box::new(completed) },
                None => Error::Step(error),
            }),
        };
    }
    finish_steps(completed).ok_or_else(|| FactoryError::new("Provider loop produced no steps").into())
}

fn finish_steps(completed: Vec<Step>) -> Option<Steps> {
    let mut iter = completed.into_iter();
    Some(Steps::new(iter.next()?, iter.collect()))
}

async fn settle_round(
    run: &mut ToolRun,
    mut step: Step,
    resolver: &impl Resolver,
    round: usize,
    completed: &mut Vec<Step>,
) -> Result<(Step, bool), Error> {
    let calls = function_calls(&step.response).map(parse_call).collect::<Result<Vec<_>, _>>()?;
    let text = step.response["output"].as_array().into_iter().flatten()
        .flat_map(|item| item["content"].as_array().into_iter().flatten())
        .filter_map(|part| part["text"].as_str()).collect::<String>();
    match run.round(round, calls, &text, &step.response, resolver).await {
        Ok(result) => {
            step.calls = result.calls;
            Ok((step, result.continued))
        }
        Err(RoundError::Suspended) => Err(Error::Suspended { step: Box::new(step), round }),
        Err(RoundError::Invalid(error)) => Err(Error::Step(error)),
        Err(RoundError::Resolve(error)) => Err(Error::Resolve {
            error,
            completed: finish_steps(std::mem::take(completed)).map(Box::new),
        }),
    }
}

fn parse_call(item: &Value) -> Result<PendingCall, FactoryError> {
    let field = |key: &str| item[key].as_str().map(str::to_owned)
        .ok_or_else(|| FactoryError::new(format!("function_call without {key}")));
    Ok(PendingCall { item_id: field("id")?, call_id: field("call_id")?, name: field("name")?, arguments: field("arguments")? })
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
