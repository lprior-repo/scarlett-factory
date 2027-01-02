use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use futures::{Stream, StreamExt, stream};
use rig_agent::agent::{
    AgentBuilder, AgentHook, DispatchAction, DispatchEvent, HookAction, HookContext,
    InvalidToolCallAction, InvalidToolCallContext, InvalidToolCallReason, ModelTurnFinished,
    MultiTurnStreamItem, RetryRequest,
};
use rig_agent::handlers::Handlers;
use rig_agent::run::PromptError;
use rig_core::completion::{CompletionResponse, FinishReason, ProviderCapabilities, Usage};
use rig_core::effect::{Answered, EffectKind, FamilyDescriptor, HandlerDescriptor, HandlerKey};
use rig_core::error::{ErrorKind, ErrorReport};
use rig_core::message::{AssistantContent, Origin, ToolCall as RigCall, ToolFunction, ToolName};
use rig_core::serve::{Dispatch, Reply, Serve};
use rig_core::tool::feedback::TOOL_NOT_EXECUTED_DUE_TO_INVALID_PEER;
use rig_core::tool::{DynamicTool, ToolExecutionError, ToolOutput};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::responses_tool_loop::{Decision, MAX_STEPS, Resolver, ToolCall};
use crate::turn::FactoryError;

pub(super) const MAX_CALLS_PER_ROUND: usize = 128;

type ToolResult = Result<Value, String>;
type Driver = Pin<Box<dyn Stream<Item = Result<DriverEvent, PromptError>> + Send>>;

enum DriverEvent {
    Progress,
    Settled,
}

#[derive(Clone, Debug)]
pub struct PendingCall {
    pub item_id: String,
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}

impl PendingCall {
    fn rig_call(&self) -> Result<AssistantContent, FactoryError> {
        let name = ToolName::new(self.name.clone()).map_err(invalid)?;
        let mut function = ToolFunction::parse(name, &self.arguments);
        if serde_json::from_str::<Value>(&self.arguments).is_err() {
            function.invalid_arguments = Some(self.arguments.clone());
        }
        Ok(AssistantContent::ToolCall(RigCall::from_wire(
            self.call_id.as_str(),
            function,
        )))
    }

    fn answer(self, result: ToolResult) -> ToolCall {
        ToolCall {
            item_id: self.item_id,
            call_id: self.call_id,
            name: self.name,
            arguments: self.arguments,
            result,
        }
    }
}

pub struct ToolRound {
    pub calls: Vec<ToolCall>,
    pub continued: bool,
}

pub enum RoundError {
    Invalid(FactoryError),
    Resolve(FactoryError),
    Suspended,
}

pub struct ToolRun {
    driver: Driver,
    requests: mpsc::Receiver<Request>,
    next: Option<oneshot::Sender<CompletionResponse>>,
    batch: Arc<Mutex<Batch>>,
    model: Model,
    available: Arc<str>,
    settled: bool,
}

#[derive(Default)]
struct Batch {
    calls: Vec<PendingCall>,
    results: HashMap<String, ToolResult>,
    dispatch: Option<PendingCall>,
    skipped: bool,
}

impl Batch {
    fn take_results(&mut self, complete: bool) -> Vec<ToolCall> {
        let mut results = std::mem::take(&mut self.results);
        let skipped = self.skipped && complete;
        std::mem::take(&mut self.calls).into_iter().filter_map(|call| {
            let result = results.remove(&call.call_id).or_else(|| {
                skipped.then(|| Err(TOOL_NOT_EXECUTED_DUE_TO_INVALID_PEER.to_owned()))
            })?;
            Some(call.answer(result))
        }).collect()
    }
}

enum Request {
    Model(oneshot::Sender<CompletionResponse>),
    Admit(oneshot::Sender<bool>),
    Tool(PendingCall, oneshot::Sender<ToolResult>),
}

#[derive(Clone)]
struct Model {
    model: String,
    provider: &'static str,
    tx: mpsc::Sender<Request>,
}

impl Model {
    fn key() -> HandlerKey {
        rig_core::effect::model_key("agent-generation")
    }

