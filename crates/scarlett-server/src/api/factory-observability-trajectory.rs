use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

/// Mirrors @scarlett/core extractTrajectoryFromTrace(spans). Timestamps are
/// RFC3339 strings as emitted by the native PG read projection.
pub fn extract_trajectory(spans: &[Value]) -> Value {
    if spans.is_empty() {
        return json!({"steps": []});
    }
    let mut by_id = HashMap::new();
    for (i, span) in spans.iter().enumerate() {
        if let Some(id) = span.get("spanId").and_then(Value::as_str) {
            by_id.insert(id, i);
        }
    }
    let mut children = vec![Vec::<usize>::new(); spans.len()];
    let mut roots = Vec::new();
    for (i, span) in spans.iter().enumerate() {
        let parent = span.get("parentSpanId").and_then(Value::as_str);
        if let Some(&parent_index) = parent.and_then(|p| by_id.get(p)) {
            children[parent_index].push(i);
        } else {
            roots.push(i);
        }
    }
    for ch in &mut children {
        ch.sort_by_key(|&i| timestamp(spans[i].get("startedAt")));
    }
    let duration_root = if roots.len() == 1 {
        Some(roots[0])
    } else {
        None
    };
    let mut roots_to_use = roots.clone();
    if roots_to_use.len() == 1
        && matches!(
            span_type(&spans[roots_to_use[0]]),
            "workflow_run" | "agent_run"
        )
    {
        roots_to_use = children[roots_to_use[0]].clone();
    }
    let mut steps = Vec::new();
    let mut visited = HashSet::new();
    for i in roots_to_use {
        steps.extend(convert(i, spans, &children, &mut visited, 0));
    }
    let mut result = json!({"steps":steps});
    if let Some(root_index) = duration_root {
        let root = &spans[root_index];
        if let (Some(start), Some(end)) = (
            timestamp_opt(root.get("startedAt")),
            timestamp_opt(root.get("endedAt")),
        ) {
            result["totalDurationMs"] = json!(end - start);
        }
    }
    result
}

