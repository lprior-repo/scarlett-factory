use serde_json::{json, Value};
use uuid::Uuid;

use crate::kit::World;

const OK: std::ops::Range<u16> = 200..300;

pub struct Seeded {
    pub notes: Vec<String>,
}

impl World {
    async fn seed_call(
        &self,
        notes: &mut Vec<String>,
        what: &str,
        path: &str,
        body: Value,
    ) -> Option<Value> {
        match self
            .api("POST", Some(self.project), path, Some(&body))
            .await
        {
            Ok((status, reply)) if OK.contains(&status) => Some(reply),
            Ok((status, reply)) => {
                notes.push(format!(
                    "seed {what}: POST {path} answered {status}: {reply}"
                ));
                None
            }
            Err(error) => {
                notes.push(format!("seed {what}: POST {path} failed: {error:#}"));
                None
            }
        }
    }

    pub async fn seed_data(&mut self) -> Seeded {
        let mut notes = Vec::new();
        let agent = self
            .seed_call(
                &mut notes,
                "stored agent",
                "/api/stored/agents",
                json!({
                    "id": "e2e-agent",
                    "name": "E2E Agent",
                    "instructions": "Answer briefly.",
                    "model": {"provider": "openai", "name": "scripted"},
                    "autoPublish": true
                }),
            )
            .await;
        if let Some(agent) = agent {
            let id = agent["id"].as_str().unwrap_or("e2e-agent").to_owned();
            self.ids.insert("agent_id".into(), id.clone());
            self.ids.insert("stored_agent".into(), id);
        }
        let block = self
            .seed_call(
                &mut notes,
                "prompt block",
                "/api/stored/prompt-blocks",
                json!({"name": "E2E Prompt", "description": "seeded", "content": "Hello {{name}}"}),
            )
            .await;
        if let Some(id) = block.as_ref().and_then(|b| b["id"].as_str()) {
            self.ids.insert("prompt_block_id".into(), id.to_owned());
        }
        let variable = self
            .seed_call(
                &mut notes,
                "variable",
                "/api/v1/variables",
                json!({"name": "E2E_VARIABLE", "value": "one", "description": "seeded"}),
            )
            .await;
        if variable.is_some() {
            self.ids
                .insert("variable_name".into(), "E2E_VARIABLE".into());
        }
        let card = self
            .seed_call(
                &mut notes,
                "work item",
                &format!("/web/factory/projects/{}/work-items", self.project),
                json!({"title": "E2E card", "description": "seeded", "board": "work"}),
            )
            .await;
        if let Some(card) = card {
            let item = &card["workItem"];
            let id = item["workItemId"]
                .as_str()
                .or(item["id"].as_str())
                .unwrap_or_default();
            if !id.is_empty() {
                self.ids.insert("work_item_id".into(), id.to_owned());
            }
        }
        let thread = Uuid::new_v4().to_string();
        let session = self
            .seed_call(
                &mut notes,
                "session",
                "/api/agent-controller/code/sessions",
                json!({
                    "factoryProjectId": self.project.to_string(),
                    "sessionId": Uuid::new_v4().to_string(),
                    "threadId": thread
                }),
            )
            .await;
        if let Some(session) = session {
            let thread = session["threadId"].as_str().unwrap_or(&thread).to_owned();
            self.ids.insert("thread_id".into(), thread);
            if let Some(id) = session["sessionId"].as_str() {
                self.ids.insert("sessionId".into(), id.to_owned());
            }
        }
        self.seed_route_entities(&mut notes).await;
        Seeded { notes }
    }

    async fn seed_route_entities(&mut self, notes: &mut Vec<String>) {
        if let Some(agent) = self.ids.get("agent_id") {
            let thread = Uuid::new_v4().to_string();
            if self.seed_call(notes, "playground conversation", &format!("/api/memory/threads?agentId={agent}"),
                json!({"threadId": thread, "resourceId": "route-coverage", "title": "Route coverage conversation", "metadata": {"scarlettChat": {"agentId": agent}}}),
            ).await.is_some() {
                self.ids.insert("playground_thread".into(), thread);
            }
        }
        let source = "version: scarlett/v1\nname: route-coverage\nwhen:\n  manual: {}\nsteps:\n  - id: prepare\n    step: noop\n";
        let run = self.seed_call(notes, "report run", "/api/v1/runs", json!({
            "version": 1, "cwd": "/work", "target": {"path": "route-coverage.yaml"},
            "workflows": {"route-coverage.yaml": {"source": source, "files": {}}}
        })).await;
        if let Some(id) = run.as_ref().and_then(|run| run["id"].as_str()) {
            self.ids.insert("report_run".into(), id.to_owned());
        }
    }
}
