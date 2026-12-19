use serde_json::{Value, json};

use super::factory_mastra_task_list::Task;

pub(super) use scarlett_runtime::turn::task_state::TASK_STATE_NOTICE as INPUT_NOTICE;
use scarlett_runtime::turn::task_state::{
    DELTA_SNAPSHOT_CAP, Task as CoreTask, TaskOp, diff_tasks, render_delta, render_task_list,
    stable_tasks_cache_key,
};

fn signal(prior: &[Task], current: &[Task], has_base: bool, delta_count: usize) -> Option<Value> {
    if current.is_empty() && prior.is_empty() {
        return None;
    }
    let prior = core_tasks(prior);
    let current = core_tasks(current);
    let ops = diff_tasks(&prior, &current);
    if ops.is_empty() && has_base {
        return None;
    }
    let cache_key = stable_tasks_cache_key(&current);
    let tasks_json: Vec<Value> = current.iter().map(core_task_json).collect();
    if !has_base || delta_count >= DELTA_SNAPSHOT_CAP {
        return Some(json!({
            "cacheKey": cache_key,
            "mode": "snapshot",
            "tagName": "current-task-list",
            "contents": render_task_list(&current),
            "attributes": {"count": current.len()},
            "metadata": {"value": {"tasks": tasks_json}},
        }));
    }
    let op_json: Vec<Value> = ops.iter().map(task_op_json).collect();
    Some(json!({
        "cacheKey": cache_key,
        "mode": "delta",
        "tagName": "task-list-update",
        "contents": render_delta(&ops),
        "attributes": {"changes": ops.len()},
        "metadata": {"value": {"tasks": tasks_json}, "delta": {"ops": op_json}},
    }))
}

fn core_tasks(tasks: &[Task]) -> Vec<CoreTask> {
    tasks
        .iter()
        .map(|task| CoreTask {
            id: task.id.clone(),
            content: task.content.clone(),
            status: task.status.as_str().to_owned(),
            active_form: task.active_form.clone(),
        })
        .collect()
}

fn core_task_json(task: &CoreTask) -> Value {
    json!({
        "id": task.id,
        "content": task.content,
        "status": task.status,
        "activeForm": task.active_form,
    })
}

fn task_op_json(op: &TaskOp) -> Value {
    match op {
        TaskOp::Add(task) => json!({"op":"add","task":core_task_json(task)}),
        TaskOp::Update(task) => json!({"op":"update","task":core_task_json(task)}),
        TaskOp::Remove(id) => json!({"op":"remove","id":id}),
    }
}

#[derive(Default)]
pub(super) struct Snapshot {
    tasks: Vec<Task>,
    version: u64,
    deltas: usize,
}

fn tasks(value: &Value) -> Option<Vec<Task>> {
    value["tasks"]
        .as_array()?
        .iter()
        .map(Task::from_json)
        .collect()
}

impl Snapshot {
    pub(super) fn recall(history: &[Value]) -> Self {
        let mut signals = history
            .iter()
            .rev()
            .filter(|message| message["role"] == "signal")
            .filter_map(|message| message.pointer("/content/metadata/signal/metadata"))
            .filter(|meta| meta["state"]["id"] == "tasks");
        let Some(last) = signals.next() else {
            return Self::default();
        };
        Self {
            tasks: tasks(&last["value"]).unwrap_or_default(),
            version: last["state"]["version"].as_u64().unwrap_or_default(),
            deltas: std::iter::once(last)
                .chain(signals)
                .take_while(|meta| meta["state"]["mode"] == "delta")
                .count(),
        }
    }

    pub(super) fn update(&mut self, thread: &str, result: &Value) -> Option<Value> {
        let next = tasks(result)?;
        let mut change = signal(&self.tasks, &next, self.version != 0, self.deltas)?;
        self.tasks = next;
        self.version += 1;
        self.deltas = if change["mode"] == "delta" {
            self.deltas + 1
        } else {
            0
        };
        change["metadata"]["state"] = json!({
            "id":"tasks", "cacheKey":change["cacheKey"], "mode":change["mode"],
            "threadId":thread, "version":self.version
        });
        Some(json!({
            "id":uuid::Uuid::new_v4().to_string(),"type":"state","createdAt":chrono::Utc::now().timestamp_millis(),
            "tagName":change["tagName"],"attributes":change["attributes"],"contents":change["contents"],
            "metadata":change["metadata"]
        }))
    }
}

pub(super) fn to_llm_message(signal: &Value) -> Value {
    let tag = signal["tagName"].as_str().unwrap_or_default();
    let contents = signal["contents"].as_str().unwrap_or_default();
    let attributes = attributes_xml(&signal["attributes"]);
    let markup = if contents.is_empty() {
        format!("<{tag}{attributes} />")
    } else {
        format!(
            "<{tag}{attributes}>{}</{tag}>",
            escape_closing_tag(contents, tag)
        )
    };
    json!({"role": "user", "content": markup})
}

fn attributes_xml(attributes: &Value) -> String {
    let Some(map) = attributes.as_object() else {
        return String::new();
    };
    let sorted: std::collections::BTreeMap<&String, &Value> =
        map.iter().filter(|(_, value)| !value.is_null()).collect();
    let rendered: Vec<String> = sorted
        .into_iter()
        .map(|(key, value)| {
            let text = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            format!("{key}=\"{}\"", escape_xml_attribute(&text))
        })
        .collect();
    if rendered.is_empty() {
        String::new()
    } else {
        format!(" {}", rendered.join(" "))
    }
}

