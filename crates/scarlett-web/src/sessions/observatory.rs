use dioxus::prelude::*;
use serde::Deserialize;

use super::SessionPage;
use crate::{api, dates::decision_time, shell::ErrorNotice};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Proposed,
    Queued,
    Running,
    Completed,
    Stopped,
    Verified,
    Integrated,
}

impl Stage {
    fn label(self) -> &'static str {
        match self {
            Self::Proposed => "Proposed",
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Completed => "Completed, not yet verified",
            Self::Stopped => "Stopped",
            Self::Verified => "Verified",
            Self::Integrated => "Integrated",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Attempt {
    run_id: String,
    role: Option<String>,
    attempt: Option<i64>,
    model: Option<String>,
    started_at: chrono::DateTime<chrono::Utc>,
    ended_at: Option<chrono::DateTime<chrono::Utc>>,
    outcome: Option<String>,
    failure: Option<String>,
    tokens: Option<i64>,
    cost_usd: Option<f64>,
    session_id: Option<String>,
    thread_id: Option<String>,
}

impl Attempt {
    fn title(&self) -> String {
        let role = self.role.as_deref().unwrap_or("agent");
        self.attempt.map_or_else(|| role.to_owned(), |number| format!("{role} · attempt {number}"))
    }

    fn duration(&self) -> String {
        self.ended_at.map_or_else(
            || "In progress".to_owned(),
            |ended| {
                let seconds = (ended - self.started_at).num_seconds().max(0);
                if seconds < 60 { format!("{seconds} s") } else { format!("{} min {} s", seconds / 60, seconds % 60) }
            },
        )
    }

    fn cost(&self) -> String {
        self.cost_usd.map_or_else(|| "Not recorded".to_owned(), |cost| format!("${cost:.4}"))
    }

    fn outcome(&self) -> String {
        match (&self.outcome, &self.failure) {
            (None, _) => "Running".to_owned(),
            (Some(outcome), None) => outcome.replace('_', " "),
            (Some(outcome), Some(failure)) => format!("{outcome}: {}", failure.replace('_', " ")),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Snapshot {
    goal: Option<String>,
    stage: Stage,
    blocker: Option<String>,
    attempts: Vec<Attempt>,
}

#[component]
pub(crate) fn Observatory(project: String, card: ReadSignal<api::Card>, refresh: ReadSignal<u64>) -> Element {
    let mut selected = use_signal(|| None::<String>);
    let mut following = use_signal(|| false);
    let scope = project.clone();
    let mut snapshot = use_resource(move || {
        let project = scope.clone();
        let id = card.read().id.clone();
        refresh.read();
        async move {
            let url = format!("/api/v1/board_items/observatory?id={}", api::encode(&id));
            api::get_project::<Snapshot>(&url, &project).await
        }
    });
    let state = snapshot.read();
    let body = match &*state {
        None => rsx! { p { role: "status", "Loading agent work…" } },
        Some(Err(error)) => rsx! {
            ErrorNotice { message: error.to_string() }
            button { r#type: "button", onclick: move |_| snapshot.restart(), "Try again" }
        },
        Some(Ok(view)) => {
            let chosen = selected.read();
            let current = view.attempts.iter()
                .find(|attempt| chosen.as_deref() == Some(attempt.run_id.as_str()))
                .or_else(|| view.attempts.first());
            rsx! {
                p { strong { {view.stage.label()} } " · Goal: " {view.goal.as_deref().unwrap_or("Not linked")} }
                if let Some(blocker) = &view.blocker { p { role: "alert", "Blocked: {blocker}" } }
                if let Some(attempt) = current {
                    if view.attempts.len() > 1 {
                        label { "Attempt "
                            select { value: "{attempt.run_id}", onchange: move |event| selected.set(Some(event.value())),
                                for row in &view.attempts {
                                    option { key: "{row.run_id}", value: "{row.run_id}", selected: row.run_id == attempt.run_id,
                                        "{row.title()} · {row.outcome()}"
                                    }
                                }
                            }
                        }
                    }
                    AttemptFacts { attempt: attempt.clone() }
                    if let (Some(session), Some(thread)) = (&attempt.session_id, &attempt.thread_id) {
                        button { r#type: "button", aria_expanded: following(), onclick: move |_| following.toggle(),
                            if following() { "Hide conversation" } else { "Open conversation" }
                        }
                        if following() {
                            SessionPage {
                                key: "{session}/{thread}", project_id: project.clone(), workspace_id: None,
                                session_id_override: Some(session.clone()), thread_id: thread.clone(), embedded: true,
                            }
                        }
                    } else {
                        p { class: "muted", "No conversation was recorded for this attempt." }
                    }
                } else {
                    p { "No agent has started this card." }
                }
            }
        }
    };
    rsx! {
        section { class: "observatory", aria_label: "Agent work",
            h3 { "Agent work" }
            {body}
        }
    }
}

#[component]
fn AttemptFacts(attempt: Attempt) -> Element {
    let started = decision_time(&attempt.started_at.to_rfc3339());
    rsx! {
        dl { class: "observatory-facts",
            dt { "Attempt" } dd { {attempt.title()} }
            dt { "Result" } dd { {attempt.outcome()} }
            dt { "Model" } dd { {attempt.model.as_deref().unwrap_or("Not recorded")} }
            dt { "Started" } dd { "{started}" }
            dt { "Time" } dd { {attempt.duration()} }
            dt { "Cost" } dd { {attempt.cost()} }
            dt { "Tokens" } dd { {attempt.tokens.map_or_else(|| "Not recorded".to_owned(), |tokens| tokens.to_string())} }
        }
    }
}
