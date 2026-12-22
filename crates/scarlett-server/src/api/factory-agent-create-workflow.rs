use super::super::factory_scarlett_api_agent_generate as generate;
use super::{Extension, ProjectReads, Request, Response, StatusCode, Value, json, native_json};
use axum::body::Body;
use axum::http::{Uri, header};
use futures_util::StreamExt;
use rig_core::http_client::framing::SseFramer;

pub(super) async fn execute(
    storage: ProjectReads,
    request: Request,
    mut data: Value,
    context: Option<Value>,
) -> Response {
    if !data["request"].is_string() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Expected a string at data.request"}),
            request.headers(),
        );
    }
    let mut input = json!({"messages":[{"role":"user", "content":data["request"].take()}]});
    if let Some(Value::Object(mut context)) = context {
        context.remove("scarlett__threadId");
        context.remove("scarlett__resourceId");
        if let Some(model) = context
            .get("controller")
            .and_then(|v| v.pointer("/session/modelId"))
            .and_then(Value::as_str)
        {
            input["model"] = json!(model);
        }
        input["requestContext"] = Value::Object(context);
    }
    let (mut parts, _) = request.into_parts();
    parts.uri = Uri::from_static("/api/agents/workflow-builder/stream");
    parts.headers.remove(header::CONTENT_LENGTH);
    let headers = parts.headers.clone();
    let judge = parts.extensions.get().cloned().map(Extension);
    #[cfg(test)]
    let endpoint = parts.extensions.get().cloned().map(Extension);
    let response = generate::handle(
        Extension(storage),
        judge,
        #[cfg(test)]
        endpoint,
        Request::from_parts(parts, Body::from(input.to_string())),
    )
    .await;
    if !response.status().is_success() {
        return response;
    }
    match collect(response.into_body()).await {
        Ok(saved) => native_json(StatusCode::OK, saved, &headers),
        Err(reason) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":format!("create-workflow failed: {reason}")}),
            &headers,
        ),
    }
}

#[derive(Default)]
struct Outcome {
    summary: String,
    attempted: bool,
    saved: Option<String>,
    errors: Vec<String>,
    finished: bool,
}

impl Outcome {
    fn observe(&mut self, event: &Value) -> Result<(), String> {
        let payload = &event["payload"];
        let name = payload["toolName"].as_str().unwrap_or("unknown");
        match event["type"].as_str() {
            Some("text-delta") => self
                .summary
                .push_str(payload["text"].as_str().ok_or("Invalid builder text")?),
            Some("tool-call") if name == "save-workflow" => self.attempted = true,
            Some("tool-result" | "tool-error") => {
                if name == "save-workflow" {
                    self.attempted = true;
                    if payload["result"]["ok"] == true
                        && let Some(id) = payload["result"]["id"].as_str()
                    {
                        self.saved = Some(id.to_owned());
                    }
                }
                if let Some(error) = payload.get("errorText").or_else(|| payload.get("error")) {
                    let error = error
                        .as_str()
                        .map_or_else(|| error.to_string(), str::to_owned);
                    self.errors.push(format!("{name}: {error}"));
                }
            }
            Some("error") => {
                return Err(payload["error"]["message"]
                    .as_str()
                    .unwrap_or("Builder stream failed")
                    .to_owned());
            }
            Some("finish") => self.finished = true,
            _ => {}
        }
        Ok(())
    }

    fn result(self) -> Result<Value, String> {
        if !self.finished {
            return Err("Incomplete workflow-builder stream".into());
        }
        if let Some(id) = self.saved {
            return Ok(json!({"summary":self.summary,"workflowId":id}));
        }
        let reason = if self.attempted {
            "save-workflow was called but did not return { ok: true }."
        } else {
            "the workflow-builder sub-agent never called save-workflow. No workflow was persisted."
        };
        Err(format!(
            "{reason}\n{}\nSub-agent summary (unreliable):\n{}",
            self.errors.join("\n"),
            self.summary
        ))
    }
}

async fn collect(body: Body) -> Result<Value, String> {
    let mut chunks = body.into_data_stream();
    let mut framer = SseFramer::new();
    let mut outcome = Outcome::default();
    while let Some(chunk) = chunks.next().await {
        let bytes = chunk.map_err(|_| "Could not read workflow-builder stream")?;
        for frame in framer.push(&bytes) {
            let data = frame.map_err(|_| "Invalid workflow-builder stream")?.data;
            if data == "[DONE]" {
                return outcome.result();
            }
            let event =
                serde_json::from_str(&data).map_err(|_| "Invalid workflow-builder event")?;
            outcome.observe(&event)?;
        }
    }
    outcome.result()
}
