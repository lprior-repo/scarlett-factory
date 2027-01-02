use super::*;
use factory_agent_queue_input::{ActiveBehavior, IdleBehavior, QueuedInput};

pub(super) enum Routing {
    Wake,
    Deliver(String),
    Persist,
    Discard,
}

pub(super) fn resolve(
    storage: &ProjectReads,
    scope: &scarlett_runtime::pg::memory_api::MemoryScope,
    agent: &str,
    queued: &mut QueuedInput,
    headers: &HeaderMap,
) -> Result<Routing, Response> {
    let active = match &queued.target {
        QueueTarget::Run { run_id, .. } => Some(run_id.clone()),
        QueueTarget::Thread {
            resource_id,
            thread_id,
        } => runs::active_thread_run_in_scope(
            runs::storage_instance_id(storage),
            (scope.org_id(), scope.project_id()),
            agent,
            resource_id,
            thread_id,
        ),
    };
    if let Some(run_id) = active {
        queued
            .select_active_attributes()
            .map_err(|(status, body)| native_json(status, body, headers))?;
        Ok(
            match queued
                .if_active
                .as_ref()
                .and_then(|options| options.behavior)
                .unwrap_or(ActiveBehavior::Deliver)
            {
                ActiveBehavior::Deliver => Routing::Deliver(run_id),
                ActiveBehavior::Persist => Routing::Persist,
                ActiveBehavior::Discard => Routing::Discard,
            },
        )
    } else {
        Ok(
            match queued
                .if_idle
                .as_ref()
                .and_then(|options| options.behavior)
                .unwrap_or(IdleBehavior::Wake)
            {
                IdleBehavior::Wake => Routing::Wake,
                IdleBehavior::Persist => Routing::Persist,
                IdleBehavior::Discard => Routing::Discard,
            },
        )
    }
}

fn text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    let mut result = String::new();
    for part in value.as_array()? {
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(part.get("text")?.as_str()?);
    }
    Some(result)
}

pub(super) async fn route(
    job: &Generation,
    target: &Destination,
    routing: Routing,
    signal: Value,
    expose_signal: bool,
) -> Response {
    let headers = &job.headers;
    let receipt = |run_id: &str| {
        let mut body = json!({"accepted":true,"runId":run_id});
        if expose_signal {
            body["signal"] = signal.clone();
        }
        native_json(StatusCode::OK, body, headers)
    };
    let id = signal["id"].as_str().unwrap_or_default();
    let receipt_id = target.expected.as_deref().unwrap_or(id);
    if let Routing::Deliver(run_id) = routing {
        let Some(text) = text(&job.input["messages"][0]["content"]) else {
            return super::super::invalid_request(
                headers,
                "contents",
                "Expected text for an active turn",
            );
        };
        let reply = receipt(&run_id);
        return match runs::deliver_active_signal_in_scope(
            runs::storage_instance_id(&job.storage),
            (job.scope.org_id(), job.scope.project_id()),
            &job.agent_id,
            &run_id,
            &target.resource,
            &target.thread,
            runs::FollowUp { signal, text },
        ) {
            Ok(()) => reply,
            Err(error) => rejected(error, headers),
        };
    }
    if matches!(routing, Routing::Persist) && signal["transient"] != true {
        let Some(contents) = text(&signal["contents"]) else {
            return super::super::invalid_request(
                headers,
                "contents",
                "Expected text for a stored signal",
            );
        };
        let pool = &job.storage.pool;
        match scarlett_runtime::pg::memory_api::ensure_thread(
            pool,
            &job.scope,
            &target.thread,
            &target.resource,
        )
        .await
        {
            Ok(true) => (),
            Ok(false) => {
                return native_json(
                    StatusCode::FORBIDDEN,
                    json!({"error":"Access denied: thread belongs to a different resource"}),
                    headers,
                );
            }
            Err(_) => return memory::storage_failure(headers),
        }
        let mut metadata = signal.clone();
        if let Some(object) = metadata.as_object_mut() {
            object.shift_remove("contents");
            object.insert("status".to_owned(), json!("pending"));
        }
        let content=json!({"format":2,"metadata":{"signal":metadata},"parts":[{"type":"text","text":contents}]}).to_string();
        let message = scarlett_runtime::pg::scarlett_memory::NewMessage {
            id,
            thread_id: &target.thread,
            resource_id: &target.resource,
            role: "signal",
            content: &content,
            created_at: signal["acceptedAt"].as_str(),
        };
        if let Err(error) =
            scarlett_runtime::pg::memory_api::append_turn(pool, &job.scope, &[message], None).await
        {
            tracing::warn!(%error,"Agent signal persistence failed");
            return memory::storage_failure(headers);
        }
    }
    receipt(receipt_id)
}
