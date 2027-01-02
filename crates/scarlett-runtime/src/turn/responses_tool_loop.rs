use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::provider::WireRequest;
use super::rig_agent_loop::MAX_CALLS_PER_ROUND;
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
        completed: Vec<Step>,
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

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolCall {
    pub item_id: String,
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    pub result: Result<Value, String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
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

    pub fn prepend(&mut self, prefix: Vec<Step>) {
        let mut prefix = prefix.into_iter();
        if let Some(head) = prefix.next() {
            let prior_head = std::mem::replace(&mut self.head, head);
            self.rest.splice(..0, prefix.chain(std::iter::once(prior_head)));
        }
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

    fn checkpoint_result(
        &self,
        _round: usize,
        _call: &PendingCall,
        _result: &Result<Value, String>,
    ) -> impl Future<Output = Result<(), FactoryError>> + Send {
        std::future::ready(Ok(()))
    }

    fn first_round(&self) -> usize {
        1
    }

    fn decision(&self, _round: usize, _id: &str, _name: &str, _arguments: &str) -> Decision<'_> {
        Decision::Execute
    }
}

pub async fn run_classified<F>(
    mut send: impl FnMut(WireRequest) -> F + Send,
    wire: &WireRequest,
    first: (Value, Value),
    resolve: &impl Resolver,
    available: &[&str],
) -> Result<Steps, Error>
where
    F: Future<Output = Result<(WireRequest, (Value, Value)), FactoryError>> + Send,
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
        let next = continued.then(|| append_turn(&step.request_body, &step.calls)).transpose();
        completed.push(step);
        let Some(next) = next.map_err(|error| provider_failure(error, &mut completed))? else { break };
        let request = WireRequest { path: wire.path.clone(), headers: wire.headers.clone(), body: next };
        (body, response) = match send(request).await {
            Ok((sent, response)) => (sent.body, response),
            Err(error) => return Err(provider_failure(error, &mut completed)),
        };
    }
    finish_steps(completed).ok_or_else(|| FactoryError::new("Provider loop produced no steps").into())
}

fn finish_steps(completed: Vec<Step>) -> Option<Steps> {
    let mut iter = completed.into_iter();
    Some(Steps::new(iter.next()?, iter.collect()))
}

fn provider_failure(error: FactoryError, completed: &mut Vec<Step>) -> Error {
    match finish_steps(std::mem::take(completed)) {
        Some(completed) => Error::Continuation { error, completed: Box::new(completed) },
        None => Error::Step(error),
    }
}

fn completion_status(item: &Value) -> bool {
    item.get("status").is_none_or(|status| status == "completed")
}

fn completed_calls(response: &Value) -> Result<Vec<PendingCall>, FactoryError> {
    let incomplete = || FactoryError::new("Provider did not complete the tool round");
    if !completion_status(response)
        || response.get("incomplete_details").is_some_and(|details| !details.is_null())
    {
        return Err(incomplete());
    }
    let mut calls = Vec::new();
    for item in function_calls(response) {
        if calls.len() == MAX_CALLS_PER_ROUND {
            return Err(FactoryError::new("Too many provider tool calls"));
        }
        if !completion_status(item) {
            return Err(incomplete());
        }
        calls.push(parse_call(item)?);
    }
    Ok(calls)
}

fn keep_settled(run: &mut ToolRun, mut step: Step, completed: &mut Vec<Step>) {
    step.calls = run.take_settled_calls();
    if !step.calls.is_empty() {
        completed.push(step);
    }
}