fn escape_closing_tag(contents: &str, tag: &str) -> String {
    let lower = contents.to_ascii_lowercase();
    let needle = format!("</{}", tag.to_ascii_lowercase());
    let mut out = String::with_capacity(contents.len());
    let mut cursor = 0;
    while let Some(found) = lower[cursor..].find(&needle).map(|at| cursor + at) {
        let after = found + needle.len();
        let rest = &contents[after..];
        let trimmed = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if !trimmed.starts_with('>') {
            out.push_str(&contents[cursor..after]);
            cursor = after;
            continue;
        }
        let end = contents.len() - trimmed.len() + 1;
        out.push_str(&contents[cursor..found]);
        out.push_str(&escape_xml(&contents[found..end]));
        cursor = end;
    }
    out.push_str(&contents[cursor..]);
    out
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_xml_attribute(value: &str) -> String {
    escape_xml(value).replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::super::factory_mastra_task_list::Status;
    use super::*;

    fn task(id: &str, status: Status, content: &str) -> Task {
        Task {
            id: id.into(),
            content: content.into(),
            status,
            active_form: format!("{content}ing"),
        }
    }

    #[test]
    fn replayed_signal_preserves_version_and_skips_unchanged_tasks() {
        let mut state = Snapshot::default();
        let first = json!({"tasks":[task("a",Status::Pending,"Read").to_json()]});
        let snapshot = state.update("thread", &first).expect("snapshot");
        let mut recalled = Snapshot::recall(&[
            json!({"role":"signal","content":{"metadata":{"signal":snapshot}}}),
        ]);
        assert!(recalled.update("thread", &first).is_none());
        let change = recalled
            .update("thread", &json!({"tasks":[]}))
            .expect("delta");
        assert_eq!(change["metadata"]["state"]["version"], 2);
        assert_eq!(
            change["metadata"]["delta"]["ops"],
            json!([{"op":"remove","id":"a"}])
        );
    }

    #[test]
    fn first_turn_publishes_a_snapshot_of_the_list() {
        let current = [task("a", Status::Pending, "Alpha")];
        let value = signal(&[], &current, false, 0).expect("snapshot");
        assert_eq!(value["mode"], "snapshot");
        assert_eq!(value["tagName"], "current-task-list");
        assert_eq!(value["contents"], "\n  \u{25CB} [pending] {id: a} Alpha\n");
        assert_eq!(value["attributes"]["count"], 1);
    }

    #[test]
    fn a_status_change_with_a_base_publishes_one_update_delta() {
        let prior = [task("a", Status::Pending, "Alpha")];
        let current = [task("a", Status::InProgress, "Alpha")];
        let value = signal(&prior, &current, true, 0).expect("delta");
        assert_eq!(value["mode"], "delta");
        assert_eq!(value["tagName"], "task-list-update");
        assert_eq!(
            value["contents"],
            "\n  \u{25B8} {id: a} [in_progress] Alpha\n"
        );
        assert_eq!(value["attributes"]["changes"], 1);
    }

    #[test]
    fn a_removed_task_renders_as_a_removal_line() {
        let prior = [task("a", Status::Completed, "Alpha")];
        let value = signal(&prior, &[], true, 0).expect("delta");
        assert_eq!(value["contents"], "\n  \u{2212} removed {id: a}\n");
    }

    #[test]
    fn no_change_with_a_base_publishes_nothing() {
        let list = [task("a", Status::Pending, "Alpha")];
        assert!(signal(&list, &list, true, 0).is_none());
    }

    #[test]
    fn an_empty_list_with_no_prior_publishes_nothing() {
        assert!(signal(&[], &[], false, 0).is_none());
    }

    #[test]
    fn the_tenth_delta_forces_a_snapshot() {
        let prior = [task("a", Status::Pending, "Alpha")];
        let current = [task("a", Status::Completed, "Alpha")];
        let value = signal(&prior, &current, true, 10).expect("snapshot");
        assert_eq!(value["mode"], "snapshot");
        assert_eq!(value["tagName"], "current-task-list");
    }

    #[test]
    fn empty_contents_render_a_self_closing_tag_with_sorted_attributes() {
        let signal = json!({
            "tagName": "task-list-update",
            "contents": "",
            "attributes": {"z": 1, "a": null, "m": "x"},
        });
        assert_eq!(
            to_llm_message(&signal),
            json!({"role": "user", "content": "<task-list-update m=\"x\" z=\"1\" />"})
        );
    }

    #[test]
    fn contents_escape_their_own_closing_tag_and_markup() {
        let signal = json!({
            "tagName": "current-task-list",
            "contents": "a < b & </CURRENT-TASK-LIST > c",
            "attributes": {"count": 2},
        });
        assert_eq!(
            to_llm_message(&signal)["content"],
            "<current-task-list count=\"2\">a < b & &lt;/CURRENT-TASK-LIST &gt; c</current-task-list>"
        );
    }

    #[test]
    fn attribute_values_escape_quotes_and_markup() {
        let signal = json!({
            "tagName": "t",
            "contents": "",
            "attributes": {"k": "a\"<b>&"},
        });
        assert_eq!(
            to_llm_message(&signal)["content"],
            "<t k=\"a&quot;&lt;b&gt;&amp;\" />"
        );
    }
}