    fn reply(
        &self,
        output: &[PendingCall],
        text: &str,
        body: &Value,
    ) -> Result<CompletionResponse, FactoryError> {
        let mut content = Vec::with_capacity(output.len() + usize::from(!text.is_empty()));
        if !text.is_empty() {
            content.push(AssistantContent::text(text));
        }
        let mut ids = HashSet::with_capacity(output.len());
        for call in output {
            if call.call_id.is_empty() || !ids.insert(call.call_id.as_str()) {
                return Err(FactoryError::new("Invalid or duplicate provider tool call ID"));
            }
            content.push(call.rig_call()?);
        }
        let mut origin = Origin::new(self.provider, self.provider, self.model.as_str());
        origin.response_id = body["id"].as_str().map(str::to_owned);
        let usage = &body["usage"];
        let usage = Usage::default()
            .input_tokens(usage["input_tokens"].as_u64())
            .output_tokens(usage["output_tokens"].as_u64())
            .total_tokens(usage["total_tokens"].as_u64());
        let reason = if output.is_empty() { FinishReason::Stop } else { FinishReason::ToolCalls };
        Ok(CompletionResponse::new(content, usage, origin, Value::Null).with_finish_reason(reason))
    }
}

impl Serve for Model {
    fn descriptor(&self) -> HandlerDescriptor {
        HandlerDescriptor {
            key: Self::key(),
            family: FamilyDescriptor::Completion {
                model: self.model.as_str().into(),
                capabilities: ProviderCapabilities::default(),
            },
            layers: Vec::new(),
        }
    }

    async fn serve(&self, kind: EffectKind, _: Dispatch) -> Reply {
        if !matches!(kind, EffectKind::Completion { .. }) {
            return Reply::Outcome(Err(closed()));
        }
        let (reply, receive) = oneshot::channel();
        if self.tx.send(Request::Model(reply)).await.is_err() {
            return Reply::Outcome(Err(closed()));
        }
        Reply::Outcome(receive.await.map(|body| Answered::Completion(Arc::new(body)))
            .map_err(|_| closed()))
    }
}

struct Hooks {
    batch: Arc<Mutex<Batch>>,
    tx: mpsc::Sender<Request>,
    available: Arc<str>,
}

impl AgentHook for Hooks {
    async fn on_model_turn_finished(
        &self,
        _: &HookContext,
        _: ModelTurnFinished<'_>,
    ) -> HookAction<RetryRequest> {
        let (reply, receive) = oneshot::channel();
        if self.tx.send(Request::Admit(reply)).await.is_ok() && matches!(receive.await, Ok(true)) {
            HookAction::Continue
        } else {
            HookAction::stop("Tool round not admitted")
        }
    }

    async fn on_dispatch(&self, _: &HookContext, event: DispatchEvent<'_>) -> DispatchAction {
        let Some(name) = event.tool_name() else { return DispatchAction::Proceed };
        let Some(id) = event.call_id.and_then(|id| id.provider()) else {
            return DispatchAction::stop("Missing provider tool call identity");
        };
        let Ok(mut batch) = self.batch.lock() else {
            return DispatchAction::stop("Tool round unavailable");
        };
        let call = batch.calls.iter().find(|call| call.call_id == id.as_str() && call.name == name);
        if batch.dispatch.is_some() || call.is_none() {
            return DispatchAction::stop("Invalid tool dispatch identity");
        }
        batch.dispatch = call.cloned();
        DispatchAction::Proceed
    }

    async fn on_invalid_tool_call(
        &self,
        _: &HookContext,
        event: &InvalidToolCallContext,
    ) -> Option<InvalidToolCallAction> {
        let Some(id) = event.tool_call_id.as_ref().and_then(|id| id.provider()) else {
            return Some(InvalidToolCallAction::stop("Missing provider tool call identity"));
        };
        let reason = match &event.reason {
            InvalidToolCallReason::MalformedArguments { .. } => "Invalid JSON tool arguments".into(),
            _ => unknown_tool_message(&event.tool_name, &self.available),
        };
        let Ok(mut batch) = self.batch.lock() else {
            return Some(InvalidToolCallAction::stop("Tool round unavailable"));
        };
        batch.results.insert(id.as_str().to_owned(), Err(reason.clone()));
        batch.skipped = true;
        Some(InvalidToolCallAction::skip(reason))
    }
}