fn convert(
    i: usize,
    spans: &[Value],
    children: &[Vec<usize>],
    visited: &mut HashSet<usize>,
    depth: usize,
) -> Vec<Value> {
    if depth > 48 || !visited.insert(i) {
        return vec![];
    }
    let span = &spans[i];
    let ty = span_type(span);
    let mut child_steps = Vec::new();
    for &child in &children[i] {
        child_steps.extend(convert(child, spans, children, visited, depth + 1));
    }
    if matches!(
        ty,
        "scorer_run"
            | "scorer_step"
            | "generic"
            | "skill_resolution"
            | "model_step"
            | "model_inference"
            | "model_chunk"
            | "workflow_conditional_eval"
    ) {
        return child_steps;
    }
    let attrs = span.get("attributes").and_then(Value::as_object);
    let mut base = Map::new();
    base.insert(
        "name".into(),
        span.get("name").cloned().unwrap_or(Value::Null),
    );
    if let (Some(start), Some(end)) = (
        timestamp_opt(span.get("startedAt")),
        timestamp_opt(span.get("endedAt")),
    ) {
        base.insert("durationMs".into(), json!(end - start));
    }
    if let Some(meta) = span.get("metadata") {
        if !meta.is_null() {
            base.insert("metadata".into(), meta.clone());
        }
    }
    if !child_steps.is_empty() {
        base.insert("children".into(), json!(child_steps));
    }
    let step = |kind: &str| {
        let mut m = base.clone();
        m.insert("stepType".into(), json!(kind));
        m
    };
    match ty {
        "tool_call" | "mcp_tool_call" | "provider_tool_call" => {
            let mut m = step(ty);
            m.insert(
                "name".into(),
                span.get("entityId")
                    .filter(|v| v.is_string())
                    .or_else(|| span.get("entityName").filter(|v| v.is_string()))
                    .or_else(|| span.get("name"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            if let Some(v) = as_record(span.get("input")) {
                m.insert("toolArgs".into(), v);
            }
            if let Some(v) = as_record(span.get("output")) {
                m.insert("toolResult".into(), v);
            }
            if ty == "mcp_tool_call" {
                if let Some(v) = attrs
                    .and_then(|a| a.get("mcpServer"))
                    .filter(|v| v.is_string())
                {
                    m.insert("mcpServer".into(), v.clone());
                }
            }
            if let Some(v) = attrs
                .and_then(|a| a.get("success"))
                .filter(|v| v.is_boolean())
            {
                m.insert("success".into(), v.clone());
            }
            vec![Value::Object(m)]
        }
        "model_generation" => {
            let mut m = step(ty);
            if let Some(v) = attrs.and_then(|a| a.get("model")).filter(|v| v.is_string()) {
                m.insert("modelId".into(), v.clone());
            }
            if let Some(u) = attrs.and_then(|a| a.get("usage")) {
                for (src, dst) in [
                    ("inputTokens", "promptTokens"),
                    ("outputTokens", "completionTokens"),
                ] {
                    if let Some(v) = u.get(src) {
                        m.insert(dst.into(), v.clone());
                    }
                }
            }
            if let Some(v) = attrs
                .and_then(|a| a.get("finishReason"))
                .filter(|v| v.is_string())
            {
                m.insert("finishReason".into(), v.clone());
            }
            vec![Value::Object(m)]
        }
        "agent_run" => {
            let mut m = step(ty);
            if let Some(v) = span.get("entityId") {
                m.insert("agentId".into(), v.clone());
            }
            vec![Value::Object(m)]
        }
        "workflow_run" => {
            let mut m = step(ty);
            if let Some(v) = span.get("entityId") {
                m.insert("workflowId".into(), v.clone());
            }
            vec![Value::Object(m)]
        }
        "workflow_step" => {
            let mut m = step(ty);
            m.insert(
                "stepId".into(),
                span.get("name").cloned().unwrap_or(Value::Null),
            );
            if let Some(v) = as_record(span.get("output")) {
                m.insert("output".into(), v);
            }
            vec![Value::Object(m)]
        }
        "workflow_conditional"
        | "workflow_parallel"
        | "workflow_loop"
        | "workflow_sleep"
        | "workflow_wait_event"
        | "processor_run" => vec![step(ty).into()],
        _ => child_steps,
    }
}
fn span_type(s: &Value) -> &str {
    s.get("spanType").and_then(Value::as_str).unwrap_or("")
}
fn as_record(v: Option<&Value>) -> Option<Value> {
    let v = v.filter(|v| !v.is_null())?;
    if v.is_object() {
        Some(v.clone())
    } else {
        Some(json!({"value":v}))
    }
}
fn timestamp(v: Option<&Value>) -> i64 {
    timestamp_opt(v).unwrap_or(0)
}
fn timestamp_opt(v: Option<&Value>) -> Option<i64> {
    v?.as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_workflow_trajectory_skips_noise_and_promotes_children() {
        let spans = vec![
            json!({"spanId":"root","spanType":"workflow_run","name":"flow","startedAt":"2025-01-01T00:00:00Z","endedAt":"2025-01-01T00:00:02Z"}),
            json!({"spanId":"noise","parentSpanId":"root","spanType":"model_step","name":"hidden","startedAt":"2025-01-01T00:00:00Z"}),
            json!({"spanId":"step","parentSpanId":"noise","spanType":"workflow_step","name":"do-work","output":[1,2],"startedAt":"2025-01-01T00:00:01Z","endedAt":"2025-01-01T00:00:02Z"}),
            json!({"spanId":"tool","parentSpanId":"step","spanType":"tool_call","name":"call","entityId":"lookup","input":{"q":"x"},"attributes":{"success":true},"startedAt":"2025-01-01T00:00:01Z","endedAt":"2025-01-01T00:00:01.500Z"}),
        ];
        let got = extract_trajectory(&spans);
        assert_eq!(got["totalDurationMs"], 2000);
        assert_eq!(got["steps"][0]["stepType"], "workflow_step");
        assert_eq!(got["steps"][0]["output"], json!({"value":[1,2]}));
        assert_eq!(got["steps"][0]["children"][0]["stepType"], "tool_call");
        assert_eq!(got["steps"][0]["children"][0]["name"], "lookup");
    }
    #[test]
    fn trajectory_omits_raw_root_payload() {
        let spans = [json!({"spanId":"one","spanType":"agent_run","output":"hidden"})];
        assert_eq!(extract_trajectory(&spans), json!({"steps":[]}));
    }

    #[test]
    fn empty_trace_has_empty_steps() {
        assert_eq!(extract_trajectory(&[]), json!({"steps":[]}));
    }
}
