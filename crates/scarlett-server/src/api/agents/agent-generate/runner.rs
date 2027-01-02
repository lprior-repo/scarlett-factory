#![forbid(unsafe_code)]

use std::future::Future;
use std::pin::Pin;

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::super::browser;
use super::super::agent_knowledge_context;
use super::super::agent_lifecycle_runtime::{Claim, Journal};
use super::super::knowledge_binding;
use super::super::native_json;
use super::approval;
use super::call_funding;
use super::code_agent::code_agent_stream_error;
use super::completion::invalid_request;
use super::follow_up;
use super::memory::{self, Memory};
use super::openai;
use super::queue;
use super::request::{self, Turns, active_tool_definitions, parse_turns, provider_request};
use super::response_text;
use super::route;
use super::scoring;
use super::stream;
use super::task_wire;
use super::text_completion;
use super::{
    AgentProvider, BuilderStore, ChatProvider, NO_MODEL_ERROR, OBSERVATIONAL_MEMORY_THREAD_ERROR,
    RESERVED_QUEUE_THREAD_ERROR, ToolPolicy, missing_key_response, native_unavailable,
    provider_status_error, provider_transport_error, queue_reserved, received_type, tool_run_result, unavailable,
};
use scarlett_runtime::pg::memory_api::MemoryScope;
use scarlett_runtime::turn::provider_endpoint as provider;
use scarlett_runtime::turn::responses_tool_loop;
use scarlett_runtime::turn::turn_wire::WireKind;

fn initial_stream_retries(agent: &Value, model: &str, overridden: bool) -> u64 {
    if overridden {
        return 0;
    }
    let Some((provider, model_id)) = model.split_once('/') else {
        return 0;
    };
    agent["modelList"].as_array().into_iter().flatten()
        .filter(|entry| entry["enabled"] != false)
        .find(|entry| {
            let config = entry.get("model").map_or(*entry, |model| model);
            config["provider"] == provider && config["modelId"] == model_id
        })
        .and_then(|entry| entry["maxRetries"].as_u64())
        .map_or(0, |count| count.min(10))
}