fn tool(
    name: &str,
    defs: &[Value],
    tx: &mpsc::Sender<Request>,
    batch: &Arc<Mutex<Batch>>,
) -> Result<DynamicTool, FactoryError> {
    let definition = defs.iter().find(|def| def["name"] == name);
    let description = definition.and_then(|def| def["description"].as_str()).unwrap_or_default();
    let schema = definition.and_then(|def| def.get("parameters").or_else(|| def.get("input_schema")))
        .map_or_else(|| json!({"type":"object"}), Value::clone);
    let tool_name = ToolName::new(name).map_err(invalid)?;
    let name = name.to_owned();
    let tx = tx.clone();
    let batch = Arc::clone(batch);
    Ok(DynamicTool::new(tool_name, description, schema, move |_| {
        let call = batch.lock().ok().and_then(|mut batch| batch.dispatch.take())
            .filter(|call| call.name == name);
        let tx = tx.clone();
        Box::pin(async move {
            let call = call.ok_or_else(|| ToolExecutionError::cancelled("Missing tool dispatch"))?;
            let (reply, receive) = oneshot::channel();
            tx.send(Request::Tool(call, reply)).await
                .map_err(|_| ToolExecutionError::cancelled("Tool run closed"))?;
            receive.await.map_err(|_| ToolExecutionError::cancelled("Tool run closed"))?
                .map(ToolOutput::json).map_err(ToolExecutionError::other)
        })
    }))
}

impl ToolRun {
    pub fn new(
        model: &str,
        provider: &'static str,
        prompt: &str,
        definitions: &[Value],
        available: &[&str],
        first_round: usize,
        streaming: bool,
    ) -> Result<Self, FactoryError> {
        if !(1..=MAX_STEPS).contains(&first_round) || available.len() > MAX_CALLS_PER_ROUND {
            return Err(FactoryError::new("Invalid tool run bounds"));
        }
        let (tx, requests) = mpsc::channel(1);
        let model = Model { model: model.to_owned(), provider, tx: tx.clone() };
        let handlers = Handlers::default();
        handlers.register(Model::key(), model.clone()).map_err(invalid)?;
        let batch = Arc::new(Mutex::new(Batch::default()));
        let mut builder = AgentBuilder::over_handlers(handlers, "agent-generation", Model::key());
        for name in available {
            builder = builder.tool(tool(name, definitions, &tx, &batch)?);
        }
        let available: Arc<str> = available.join(", ").into();
        let runner = builder.add_hook(Hooks {
            batch: Arc::clone(&batch),
            tx,
            available: Arc::clone(&available),
        }).prompt(prompt).tool_concurrency(1).max_turns(MAX_STEPS + 1 - first_round);
        let driver: Driver = if streaming {
            Box::pin(runner.stream().map(|event| event.map(|event| match event {
                MultiTurnStreamItem::FinalResponse(_) => DriverEvent::Settled,
                _ => DriverEvent::Progress,
            })))
        } else {
            Box::pin(stream::once(async move { runner.run().await.map(|_| DriverEvent::Settled) }))
        };
        Ok(Self { driver, requests, next: None, batch, model, available, settled: false })
    }

    pub async fn round(
        &mut self,
        round: usize,
        calls: Vec<PendingCall>,
        text: &str,
        response: &Value,
        resolver: &impl Resolver,
    ) -> Result<ToolRound, RoundError> {
        if calls.len() > MAX_CALLS_PER_ROUND {
            return Err(RoundError::Invalid(FactoryError::new("Too many provider tool calls")));
        }
        let model = self.model.reply(&calls, text, response).map_err(RoundError::Invalid)?;
        *self.batch.lock().map_err(|_| RoundError::Invalid(invalid(closed())))? = Batch {
            calls, ..Batch::default()
        };
        let reply = match self.next.take() {
            Some(reply) => reply,
            None => match self.poll_request().await? {
                Some(Request::Model(reply)) => reply,
                _ => return Err(RoundError::Invalid(invalid(closed()))),
            },
        };
        reply.send(model).map_err(|_| RoundError::Invalid(invalid(closed())))?;
        let continued = self.finish_round(round, resolver).await?;
        let mut batch = self.batch.lock().map_err(|_| RoundError::Invalid(invalid(closed())))?;
        if !batch.skipped && batch.results.len() != batch.calls.len() {
            return Err(RoundError::Invalid(invalid(closed())));
        }
        let calls = batch.take_results(true);
        Ok(ToolRound { calls, continued })
    }

