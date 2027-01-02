use serde_json::{Value, json};

use super::results;

pub(super) fn offered(value: &Value) -> Option<Vec<Value>> {
    if value.get("kind")?.as_str()? != "tools" {
        return None;
    }
    Some(value.get("tools")?.as_array()?.iter().filter_map(summary).collect())
}

fn summary(tool: &Value) -> Option<Value> {
    let kind = match tool.get("kind")?.as_str()? {
        "subagent" => "Subagent",
        _ => "Other",
    };
    let name = tool.get("name")?.as_str()?;
    let description = match tool.get("description") {
        None | Some(Value::Null) => "",
        Some(value) => value.as_str()?,
    };
    let summary = json!({"name": name, "kind": kind, "description": description, "invoked": false});
    results::safe(&summary).then_some(summary)
}

#[cfg(test)]
mod tests {
    use scarlett_flow::{Event, ids::FiringId};
    use serde_json::json;

    #[test]
    fn progress_report_maps_offered_tool_summaries() {
        let event = Event::Progress {
            firing: FiringId::new(3),
            attempt: 1,
            value: json!({"kind": "tools", "tools": [
                {"kind": "subagent", "name": "review"},
                {"kind": "builtin", "name": "read_file", "description": "Read a file"}
            ]}),
        };
        let report = super::super::event_summary(&event, 4);
        assert_eq!(report["offered_tools"], json!([
            {"kind": "Subagent", "name": "review", "description": "", "invoked": false},
            {"kind": "Other", "name": "read_file", "description": "Read a file", "invoked": false}
        ]));
    }
}
