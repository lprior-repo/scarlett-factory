use super::*;

#[derive(Clone)]
pub(in crate::units) struct DelegationStart(
    pub std::sync::Arc<dyn Fn(&str, &mut Value) -> Result<(), String> + Send + Sync>,
);

pub(super) fn apply_delegation_hook(extensions: &axum::http::Extensions, id: &str, body: &mut Value) -> Result<(), String> {
    if let Some(hook) = extensions.get::<DelegationStart>() {
        if body.get("requestContext").is_none() {
            body["requestContext"] = json!({});
        }
        (hook.0)(id, &mut body["requestContext"])?;
    }
    Ok(())
}

impl Network {
    pub(super) async fn finish(&mut self, text: &str) -> Result<(), Failure> {
        self.terminal_memory = self.write_memory.then(|| text.to_owned());
        self.finished = true;
        let results = std::mem::take(&mut self.results);
        self.event("finish", json!({"text":text,"steps":results}));
        Ok(())
    }
}

pub(super) fn primitive_catalog(root: &Value) -> serde_json::Map<String, Value> {
    let mut primitives = serde_json::Map::new();
    for (name, child) in root
        .get("agents")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let id = child.get("id").and_then(Value::as_str).unwrap_or(name);
        let description = child.get("name").and_then(Value::as_str).unwrap_or(id);
        primitives.insert(
            name.clone(),
            json!({"type":"agent","id":id,"description":description}),
        );
    }
    for (name, workflow) in root
        .get("workflows")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let id = workflow.get("id").and_then(Value::as_str).unwrap_or(name);
        let description = workflow
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or(name);
        primitives.insert(
            name.clone(),
            json!({"type":"workflow","id":id,"description":description}),
        );
    }
    for (name, tool) in root
        .get("tools")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let id = tool.get("id").and_then(Value::as_str).unwrap_or(name);
        let description = tool
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or(id);
        primitives.insert(
            name.clone(),
            json!({"type":"tool","id":id,"description":description}),
        );
    }
    primitives
}

pub(super) fn routing_prompt(
    root: &Value,
    primitives: &serde_json::Map<String, Value>,
    task: &str,
    results: &[Value],
    last_iteration: bool,
) -> String {
    let rows = primitives
        .iter()
        .map(|(id, primitive)| {
            format!(
                "- {id} ({}): {}",
                primitive["type"].as_str().unwrap_or("unknown"),
                primitive["description"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "You are an agent-network router. Choose one attached primitive to make progress on the user's task. You may only select ids from the attached primitive list; never invent a primitive. If the task is complete, or no primitive is appropriate, return primitiveId and primitiveType as \"none\" and explain the final answer in selectionReason. Return only one JSON object with string fields primitiveId, primitiveType, prompt, selectionReason. For agents, prompt is plain text. For tools and workflows, prompt is a JSON string matching their input.\nAgent: {}\nAgent instructions: {}\nAttached primitives:\n{}\nUser task: {}\nPrevious primitive results: {}\n{}",
        root["name"].as_str().unwrap_or("Agent"),
        root["instructions"].as_str().unwrap_or(""),
        if rows.is_empty() { "(none)" } else { &rows },
        task,
        serde_json::to_string(results).unwrap_or_default(),
        if last_iteration {
            "This is the final allowed iteration. Either select one primitive and its result becomes the final response, or finish now."
        } else {
            ""
        }
    )
}

pub(super) fn parse_decision(text: &str) -> Option<Value> {
    let text = text.trim();
    let text = text
        .strip_prefix("```json")
        .and_then(|text| text.strip_suffix("```"))
        .unwrap_or(text);
    let decision: Value = serde_json::from_str(text.trim()).ok()?;
    let object = decision.as_object()?;
    ["primitiveId", "primitiveType", "prompt", "selectionReason"]
        .iter()
        .all(|field| object.get(*field).is_some_and(Value::is_string))
        .then_some(decision)
}

pub(super) fn memory_ids(input: &Value, run_id: &str, owner: &str) -> (String, String, bool) {
    let memory = &input["memory"];
    let thread = memory
        .get("thread")
        .and_then(|value| {
            value
                .as_str()
                .or_else(|| value.get("id").and_then(Value::as_str))
        })
        .filter(|value| !value.is_empty())
        .unwrap_or(run_id)
        .to_owned();
    let resource = memory
        .get("resource")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(owner)
        .to_owned();
    (
        thread,
        resource,
        memory["readOnly"].as_bool().unwrap_or(false),
    )
}

pub(super) fn delegated_memory(run: &str, iteration: usize, resource: &str, agent: &str, read_only: bool) -> Value {
    let mut hash = blake3::Hasher::new();
    for part in [run, resource, agent] {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.update(&iteration.to_le_bytes());
    json!({"thread":format!("delegation-{}",hash.finalize().to_hex()),"resource":format!("{resource}-{agent}"),"readOnly":read_only})
}

#[cfg(test)]
#[test]
fn distinct_delegations_never_share_a_memory_thread() {
    let first = delegated_memory("run-1", 0, "resource", "agent", false);
    let retry = delegated_memory("run-1", 0, "resource", "agent", false);
    let next = delegated_memory("run-1", 1, "resource", "agent", false);
    let concurrent = delegated_memory("run-2", 0, "resource", "agent", false);
    assert_eq!(first["thread"], retry["thread"]);
    assert_ne!(first["thread"], next["thread"]);
    assert_ne!(first["thread"], concurrent["thread"]);
    assert_eq!(first["resource"], concurrent["resource"]);
}

pub(super) fn streamed_text(bytes: &[u8]) -> Result<String, &'static str> {
    let frames = std::str::from_utf8(bytes).map_err(|_| "Invalid delegated stream")?;
    let mut text = String::new();
    let mut finished = false;
    for line in frames.lines().filter_map(|line| line.strip_prefix("data: ")) {
        if line == "[DONE]" {
            continue;
        }
        let event: Value = serde_json::from_str(line).map_err(|_| "Invalid delegated stream")?;
        match event["type"].as_str() {
            Some("text-delta") => {
                let delta = event["payload"]["text"].as_str().ok_or("Invalid delegated text")?;
                text.push_str(delta);
            }
            Some("error") | Some("abort") => return Err("Delegated stream failed"),
            Some("finish") if event["payload"]["finishReason"] == "suspended" => {
                return Err("Delegated stream suspended");
            }
            Some("finish") => finished = true,
            _ => {}
        }
    }
    if !finished {
        return Err("Delegated stream did not finish");
    }
    Ok(text)
}

pub(super) fn message_text(message: &Value) -> Option<String> {
    if let Some(text) = message.as_str() {
        return Some(text.to_owned());
    }
    let content = message.get("content")?;
    match content.get("parts").unwrap_or(content) {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}
