use dioxus::prelude::*;

use crate::{api, routes::Route, shell::ErrorNotice, ui::form_text};

#[derive(Clone, PartialEq)]
struct RoleSkill {
    role: String,
    skill: String,
    label: String,
}

#[derive(Clone, PartialEq)]
struct Submission {
    request_id: String,
    revision: u64,
    role: String,
    skill: String,
    arguments: String,
}

impl Submission {
    fn request_id(
        pending: Option<&Self>,
        revision: u64,
        role: &str,
        skill: &str,
        arguments: &str,
        create: impl FnOnce() -> Result<String, api::ApiError>,
    ) -> Result<String, api::ApiError> {
        match pending.filter(|pending| {
            pending.revision == revision
                && pending.role == role
                && pending.skill == skill
                && pending.arguments == arguments
        }) {
            Some(pending) => Ok(pending.request_id.clone()),
            None => create(),
        }
    }
}

#[derive(Clone, PartialEq)]
enum StartState {
    Ready,
    Sending,
    Queued,
    Failed(String),
}

#[component]
pub(crate) fn StartWork(
    project_id: String,
    card: api::Card,
    phases: Vec<api::Phase>,
    refresh: u64,
) -> Element {
    let choices = role_skills(&phases);
    let initial_role = choices
        .first()
        .map(|choice| choice.role.clone())
        .unwrap_or_default();
    let initial_skill = choices
        .first()
        .map(|choice| choice.skill.clone())
        .unwrap_or_default();
    let mut role = use_signal(|| initial_role);
    let mut skill = use_signal(|| initial_skill);
    let mut state = use_signal(|| StartState::Ready);
    let mut submission = use_signal(|| None::<Submission>);
    let mut accepted_request = use_signal(|| None::<String>);
    let project = project_id.clone();
    let decision_project = project_id.clone();
    let item = card.id.clone();
    let item_id = item.clone();
    let mut decisions = use_resource(use_reactive!(|(decision_project, item_id, refresh)| {
        let request = accepted_request();
        async move {
            let _ = refresh;
            api::latest_work_item_decision(&decision_project, &item_id, request.as_deref()).await
        }
    }));
    let status = decisions.read();
    let role_defaults: Vec<(String, String)> =
        choices.iter().fold(Vec::new(), |mut roles, choice| {
            if !roles.iter().any(|(existing, _)| existing == &choice.role) {
                roles.push((choice.role.clone(), choice.skill.clone()));
            }
            roles
        });
    let role_labels: Vec<(String, String)> =
        choices.iter().fold(Vec::new(), |mut roles, choice| {
            if !roles.iter().any(|(existing, _)| existing == &choice.role) {
                roles.push((choice.role.clone(), choice.label.clone()));
            }
            roles
        });
    let role_skills: Vec<(String, Vec<String>)> =
        choices.iter().fold(Vec::new(), |mut groups, choice| {
            if let Some((_, skills)) = groups
                .iter_mut()
                .find(|(existing, _)| existing == &choice.role)
            {
                skills.push(choice.skill.clone());
            } else {
                groups.push((choice.role.clone(), vec![choice.skill.clone()]));
            }
            groups
        });
    let (active_role, active_skill) = active_choice(&choices, &role(), &skill());
    let selected = role_skills.iter().any(|(choice_role, skills)| {
        choice_role == &active_role && skills.iter().any(|choice| choice == &active_skill)
    });
    rsx! {
        section { class: "work-item-start", "data-testid": "work-item-start",
            h3 { "Start work" }
            for session in card.session_views().filter(|session| !session.session_id.is_empty() && !session.thread_id.is_empty()) {
                Link { key: "{session.role}/{session.thread_id}",
                    to: if session.session_id == session.thread_id {
                        Route::UserSession { project_id: project_id.clone(), thread_id: session.thread_id.to_owned() }
                    } else {
                        Route::WorkspaceSession { project_id: project_id.clone(), workspace_id: session.session_id.to_owned(), thread_id: session.thread_id.to_owned(), sessionId: None }
                    },
                    "Watch {session.role} session"
                }
                crate::card_run_approval::CardRunApproval {
                    key: "{session.role}/{session.session_id}/{session.thread_id}",
                    project_id: project_id.clone(),
                    session_id: session.session_id.to_owned(),
                    thread_id: session.thread_id.to_owned(),
                }
                StopRun {
                    project_id: project_id.clone(),
                    session_id: session.session_id.to_owned(),
                    thread_id: session.thread_id.to_owned(),
                    refresh,
                }
            }
            if choices.is_empty() {
                p { class: "muted", "No runnable roles or skills are configured for this work item." }
            } else {
                form {
                onsubmit: move |event| {
                    event.prevent_default();
                    if matches!(state(), StartState::Sending) { return; }
                    let Some(role_value) = form_text(&event, "run-role") else { return; };
                    let Some(skill_value) = form_text(&event, "run-skill") else { return; };
                    let arguments = form_text(&event, "run-arguments").unwrap_or_default();
                    let project = project.clone();
                    let item = item.clone();
                    let revision = card.revision;
                    let request_id = match Submission::request_id(
                        submission.peek().as_ref(), revision, &role_value, &skill_value, &arguments,
                        api::automation_request_id,
                    ) {
                        Ok(request_id) => request_id,
                        Err(error) => { state.set(StartState::Failed(error.to_string())); return; }
                    };
                    if submission.peek().as_ref().is_none_or(|pending| pending.request_id != request_id) {
                        submission.set(Some(Submission {
                            request_id: request_id.clone(), revision,
                            role: role_value.clone(), skill: skill_value.clone(), arguments: arguments.clone(),
                        }));
                    }
                    state.set(StartState::Sending);
                    spawn(async move {
                        match api::start_automation_run(&project, &item, request_id.clone(), revision, &role_value, &skill_value, &arguments).await {
                            Ok(result) if matches!(result.status.as_str(), "committed" | "replayed") => {
                                submission.set(None);
                                accepted_request.set(Some(request_id));
                                state.set(StartState::Queued);
                            }
                            Ok(result) => {
                                submission.set(None);
                                state.set(StartState::Failed(result.code.unwrap_or_else(|| format!("Run was {}", result.status))));
                            }
                            Err(error) => state.set(StartState::Failed(error.to_string())),
                        }
                    });
                },
                label { r#for: "run-role", "Role" }
                select {
                    id: "run-role", name: "run-role", value: "{active_role}", disabled: matches!(state(), StartState::Sending),
                    onchange: move |event| {
                        let selected_role = event.value();
                        role.set(selected_role.clone());
                        if let Some((_, default_skill)) = role_defaults.iter().find(|(choice, _)| choice == &selected_role) {
                            skill.set(default_skill.clone());
                        }
                    },
                    for (choice, label) in &role_labels {
                        option { value: "{choice}", selected: choice == &active_role, "{label}" }
                    }
                }
                label { r#for: "run-skill", "Skill" }
                select {
                    id: "run-skill", name: "run-skill", value: "{active_skill}", disabled: matches!(state(), StartState::Sending),
                    onchange: move |event| skill.set(event.value()),
                    for (choice_role, skills) in &role_skills {
                        if choice_role == &active_role {
                            for choice_skill in skills {
                                option { value: "{choice_skill}", selected: choice_skill == &active_skill, "{choice_skill}" }
                            }
                        }
                    }
                }
                label { r#for: "run-arguments", "Arguments" }
                textarea { id: "run-arguments", name: "run-arguments", maxlength: 4096, disabled: matches!(state(), StartState::Sending) }
                crate::ui::Button { primary: true, submit: true, disabled: matches!(state(), StartState::Sending) || !selected,
                    if matches!(state(), StartState::Sending) { "Queueing…" } else { "Start work" }
                }
                }
            }
            match state() {
                StartState::Queued => rsx! { p { role: "status", "Run request accepted; execution has not been confirmed." } },
                StartState::Failed(message) if message.contains("Factory source control storage is unavailable") => rsx! {
                    p { class: "error", role: "alert", "This project is not linked to a source-control repository." }
                    Link { to: Route::Settings { project_id: project_id.clone(), section: "repositories".into() }, "Connect a repository" }
                },
                StartState::Failed(message) => rsx! { ErrorNotice { message } },
                StartState::Sending => rsx! { p { role: "status", "Submitting run request…" } },
                StartState::Ready => rsx! {},
            }
            match &*status {
                Some(Ok(Some(decision))) if decision.status == "proposed" => rsx! {
                    p { class: "muted", "Awaiting approval; this run has not started." }
                    p { class: "muted", "Latest run status: proposed" }
                    Link {
                        to: Route::RuleDecisions {
                            project_id: project_id.clone(),
                            group: Some("proposed".to_owned()),
                            fragment: format!("decision-{}", decision.id),
                        },
                        "Review this run"
                    }
                    " "
                    Link { to: Route::RuleDecisions { project_id: project_id.clone(), group: Some("proposed".to_owned()), fragment: String::new() }, "Browse proposed runs" }
                },
                Some(Ok(Some(decision))) if decision.status == "failed"
                    && decision.last_error.as_deref() == Some(scarlett_core::contracts::factory_dispatch_errors::RUN_STOPPED) => rsx! {
                    p { class: "muted", "Latest run status: stopped" }
                },
                Some(Ok(Some(decision))) if matches!(decision.status.as_str(), "dismissed" | "superseded") => rsx! {
                    p { class: "muted", "Latest run status: {decision.status}; this run will not execute." }
                    if let Some(reason) = decision.last_error.as_deref().or(decision.failure_code.as_deref()) { p { class: "error", "{reason}" } }
                },
                Some(Ok(Some(decision))) => rsx! {
                    p { class: "muted", "Latest run status: {decision.status}" }
                    if let Some(reason) = decision.last_error.as_deref().or(decision.failure_code.as_deref()) { p { class: "error", "{reason}" } }
                },
                Some(Ok(None)) => rsx! { p { class: "muted", "No persisted run status for this work item yet." } },
                Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
                None => rsx! { p { role: "status", "Loading persisted run status…" } },
            }
            button { r#type: "button", onclick: move |_| decisions.restart(), "Refresh run status" }
            crate::board_outcome::BoardOutcome { key: "{project_id}/{card.id}", project: project_id.clone(), card: card.id.clone(), refresh }
            if card.metadata.open_pull_request_number.is_some() {
                crate::board_change_request::BoardChangeRequest { key: "{project_id}/{card.id}", project: project_id, card: card.id.clone(), refresh }
            }
        }
    }
}

/// Shown only while the session has a live run; uses the session's own abort route.
#[component]
fn StopRun(project_id: String, session_id: String, thread_id: String, refresh: u64) -> Element {
    let mut state = use_signal(|| StopState::Ready);
    let lookup_project = project_id.clone();
    let mut running = use_resource(use_reactive!(|(lookup_project, thread_id, refresh)| async move {
        let _ = refresh;
        api::active_threads(&lookup_project)
            .await
            .map(|active| active.may_run(&thread_id))
    }));
    // A later run in the same session starts with a fresh control.
    use_effect(move || {
        if matches!(&*running.read(), Some(Ok(false))) {
            state.set(StopState::Ready);
        }
    });
    if matches!(&*running.read(), None | Some(Ok(false))) {
        return rsx! {};
    }
    rsx! {
        button {
            r#type: "button", "data-testid": "stop-run",
            disabled: matches!(state(), StopState::Sending),
            onclick: move |_| {
                let session_id = session_id.clone();
                let project_id = project_id.clone();
                state.set(StopState::Sending);
                spawn(async move {
                    match api::stop_session(&project_id, &session_id).await {
                        Ok(()) => state.set(StopState::Requested),
                        Err(error) => state.set(StopState::Failed(error.to_string())),
                    }
                    running.restart();
                });
            },
            "Stop run"
        }
        match state() {
            StopState::Requested => rsx! { p { role: "status", "Stop requested. You can move the work item once the run has ended." } },
            StopState::Failed(message) => rsx! { ErrorNotice { message } },
            StopState::Ready | StopState::Sending => rsx! {},
        }
    }
}

#[derive(Clone, PartialEq)]
enum StopState {
    Ready,
    Sending,
    Requested,
    Failed(String),
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::{Submission, active_choice, role_skills};
    use crate::api::Phase;

    #[test]
    fn retry_reuses_request_id_only_for_the_same_run_payload() {
        let pending = Submission {
            request_id: "stable-request-id".to_owned(),
            revision: 12,
            role: "work".to_owned(),
            skill: "factory-implement".to_owned(),
            arguments: "--safe".to_owned(),
        };
        let generated = Cell::new(0);
        let mut create = || {
            let next = generated.get() + 1;
            generated.set(next);
            Ok(format!("generated-{next}"))
        };

        assert_eq!(
            Submission::request_id(
                Some(&pending),
                12,
                "work",
                "factory-implement",
                "--safe",
                &mut create
            )
            .unwrap(),
            "stable-request-id",
        );
        assert_eq!(generated.get(), 0);
        for (revision, role, skill, arguments) in [
            (13, "work", "factory-implement", "--safe"),
            (12, "review", "factory-implement", "--safe"),
            (12, "work", "factory-review", "--safe"),
            (12, "work", "factory-implement", "--unsafe"),
        ] {
            assert_eq!(
                Submission::request_id(
                    Some(&pending),
                    revision,
                    role,
                    skill,
                    arguments,
                    &mut create
                )
                .unwrap(),
                format!("generated-{}", generated.get()),
            );
        }
    }

    #[test]
    fn active_choice_keeps_valid_selections_and_repairs_stale_ones() {
        let phases: Vec<Phase> = serde_json::from_value(serde_json::json!([
            {
                "key": "execute",
                "name": "Execute",
                "kind": "working",
                "runner": { "context": "work", "skill": "factory-execute" }
            },
            {
                "key": "review",
                "name": "Review",
                "kind": "working",
                "runner": { "context": "review", "skill": "factory-review" }
            },
            {
                "key": "default-role",
                "name": "Default Role",
                "kind": "working",
                "runner": { "skill": "factory-default" }
            }
        ]))
        .unwrap();
        let choices = role_skills(&phases);

        assert_eq!(
            active_choice(&choices, "review", "factory-review"),
            ("review".to_owned(), "factory-review".to_owned()),
        );
        assert_eq!(
            active_choice(&choices, "work", "factory-default"),
            ("work".to_owned(), "factory-default".to_owned()),
        );
        assert_eq!(
            active_choice(&choices, "review", "factory-execute"),
            ("review".to_owned(), "factory-review".to_owned()),
        );
        assert_eq!(
            active_choice(&choices, "removed", "factory-default"),
            ("work".to_owned(), "factory-default".to_owned()),
        );
        assert_eq!(
            active_choice(&choices, "removed", "factory-review"),
            ("work".to_owned(), "factory-execute".to_owned()),
        );
        assert_eq!(
            active_choice(&[], "work", "factory-execute"),
            (String::new(), String::new())
        );
    }

    #[test]
    fn stop_is_offered_for_a_running_thread_or_a_cut_off_list() {
        let active = |body: serde_json::Value| {
            serde_json::from_value::<crate::api::ActiveThreads>(body).unwrap()
        };
        let running = active(serde_json::json!({"runs":[{"runId":"r","threadId":"mine"}]}));
        assert!(running.may_run("mine"));
        assert!(!running.may_run("other"));
        assert!(active(serde_json::json!({"runs":[],"truncated":true})).may_run("mine"));
    }

    #[test]
    fn role_skills_reads_nested_runners_from_native_board_definition() {
        let phases: Vec<Phase> = serde_json::from_value(serde_json::json!([
            {
                "key": "plan",
                "name": "Plan",
                "kind": "working",
                "runner": { "context": "plan", "skill": "factory-plan" }
            },
            {
                "key": "execute",
                "name": "Execute",
                "kind": "working",
                "runner": { "context": "work", "skill": "factory-execute" }
            },
            {
                "key": "review",
                "name": "Review",
                "kind": "working",
                "runner": { "context": "review", "skill": "factory-review" }
            },
            {
                "key": "default-role",
                "name": "Default Role",
                "kind": "working",
                "runner": { "skill": "factory-default" }
            }
        ]))
        .unwrap();

        let choices = role_skills(&phases);
        assert_eq!(
            choices
                .iter()
                .map(|choice| (choice.role.as_str(), choice.skill.as_str()))
                .collect::<Vec<_>>(),
            [
                ("work", "factory-execute"),
                ("review", "factory-review"),
                ("work", "factory-default"),
            ]
        );
    }
}
fn active_choice(
    choices: &[RoleSkill],
    current_role: &str,
    current_skill: &str,
) -> (String, String) {
    let role = if choices.iter().any(|choice| choice.role == current_role) {
        current_role.to_owned()
    } else {
        choices
            .first()
            .map(|choice| choice.role.clone())
            .unwrap_or_default()
    };
    let skill = choices
        .iter()
        .find(|choice| choice.role == role && choice.skill == current_skill)
        .or_else(|| choices.iter().find(|choice| choice.role == role))
        .map(|choice| choice.skill.clone())
        .unwrap_or_default();
    (role, skill)
}

fn role_skills(phases: &[api::Phase]) -> Vec<RoleSkill> {
    let mut choices: Vec<RoleSkill> = Vec::new();
    for phase in phases
        .iter()
        .filter(|phase| phase.kind == api::PhaseKind::Working)
    {
        let Some(runner) = phase.runner.as_ref() else {
            continue;
        };
        let role = runner.context.as_deref().unwrap_or("work");
        if !matches!(role, "work" | "review") {
            continue;
        }
        let Some(skill) = runner
            .skill
            .as_deref()
            .filter(|skill| !skill.trim().is_empty())
        else {
            continue;
        };
        let label = format!("{} ({role})", phase.name);
        if choices
            .iter()
            .any(|choice| choice.role == role && choice.skill == skill)
        {
            continue;
        }
        choices.push(RoleSkill {
            role: role.to_owned(),
            skill: skill.to_owned(),
            label,
        });
    }
    choices
}