pub(super) async fn execute(
    job: queue::Generation,
    scheduled: Option<queue::Scheduled>,
    reservation: Option<approval::Reservation>,
) -> Response {
    let queue::Generation {
        storage,
        browser,
        browser_scope,
        auth,
        scope,
        judge,
        #[cfg(test)]
        endpoint_override,
        headers,
        agent_id,
        agent,
        stored_model,
        tool_policy,
        input,
        run_id,
        is_stream,
        mut resume,
        funding_scope,
        stop_when,
        on_suspended,
    } = job;
    let agent_id = agent_id.as_str();
    let cache_ttl = match super::response_cache::ttl(&input) {
        Ok(ttl) => ttl,
        Err(error) => return invalid_request(&headers, "responseCache", error),
    };
    let cache_eligible = !is_stream && resume.is_none() && scheduled.is_none()
        && reservation.is_none() && input.get("memory").is_none();
    let pacing = if is_stream {
        match super::stream_pacing::Pacing::parse(&input) {
            Ok(pacing) => pacing,
            Err(error) => return invalid_request(&headers, "smoothStream", error),
        }
    } else {
        None
    };
    let batching = if is_stream {
        match super::stream_batch::StreamBatch::parse(&input) {
            Ok(batching) => batching,
            Err(error) => return invalid_request(&headers, "batchStream", error),
        }
    } else {
        None
    };
    let thread_target = input
        .get("memory")
        .and_then(Value::as_object)
        .and_then(|memory| memory.get("thread"))
        .map(|thread| thread.get("id").filter(|id| id.is_string()).map_or(thread, |id| id));
    if thread_target
        .and_then(Value::as_str)
        .is_some_and(queue_reserved)
    {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error": RESERVED_QUEUE_THREAD_ERROR}),
            &headers,
        );
    }
    if input
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|message| message.get("content").and_then(Value::as_array))
        .flatten()
        .any(|part| part.get("type").and_then(Value::as_str) == Some("function_call"))
    {
        return native_unavailable(&headers);
    }
    let turns = match parse_turns(&input) {
        Turns::Native(turns) => turns,
        Turns::Invalid => return invalid_request(&headers, "messages", "Invalid input"),
        Turns::EmptyMessages => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Argument \"messages\" is required"}),
                &headers,
            );
        }
        Turns::Failed(message) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":message}),
                &headers,
            );
        }
    };
    if let Some(active) = input.get("activeTools").filter(|active| !active.is_array()) {
        return invalid_request(
            &headers,
            "activeTools",
            &format!(
                "Invalid input: expected array, received {}",
                received_type(active)
            ),
        );
    }
    let Some((active, tools)) = active_tool_definitions(&input, &agent, tool_policy) else {
        return unavailable(&headers);
    };
    let model = match input.get("model") {
        None => stored_model.as_deref().unwrap_or(""),
        Some(model) => match model.as_str() {
            Some(model) => model,
            None => {
                return invalid_request(
                    &headers,
                    "model",
                    &format!(
                        "Invalid input: expected string, received {}",
                        received_type(model)
                    ),
                );
            }
        },
    };
    if model.is_empty() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":NO_MODEL_ERROR}),
            &headers,
        );
    }
    let Some((provider_name, model_id)) = model.split_once('/').filter(|(_, id)| !id.is_empty())
    else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":format!(
                "[Agent:{}] - Failed to resolve model configuration",
                agent["name"].as_str().unwrap_or_default()
            )}),
            &headers,
        );
    };
    #[cfg(test)]
    let endpoint_override = endpoint_override.as_ref().map(|ext| &ext.0);
    #[cfg(test)]
    let key_override = endpoint_override.map(|ext| ext.key.as_str());
    #[cfg(not(test))]
    let key_override = None;
    let route = match route::Route::resolve(
        &storage,
        &auth.user_id,
        provider_name,
        key_override.is_some(),
        &headers,
    )
    .await
    {
        Ok(Some(route)) => route,
        Ok(None) => {
            if key_override.is_none()
                && let Some(response) = missing_key_response(
                    provider_name,
                    model,
                    agent_id,
                    model_id,
                    is_stream,
                    &turns,
                    &run_id,
                    &headers,
                )
            {
                return response;
            }
            return match super::super::scarlett_model_dispatch::unknown_provider_error(
                provider_name,
                model,
            ) {
                Some((status, error)) => native_json(status, json!({"error":error}), &headers),
                None => native_unavailable(&headers),
            };
        }
        Err(response) => return response,
    };
    let provider = route.provider();
    if input
        .get("requireToolApproval")
        .is_some_and(|v| !v.is_boolean())
    {
        return invalid_request(&headers, "requireToolApproval", "Expected a boolean");
    }
    if let Some(state) = &resume
        && state
            .calls
            .iter()
            .any(|call| !tools.iter().any(|tool| tool["name"] == call["toolName"]))
    {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":"Tool no longer available"}),
            &headers,
        );
    }
    let approval = approval::Gate::new(
        &storage.pool,
        &auth.user_id,
        agent_id,
        &run_id,
        model,
        &input,
        &agent,
        &tools,
        resume.as_ref(),
        &scope,
    );
    let system = match request::instructions(&input, &agent) {
        Ok(texts) => texts,
        Err(error) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error}),
                &headers,
            );
        }
    };
    let instructions: Vec<&str> = system.iter().map(|entry| entry.text.as_ref()).collect();
    let browser_runtime = browser.filter(|_| {
        tools
            .iter()
            .any(|tool| tool["name"].as_str().and_then(browser::tool_name).is_some())
    });
    let browser = match (browser_runtime, browser_scope.as_ref()) {
        (Some(runtime), Some(scope)) => {
            Some(runtime.tools(scope, agent_id, thread_target.and_then(Value::as_str)))
        }
        (Some(_), None) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":super::super::contract::agent_api::stored_scope::PROJECT_REQUIRED}),
                &headers,
            );
        }
        (None, _) => None,
    };
    let browser_only = browser.is_some()
        && tools
            .iter()
            .all(|tool| tool["name"].as_str().and_then(browser::tool_name).is_some())
        && provider == AgentProvider::Native(WireKind::OpenAi);
    let code_agent_task_tools = agent_id == "code-agent"
        && !tools.is_empty()
        && tools.iter().all(|tool| {
            tool["name"].as_str().is_some_and(|name| {
                task_wire::task_name(name).is_some()
                    || (browser.is_some() && browser::tool_name(name).is_some())
            })
        });
    let task_stream = is_stream
        && code_agent_task_tools
        && input.get("memory").is_some()
        && matches!(provider, AgentProvider::Native(_));
    let code_agent_generate =
        !is_stream && code_agent_task_tools && provider == AgentProvider::Native(WireKind::OpenAi);
    let builder_stream = is_stream
        && agent_id == "workflow-builder"
        && input.get("memory").is_none()
        && (provider == AgentProvider::Native(WireKind::OpenAi)
            || (provider == AgentProvider::Native(WireKind::Anthropic) && !tools.is_empty()))
        && tools.iter().all(|tool| {
            tool["name"]
                .as_str()
                .and_then(super::super::agents::builder_name)
                .is_some()
        });
    let listing_stream = is_stream
        && input.get("memory").is_none()
        && provider == AgentProvider::Native(WireKind::OpenAi)
        && !tools.is_empty()
        && tools.iter().all(|tool| {
            tool["name"].as_str().and_then(super::super::agents::listing_name).is_some()
        });
    if !task_stream
        && !code_agent_generate
        && !(is_stream && code_agent_task_tools)
        && !builder_stream
        && !listing_stream
        && !browser_only
        && !tools.is_empty()
        && (is_stream
            || input.get("memory").is_some()
            || !matches!(provider, AgentProvider::Native(WireKind::OpenAi)))
    {
        return unavailable(&headers);
    }
    if input.get("memory").is_some() && !matches!(provider, AgentProvider::Native(_)) {
        return unavailable(&headers);
    }
    if resume.is_none()
        && let Some(response) = Journal::refuse_used(&storage.pool, &run_id, &scope, &headers).await
    {
        return response;
    }
    let (thread_guard, queued_signal) = match (reservation, scheduled) {
        (Some(reservation), _) => (reservation.start(), None),
        (None, Some(work)) => match work.start(&storage.pool, &scope, &headers, &run_id).await {
            Ok((guard, signal)) => (guard, Some(signal)),
            Err(response) => return response,
        },
        (None, None) => {
            match queue::direct(&storage, &scope, agent_id, &input, &run_id, model, &headers).await
            {
                Ok(guard) => (guard, None),
                Err(response) => return response,
            }
        }
    };
    let cancelled = thread_guard.cancelled();
    let work: Pin<Box<dyn Future<Output = Response> + Send + '_>> = Box::pin(async {
        let mut claim = Claim {
            resume: resume.is_some(),
            pool: &storage.pool,
            agent_id,
            run_id: &run_id,
            owner: &auth.user_id,
            scope: thread_guard.scope(),
            tenant: &scope,
            headers: &headers,
            journal: None,
            cancellation: thread_guard.cancellation_signal(),
        };
        if input.get("memory").is_some() {
            if let Err(response) = claim.take().await {
                return response;
            }
        }
        let memory = if input.get("memory").is_some() {
            let AgentProvider::Native(provider) = provider else {
                return unavailable(&headers);
            };
            let call = memory::Call {
                provider,
                agent_id,
                model_id,
                instructions: &instructions,
                stream: is_stream,
                read_only: memory::read_only_requested(&input["memory"], &agent["memory"]),
            };
            match memory::prepare(
                &storage.pool,
                &auth,
                &scope,
                &input,
                thread_target,
                &call,
                &run_id,
                claim.lease(),
                &turns,
                &headers,
            )
            .await
            {
                Ok(Some(memory)) => Some((memory, call)),
                Ok(None) if agent_id == "code-agent" => None,
                Ok(None) => {
                    claim.release_unused().await;
                    return unavailable(&headers);
                }
                Err(response) => {
                    claim.release_unused().await;
                    return response;
                }
            }
        } else {
            None
        };
        if agent_id == "code-agent" && memory.is_none() {
            if is_stream {
                return code_agent_stream_error(&turns, &run_id, &headers);
            }
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": format!(
                    "Processor workflow code-agent-output-processor failed with status: failed — {OBSERVATIONAL_MEMORY_THREAD_ERROR}; step processor:observational-memory: {OBSERVATIONAL_MEMORY_THREAD_ERROR}"
                )}),
                &headers,
            );
        }
        let attach_generate_tools = !is_stream && (browser_only || code_agent_generate);
        let request_wire = || {
            provider_request(
                provider,
                model_id,
                &instructions,
                &turns,
                is_stream,
                if attach_generate_tools { &[] } else { &tools },
                key_override,
            )
        };
        let (wire, stored) = match memory {
            Some((Memory::Stored { mut run, wire }, call)) => {
                if let Some(signal) = queued_signal {
                    run.attach_signal(signal);
                }
                (Ok(wire), Some((*run, call)))
            }
            None => (request_wire(), None),
        };
        let mut wire = match wire {
            Ok(wire) => wire,
            Err(error) => {
                tracing::warn!(%error, "native model provider body failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":error.to_string()}),
                    &headers,
                );
            }
        };
        super::model_settings::apply(&input, &agent, provider, &mut wire.body);
        if let Some(schema) = input.get("structuredOutput").and_then(|output| output.get("schema")) {
            response_text::apply_json_schema(provider, &mut wire.body, schema, true, "response", None);
        }
        if matches!(provider, AgentProvider::Native(WireKind::OpenAi)) {
            response_text::apply_openai_instruction_roles(model_id, &mut wire.body);
        }
        let tenant = format!("org:{}:user:{}", auth.org_id, auth.user_id);
        let transport_policy = format!(
            "agent-generation:{}:{}:{}:{}",
            provider.name(),
            model_id,
            is_stream,
            key_override.is_some(),
        );
        let funding = match call_funding::for_call(
            &storage.pool,
            funding_scope.as_ref(),
            provider,
            model,
            agent_id,
            &run_id,
        ) {
            Ok(funding) => funding,
            Err(error) => return provider_transport_error(&scarlett_runtime::turn::FactoryError::new(error.to_string()), &headers),
        };
        let funding_round = resume.as_ref().and_then(|state| state.funding_round).unwrap_or_default();
        let funding = funding.map(|funding| funding.with_position(&auth.user_id, funding_round));
        #[cfg(not(test))]
        let endpoint = route.http(&mut wire, &tenant, &transport_policy, funding);
        #[cfg(test)]
        let endpoint = match endpoint_override {
            Some(fixture) => {
                match provider {
                    AgentProvider::Native(WireKind::OpenAi) => {
                        wire.headers
                            .insert("authorization".into(), format!("Bearer {}", fixture.key));
                    }
                    AgentProvider::Native(WireKind::Anthropic) => {
                        wire.headers.insert("x-api-key".into(), fixture.key.clone());
                    }
                    AgentProvider::Chat(_) => {}
                }
                Some(provider::loopback_http(&fixture.base, &mut wire).map(|http| {
                    match funding {
                        Some(funding) => http.with_funding(funding),
                        None => http,
                    }
                }))
            }
            None => route.http(&mut wire, &tenant, &transport_policy, funding),
        };
        let mut http = match endpoint {
            None => {
                return missing_key_response(
                    provider_name,
                    model,
                    agent_id,
                    model_id,
                    is_stream,
                    &turns,
                    &run_id,
                    &headers,
                )
                .unwrap_or_else(|| unavailable(&headers));
            }
            Some(Ok(http)) => http,
            Some(Err(error)) => return provider_transport_error(&error, &headers),
        };
        if is_stream {
            let memory = match stored {
                Some((run, call)) => {
                    match memory::StreamTurn::start(
                        &storage.pool,
                        run,
                        &http,
                        &call,
                        &turns,
                        &mut wire,
                        &mut claim,
                    )
                    .await
                    {
                        Ok(turn) => Some(turn),
                        Err(memory::StreamStartError::Claim(response)) => return *response,
                        Err(error) => {
                            tracing::warn!(%error, "native agent stream memory preparation failed");
                            claim.release_unused().await;
                            return memory::storage_failure(&headers);
                        }
                    }
                }
                None => None,
            };
            let mut journal = match claim.into_journal().await {
                Ok(journal) => journal,
                Err(response) => return response,
            };
            if let AgentProvider::Native(kind) = provider
                && (task_stream || browser_only || (builder_stream && matches!(kind, WireKind::Anthropic)))
            {
                task_wire::attach(&mut wire, &tools, kind);
            }
            tool_policy.apply(&mut wire.body);
            if let AgentProvider::Native(kind) = provider {
                let scope = memory.as_ref().map(memory::StreamTurn::thread_scope);
                request::apply_cache(
                    kind,
                    &system,
                    request::CacheContext {
                        model_id,
                        resource_id: scope.map(|(resource, _)| resource),
                        thread_id: scope.map(|(_, thread)| thread),
                        explicit_key: None,
                        allow_anthropic_top_up: memory
                            .as_ref()
                            .is_some_and(memory::StreamTurn::has_active_observations),
                    },
                    &mut wire.body,
                );
            }
            let mut selected_model_id = model_id;
            let mut selected_provider = provider;
            let response = if let Some(state) = resume.as_mut() {
                wire.body = state.wire.take();
                None
            } else {
                let mut retries = initial_stream_retries(&agent, model, input.get("model").is_some());
                let mut candidates = agent["modelList"].as_array().into_iter().flatten()
                    .take(32)
                    .filter(|entry| entry["enabled"] != false)
                    .filter_map(|entry| {
                        let config = entry.get("model").map_or(entry, |value| value);
                        Some((config["provider"].as_str()?, config["modelId"].as_str()?, entry["maxRetries"].as_u64().map_or(0, |n| n.min(10))))
                    })
                    .skip_while(|(name, id, _)| *name != provider_name || *id != model_id);
                candidates.next();
                let allow_fallback = input.get("model").is_none() && memory.is_none() && tools.is_empty();
                let mut attempt = 0;
                loop {
                    let failure = match http.send_stream(&wire).await {
                        Ok(response) if (200..300).contains(&response.status) => break Some(response),
                        Ok(response) => {
                            let retryable = response.status == 429;
                            (retryable, provider_status_error(response.status, &headers))
                        }
                        Err(error) if error.agent_goal_approval().is_some() && attempt == 0 && selected_model_id == model_id => {
                            journal.release().await;
                            thread_guard.finish("failed");
                            return provider_transport_error(&error, &headers);
                        }
                        Err(error) => (false, provider_transport_error(&error, &headers)),
                    };
                    if failure.0 && attempt < retries {
                        attempt += 1;
                        continue;
                    }
                    let next = if allow_fallback && failure.0 { candidates.next() } else { None };
                    let Some((next_provider, next_model, next_retries)) = next else {
                        journal.settle("failed").await;
                        return failure.1;
                    };
                    if next_provider.is_empty() || next_model.is_empty() {
                        journal.settle("failed").await;
                        return failure.1;
                    }
                    let next_route = match route::Route::resolve(&storage, &auth.user_id, next_provider, key_override.is_some(), &headers).await {
                        Ok(Some(route)) => route,
                        _ => {
                            journal.settle("failed").await;
                            return failure.1;
                        }
                    };
                    selected_provider = next_route.provider();
                    wire = match provider_request(selected_provider, next_model, &instructions, &turns, true, &[], key_override) {
                        Ok(wire) => wire,
                        Err(_) => {
                            journal.settle("failed").await;
                            return failure.1;
                        }
                    };
                    super::model_settings::apply(&input, &agent, selected_provider, &mut wire.body);
                    if let Some(schema) = input.pointer("/structuredOutput/schema") {
                        response_text::apply_json_schema(selected_provider, &mut wire.body, schema, true, "response", None);
                    }
                    if matches!(selected_provider, AgentProvider::Native(WireKind::OpenAi)) {
                        response_text::apply_openai_instruction_roles(next_model, &mut wire.body);
                    }
                    tool_policy.apply(&mut wire.body);
                    if let AgentProvider::Native(kind) = selected_provider {
                        request::apply_cache(kind, &system, request::CacheContext {
                            model_id: next_model,
                            resource_id: None,
                            thread_id: None,
                            explicit_key: None,
                            allow_anthropic_top_up: false,
                        }, &mut wire.body);
                    }
                    selected_model_id = next_model;
                    let qualified = format!("{next_provider}/{next_model}");
                    let funding = match call_funding::for_call(&storage.pool, funding_scope.as_ref(), selected_provider, &qualified, agent_id, &run_id) {
                        Ok(funding) => funding.map(|funding| funding.with_position(&auth.user_id, 0)),
                        Err(error) => {
                            journal.settle("failed").await;
                            return provider_transport_error(&scarlett_runtime::turn::FactoryError::new(error.to_string()), &headers);
                        }
                    };
                    let policy = format!("agent-generation:{}:{}:{}:{}", selected_provider.name(), next_model, is_stream, key_override.is_some());
                    #[cfg(not(test))]
                    let endpoint = next_route.http(&mut wire, &tenant, &policy, funding);
                    #[cfg(test)]
                    let endpoint = match endpoint_override {
                        Some(fixture) => Some(provider::loopback_http(&fixture.base, &mut wire).map(|http| match funding {
                            Some(funding) => http.with_funding(funding),
                            None => http,
                        })),
                        None => next_route.http(&mut wire, &tenant, &policy, funding),
                    };
                    http = match endpoint {
                        Some(Ok(http)) => http,
                        _ => {
                            journal.settle("failed").await;
                            return failure.1;
                        }
                    };
                    retries = next_retries;
                    attempt = 0;
                }
            };
            return stream::relay(stream::RelayInput {
                provider: selected_provider,
                upstream: response,
                approval,
                resume,
                agent_id,
                model_id: selected_model_id,
                turns: &turns,
                headers: &headers,
                retry: (task_stream
                    || thread_guard.scope().is_some()
                    || builder_stream
                    || matches!(selected_provider, AgentProvider::Native(WireKind::OpenAi)))
                .then_some((http, wire)),
                memory,
                subscription: Some(thread_guard),
                journal: Some(journal),
                builder: (listing_stream || (builder_stream && !tools.is_empty()) || browser.is_some()).then(|| {
                    BuilderStore {
                        browser,
                        pool: storage.pool.clone(),
                        scope: browser_scope.clone(),
                    }
                }),
                structured_schema: input.get("structuredOutput").and_then(|output| output.get("schema")).cloned(),
                run_id: &run_id,
                stop_when,
                on_suspended,
                events: Some((
                    scarlett_runtime::stream::run_events::RunEvents::shared().clone(),
                    scarlett_runtime::stream::run_events::RunTopic {
                        organization: scope.org_id().to_owned(),
                        project: scope.project_id(),
                        run: run_id.clone(),
                    },
                )),
            }, pacing, batching)
            .await;
        }
        let mut journal = match claim.into_journal().await {
            Ok(journal) => journal,
            Err(response) => return response,
        };
        if attach_generate_tools {
            task_wire::attach(&mut wire, &tools, WireKind::OpenAi);
        }
        tool_policy.apply(&mut wire.body);
        let mut stored = stored.map(|(run, _)| run);

        let thread_scope = stored.as_ref().map(memory::Run::thread_scope);
        let warnings = match provider {
            AgentProvider::Native(kind) => request::apply_cache(
                kind,
                &system,
                request::CacheContext {
                    model_id,
                    resource_id: thread_scope.map(|(resource, _)| resource),
                    thread_id: thread_scope.map(|(_, thread)| thread),
                    explicit_key: None,
                    allow_anthropic_top_up: stored
                        .as_ref()
                        .is_some_and(memory::Run::has_active_observations),
                },
                &mut wire.body,
            ),
            AgentProvider::Chat(_) => Vec::new(),
        };
        let scoring = scoring::Selection::new(&input, &judge, thread_scope)
            .map(|selection| selection.with_project_id(scope.project_id().to_string()));
        let cache_key = cache_ttl.filter(|_| cache_eligible && tools.is_empty()).and_then(|ttl| {
            let provider_key = format!("{}:{}:{}", provider.name(), model_id, ttl.as_secs());
            super::response_cache::key(scope.org_id(), &scope.project_id().to_string(), &auth.user_id, agent_id, &provider_key, &wire.body)
        });
        let mut cache_hit = false;
        let (provider_headers, provider_response) = if let Some(state) = resume.as_mut() {
            wire.body = state.wire.take();
            (HeaderMap::new(), state.response.take())
        } else if let Some(hit) = cache_key.as_ref().and_then(super::response_cache::get) {
            cache_hit = true;
            hit
        } else {
            match response_text::send(&http, &wire, &headers).await {
                Ok(response) => response,
                Err(response) if response.status() == StatusCode::PAYMENT_REQUIRED => {
                    journal.release().await;
                    thread_guard.finish("failed");
                    return response;
                }
                Err(response) => {
                    journal.settle("failed").await;
                    thread_guard.finish("failed");
                    return response;
                }
            }
        };
        let (provider_headers, provider_response) = match follow_up::complete(
            &thread_guard,
            provider,
            &mut wire,
            &http,
            stored.as_mut(),
            &headers,
            (provider_headers, provider_response),
        )
        .await
        {
            Ok(reply) => reply,
            Err(error) => {
                journal.settle("failed").await;
                thread_guard.finish("failed");
                return error;
            }
        };
        let has_tool_calls = matches!(provider, AgentProvider::Native(WireKind::OpenAi))
            && responses_tool_loop::has_tool_calls(&provider_response);
        let unchanged_cache_key = cache_ttl.and_then(|ttl| {
            let provider_key = format!("{}:{}:{}", provider.name(), model_id, ttl.as_secs());
            super::response_cache::key(scope.org_id(), &scope.project_id().to_string(), &auth.user_id, agent_id, &provider_key, &wire.body)
        });
        let cache_response = if !cache_hit && !has_tool_calls && cache_key.is_some()
            && cache_key == unchanged_cache_key
            && provider_response["status"] != "incomplete"
            && provider_response["status"] != "failed"
            && provider_response["stop_reason"] != "max_tokens"
        {
            Some((provider_headers.clone(), provider_response.clone()))
        } else {
            None
        };
        let result = if has_tool_calls && tool_policy == ToolPolicy::Disabled {
            Err(response_text::invalid_response(&headers))
        } else if has_tool_calls {
            let registered: Vec<&str> = tools
                .iter()
                .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                .collect();
            let active_refs: Vec<&str> = active.iter().map(String::as_str).collect();
            let Some(scope) = browser_scope.as_ref() else {
                journal.settle("failed").await;
                thread_guard.finish("failed");
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":super::super::contract::agent_api::stored_scope::PROJECT_REQUIRED}),
                    &headers,
                );
            };
            let scope = MemoryScope::new(scope.org_id(), scope.project_id());
            let mut knowledge = agent_knowledge_context::verified_run(
                &scope,
                agent_id,
                stored.as_ref().map(memory::Run::thread_scope),
            );
            match knowledge_binding::bind(
                &storage.pool,
                scope.org_id(),
                scope.project_id(),
                &agent,
                knowledge,
            )
            .await
            {
                Ok(bound) => knowledge = bound,
                Err(knowledge_binding::BindingError::Denied(error)) => {
                    journal.settle("failed").await;
                    thread_guard.finish("failed");
                    return native_json(
                        StatusCode::FORBIDDEN,
                        json!({"error":error.0}),
                        &headers,
                    );
                }
                Err(knowledge_binding::BindingError::Unavailable(error)) => {
                    tracing::error!(%error, "knowledge binding lookup failed");
                    journal.settle("failed").await;
                    thread_guard.finish("failed");
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Knowledge binding lookup failed."}),
                        &headers,
                    );
                }
            }
            tool_run_result(
                &http,
                &wire,
                provider_response,
                &provider_headers,
                model_id,
                &turns,
                &active_refs,
                &registered,
                &BuilderStore {
                    pool: storage.pool.clone(),
                    browser,
                    scope: browser_scope.clone(),
                },
                approval.as_ref(),
                code_agent_generate,
                stored.map(|run| (&storage.pool, run)),
                &knowledge,
                &headers,
                &run_id,
                Some(&thread_guard),
                resume.as_mut().map_or_else(Vec::new, |state| std::mem::take(&mut state.delivered)),
            )
            .await
        } else if let Some(run) = stored {
            memory::complete(
                &storage.pool,
                run,
                &wire.body,
                &provider_response,
                &provider_headers,
                &headers,
                warnings,
                &run_id,
            )
            .await
        } else {
            match provider {
                AgentProvider::Native(WireKind::OpenAi) => Ok(openai::generate_body(
                    model_id,
                    &wire.body,
                    &turns,
                    &provider_response,
                    &provider_headers,
                    &run_id,
                )),
                AgentProvider::Native(WireKind::Anthropic) | AgentProvider::Chat(_) => {
                    match text_completion::generate_body(
                        provider,
                        model_id,
                        &wire.body,
                        &turns,
                        &provider_response,
                        &provider_headers,
                        warnings,
                        &run_id,
                    ) {
                        Ok(body) => Ok(body),
                        Err(_) if provider == AgentProvider::Chat(ChatProvider::Mistral) => {
                            Err(response_text::invalid_response(&headers))
                        }
                        Err(error) => Err(native_json(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error":error}),
                            &headers,
                        )),
                    }
                }
            }
        };
        if result.as_ref().is_ok_and(|body| body["finishReason"] == "stop")
            && let (Some(key), Some(ttl), Some(response)) = (cache_key, cache_ttl, cache_response.as_ref())
        {
            super::response_cache::insert(key, ttl, response.0.clone(), &response.1);
        }
        if result
            .as_ref()
            .is_ok_and(|body| body["finishReason"] == "suspended")
        {
            journal.settle("suspended").await;
            thread_guard.finish("suspended");
            return native_json(StatusCode::OK, result.unwrap_or_default(), &headers);
        }
        journal
            .settle(if result.is_ok() { "success" } else { "failed" })
            .await;
        thread_guard.finish(if result.is_ok() {
            "completed"
        } else {
            "failed"
        });
        let mut body = match result {
            Ok(body) => body,
            Err(response) => return response,
        };
        if let Some(scoring) = scoring {
            let identity = scoring::Identity {
                agent_id,
                agent_name: agent["name"].as_str().unwrap_or(agent_id),
                run_id: &run_id,
                provider,
            };
            scoring
                .complete(
                    &storage.pool,
                    &auth,
                    identity,
                    &turns,
                    &instructions,
                    &mut body,
                )
                .await;
        }
        native_json(StatusCode::OK, body, &headers)
    });
    tokio::select! {
        biased;
        _ = cancelled => native_json(StatusCode::CONFLICT, json!({"error":"Run aborted","runId":run_id}), &headers),
        response = work => response,
    }
}