    pub(super) fn take_settled_calls(&mut self) -> Vec<ToolCall> {
        let mut batch = match self.batch.lock() {
            Ok(batch) => batch,
            Err(poisoned) => poisoned.into_inner(),
        };
        batch.take_results(false)
    }

    pub async fn finish(
        &mut self,
        round: usize,
        text: &str,
        response: &Value,
        resolver: &impl Resolver,
    ) -> Result<(), RoundError> {
        let terminal = self.round(round, Vec::new(), text, response, resolver).await?;
        if terminal.continued || !terminal.calls.is_empty() || !self.settled {
            return Err(RoundError::Invalid(FactoryError::new("Agent tool run did not settle its final response")));
        }
        Ok(())
    }

    async fn finish_round(&mut self, round: usize, resolver: &impl Resolver) -> Result<bool, RoundError> {
        for _ in 0..MAX_CALLS_PER_ROUND + 2 {
            match self.poll_request().await? {
                None => return Ok(false),
                Some(Request::Model(reply)) => {
                    self.next = Some(reply);
                    return Ok(true);
                }
                Some(Request::Admit(reply)) => {
                    let suspended = self.batch.lock().map_err(|_| RoundError::Invalid(invalid(closed())))?
                        .calls.iter().any(|call| matches!(resolver.decision(round, &call.call_id, &call.name, &call.arguments), Decision::Suspend));
                    reply.send(!suspended).map_err(|_| RoundError::Invalid(invalid(closed())))?;
                    if suspended { return Err(RoundError::Suspended); }
                }
                Some(Request::Tool(call, reply)) => {
                    self.answer_tool(round, resolver, call, reply).await?;
                }
            }
        }
        Err(RoundError::Invalid(FactoryError::new("Tool round exceeded its dispatch bound")))
    }

    async fn answer_tool(
        &mut self,
        round: usize,
        resolver: &impl Resolver,
        call: PendingCall,
        reply: oneshot::Sender<ToolResult>,
    ) -> Result<(), RoundError> {
        let (result, checkpoint) = match resolver.decision(round, &call.call_id, &call.name, &call.arguments) {
            Decision::Deny(reason) => (Err(reason.to_owned()), false),
            Decision::Suspend => return Err(RoundError::Suspended),
            Decision::Execute => match resolver.resolve_for_call(round, &call.call_id, &call.name, &call.arguments)
                .await.map_err(RoundError::Resolve)? {
                Some(result) => (result, true),
                None => (Err(unknown_tool_message(&call.name, &self.available)), false),
            },
        };
        self.batch.lock().map_err(|_| RoundError::Invalid(invalid(closed())))?
            .results.insert(call.call_id.clone(), result.clone());
        if checkpoint {
            resolver.checkpoint_result(round, &call, &result).await.map_err(RoundError::Resolve)?;
        }
        reply.send(result).map_err(|_| RoundError::Invalid(invalid(closed())))
    }

    async fn poll_request(&mut self) -> Result<Option<Request>, RoundError> {
        loop {
            tokio::select! {
                biased;
                request = self.requests.recv() => return Ok(request),
                item = self.driver.next() => match item {
                    Some(Ok(DriverEvent::Progress)) => (),
                    Some(Ok(DriverEvent::Settled)) => self.settled = true,
                    Some(Err(PromptError::MaxTurns { .. })) => return Ok(None),
                    None if self.settled => return Ok(None),
                    None => return Err(RoundError::Invalid(FactoryError::new("Agent tool run ended without a final response"))),
                    Some(Err(error)) => return Err(RoundError::Invalid(invalid(error))),
                }
            }
        }
    }
}

fn invalid(error: impl std::fmt::Display) -> FactoryError {
    FactoryError::new(format!("Agent tool run: {error}"))
}

fn closed() -> ErrorReport {
    ErrorReport::new(ErrorKind::Cancelled, "Agent tool run closed")
}

fn unknown_tool_message(name: &str, available: &str) -> String {
    format!("Tool \"{name}\" not found. Available tools: {available}. Call tools by their exact name only — never add prefixes, namespaces, or colons.")
}