async fn settle_round(
    run: &mut ToolRun,
    mut step: Step,
    resolver: &impl Resolver,
    round: usize,
    completed: &mut Vec<Step>,
) -> Result<(Step, bool), Error> {
    let calls = completed_calls(&step.response).map_err(|error| provider_failure(error, completed))?;
    let text = step.response["output"].as_array().into_iter().flatten()
        .flat_map(|item| item["content"].as_array().into_iter().flatten())
        .filter_map(|part| part["text"].as_str()).collect::<String>();
    match run.round(round, calls, &text, &step.response, resolver).await {
        Ok(result) => {
            step.calls = result.calls;
            Ok((step, result.continued))
        }
        Err(RoundError::Suspended) => Err(Error::Suspended {
            step: Box::new(step), round, completed: std::mem::take(completed),
        }),
        Err(RoundError::Invalid(error)) => {
            keep_settled(run, step, completed);
            Err(provider_failure(error, completed))
        }
        Err(RoundError::Resolve(error)) => {
            keep_settled(run, step, completed);
            Err(Error::Resolve {
                error,
                completed: finish_steps(std::mem::take(completed)).map(Box::new),
            })
        }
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
        async fn send(&self, request: WireRequest) -> Result<(WireRequest, (Value, Value)), FactoryError> {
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
                .map(|reply| (request, reply))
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
    async fn unknown_tool_skips_valid_peers_and_resends_ordered_diagnostics() -> Result<(), FactoryError> {
        let provider = Scripted {
            replies: Mutex::new(VecDeque::from([ok(json!({"id":"recovered","output":[]}))])),
            sent: Mutex::new(Vec::new()),
        };
        let mut first = call_reply("unknown");
        first["output"].as_array_mut().ok_or_else(|| FactoryError::new("missing fixture tool calls"))?.insert(0, json!({
            "type":"function_call","id":"fc_valid","call_id":"valid","name":"known","arguments":"{}"
        }));
        let invoked = Mutex::new(Vec::new());
        run_classified(
            |wire| provider.send(wire), &wire(), ok(first),
            &|name: &str, _: &str| {
                invoked.lock().map_err(|error| FactoryError::new(error.to_string()))?.push(name.to_owned());
                Ok(Some(Ok(json!({"ran":true}))))
            },
            &["known"],
        ).await?;
        assert!(invoked.lock().map_err(|error| FactoryError::new(error.to_string()))?.is_empty());
        let sent = provider.sent.lock().map_err(|error| FactoryError::new(error.to_string()))?;
        assert_eq!(sent.len(), 1);
        let outputs: Vec<_> = sent[0]["input"].as_array().ok_or_else(|| FactoryError::new("missing input array"))?.iter()
            .filter(|item| item["type"] == "function_call_output").collect();
        assert_eq!(outputs, [
            &json!({"type":"function_call_output","call_id":"valid","output":
                json!({"error":"Tool not executed because another tool call in the same assistant turn was invalid."}).to_string()}),
            &json!({"type":"function_call_output","call_id":"unknown","output":
                json!({"error":"Tool \"ghost_tool\" not found. Available tools: known. Call tools by their exact name only — never add prefixes, namespaces, or colons."}).to_string()}),
        ]);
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
    async fn malformed_batch_does_not_execute_an_earlier_tool() -> Result<(), Box<dyn std::error::Error>> {
        let invoked = Mutex::new(Vec::new());
        let first = json!({"output":[
            {"type":"function_call","id":"item1","call_id":"call1","name":"good","arguments":"{}"},
            {"type":"function_call","id":"item2","call_id":"call2","name":"bad"}
        ]});
        let result = run_classified(
            |wire| async move { Ok((wire, (json!({"output":[]}), json!({})))) },
            &wire(), ok(first),
            &|name: &str, _: &str| {
                invoked.lock().map_err(|error| FactoryError::new(error.to_string()))?.push(name.to_owned());
                Ok(Some(Ok(json!({"done":true}))))
            },
            &["good", "bad"],
        ).await;
        assert!(result.is_err());
        assert!(invoked.lock().map_err(|error| FactoryError::new(error.to_string()))?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn malformed_arguments_are_answered_without_executing_the_tool() -> Result<(), FactoryError> {
        let provider = Scripted {
            replies: Mutex::new(VecDeque::from([ok(json!({"id":"final","output":[{"type":"message","content":[{"type":"output_text","text":"Recovered"}]}]}))])),
            sent: Mutex::new(Vec::new()),
        };
        let mut first = call_reply("invalid");
        first["output"][0]["arguments"] = json!("{broken");
        let invoked = std::sync::atomic::AtomicBool::new(false);
        let steps = run_classified(
            |wire| provider.send(wire),
            &wire(),
            ok(first),
            &|_: &str, _: &str| {
                invoked.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(Some(Ok(json!({"unsafe":true}))))
            },
            &["ghost_tool"],
        ).await?;
        assert!(!invoked.load(std::sync::atomic::Ordering::SeqCst));
        let sent = provider.sent.lock().map_err(|error| FactoryError::new(error.to_string()))?;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["input"][2], json!({
            "type":"function_call_output","call_id":"invalid","output":"{\"error\":\"Invalid JSON tool arguments\"}"
        }));
        let projected = crate::turn::responses_tool_projection::project(&steps,
            &crate::turn::responses_tool_projection::Context {
                model_id: "gpt-4o-mini", user_text: "hi", created_at: "2027-01-01T00:00:00Z",
                timestamp: 0, run_id: "run-fixture", message_id: "message-fixture", estimate: None,
            })?;
        assert_eq!(projected["text"], "Recovered");
        let invocation = &projected["messages"][1]["content"]["parts"][0]["toolInvocation"];
        assert_eq!(invocation["toolCallId"], "invalid");
        assert_eq!(invocation["state"], "output-error");
        assert_eq!(invocation["errorText"], "Invalid JSON tool arguments");
        assert_eq!(invocation.get("args"), Some(&Value::Null));
        assert_eq!(invocation["rawArgs"], "{broken");
        assert_eq!(projected["steps"][0]["response"]["body"]["output"][0]["arguments"], "{broken");
        Ok(())
    }

    #[tokio::test]
    async fn streamed_tool_run_settles_the_final_model_response() -> Result<(), String> {
        let mut run = ToolRun::new("gpt-4o-mini", "openai", "prompt", &[], &["ghost_tool"], 1, true)
            .map_err(|x| x.to_string())?;
        let call = PendingCall { item_id:"item".into(), call_id:"call".into(), name:"ghost_tool".into(), arguments:"{}".into() };
        let resolver = |_: &str, _: &str| Ok(Some(Ok(json!({"done":true}))));
        let settled = async {
            let first = run.round(1, vec![call], "", &json!({"id":"first"}), &resolver).await
                .map_err(|_| "tool round failed".to_owned())?;
            assert!(first.continued);
            assert_eq!(first.calls[0].result, Ok(json!({"done":true})));
            run.finish(2, "Completed", &json!({"id":"final"}), &resolver).await
                .map_err(|_| "final response did not settle".to_owned())
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), settled).await.map_err(|_| "tool run timed out".to_owned())?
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
    async fn same_name_calls_with_distinct_ids_resolve_per_call_across_rounds() -> Result<(), Box<dyn std::error::Error>> {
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
                self.seen.lock().map_err(|error| FactoryError::new(error.to_string()))?.push(call_id.to_owned());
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
        .map_err(|error| format!("tool loop failed: {error:?}"))?;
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
            .ok_or("missing terminal request input")?
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .map(|item| item["call_id"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            resent,
            ["a1", "b2"],
            "each distinct ID is answered and fed back in its own round"
        );
        let sent = resolver.seen.into_inner().map_err(|error| error.to_string())?;
        assert_eq!(sent, ["a1", "b2"]);
        Ok(())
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
        #[test]
        fn a_failure_after_tools_ran_keeps_ordered_call_results(
            fails_at in 1_usize..MAX_STEPS,
            failure in 0_u8..6,
        ) {
            let runtime = tokio::runtime::Builder::new_current_thread().build()
                .map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))?;
            let mut replies = VecDeque::new();
            for round in 1..=fails_at {
                if round == fails_at && failure == 0 { break; }
                let mut reply = call_reply(&format!("c{round}"));
                let mut peer = call_reply(&format!("peer{round}"))["output"][0].take();
                if round == fails_at {
                    if failure == 1 { peer.as_object_mut().ok_or_else(|| proptest::test_runner::TestCaseError::fail("expected call object"))?.remove("arguments"); }
                    if failure == 2 { peer["call_id"] = json!(format!("c{round}")); }
                    if failure == 3 { peer["status"] = json!("incomplete"); }
                }
                reply["output"].as_array_mut().ok_or_else(|| proptest::test_runner::TestCaseError::fail("expected output array"))?.push(peer);
                replies.push_back(ok(reply));
            }
            let provider = Scripted { replies: Mutex::new(replies), sent: Mutex::new(Vec::new()) };
            struct Tools<'a> { ran: &'a Mutex<Vec<String>>, failing: String, failure: u8 }
            impl Resolver for Tools<'_> {
                async fn resolve(&self, _: &str, _: &str) -> Resolution { Ok(None) }
                async fn resolve_for_call(&self, _: usize, id: &str, _: &str, _: &str) -> Resolution {
                    if self.failure == 4 && self.failing == id { return Err(FactoryError::new("tool backend down")); }
                    self.ran.lock().map_err(|error| FactoryError::new(error.to_string()))?.push(id.to_owned());
                    Ok(Some(Ok(json!({"ran":id}))))
                }
                async fn checkpoint_result(&self, _: usize, call: &PendingCall, _: &Result<Value, String>) -> Result<(), FactoryError> {
                    if self.failure == 5 && self.failing == call.call_id { return Err(FactoryError::new("checkpoint unavailable")); }
                    Ok(())
                }
            }
            let ran = Mutex::new(Vec::new());
            let tools = Tools { ran: &ran, failing: format!("peer{fails_at}"), failure };
            let outcome = runtime.block_on(run_classified(
                |wire| provider.send(wire), &wire(), ok(call_reply("c0")), &tools, &["ghost_tool"],
            ));
            let completed = match outcome {
                Err(Error::Continuation { completed, .. } | Error::Resolve { completed: Some(completed), .. }) => completed,
                other => return Err(proptest::test_runner::TestCaseError::fail(format!("lost completed calls: {other:?}"))),
            };
            let mut ids = vec!["c0".to_owned()];
            for index in 1..fails_at {
                ids.extend([format!("c{index}"), format!("peer{index}")]);
            }
            if failure >= 4 { ids.push(format!("c{fails_at}")); }
            if failure == 5 { ids.push(format!("peer{fails_at}")); }
            let calls: Vec<_> = completed.iter().flat_map(|step| &step.calls).collect();
            proptest::prop_assert_eq!(&*ran.lock().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))?, &ids);
            proptest::prop_assert_eq!(calls.len(), ids.len());
            for (call, id) in calls.into_iter().zip(ids) {
                proptest::prop_assert_eq!(&call.call_id, &id);
                proptest::prop_assert_eq!(&call.result, &Ok(json!({"ran":id})));
            }
            proptest::prop_assert_eq!(provider.sent.lock().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))?.len(), fails_at);
        }
    }
}
