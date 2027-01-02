mod reads;

use dioxus::prelude::*;

use crate::{dates, routes::Route, shell::ErrorNotice};
use reads::{
    Schedule, ScheduleError, ScheduleInput, Trigger, Workflow, action, create, delete, schedules,
    triggers, update, workflows,
};

type Catalog = std::collections::BTreeMap<String, Workflow>;

struct Draft {
    id: Option<String>,
    workflow_id: String,
    cron: String,
    timezone: String,
    input: String,
    issues: FormIssues,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            id: None,
            workflow_id: String::new(),
            cron: "0 * * * *".into(),
            timezone: "UTC".into(),
            input: "{}".into(),
            issues: FormIssues::default(),
        }
    }
}

impl Draft {
    fn edit(schedule: &Schedule) -> Self {
        Self {
            id: Some(schedule.id.clone()),
            workflow_id: schedule.workflow_id.clone().unwrap_or_default(),
            cron: schedule.cron.clone(),
            timezone: schedule.timezone.clone().unwrap_or_else(|| "UTC".into()),
            input: format!("{:#}", schedule.input_data),
            issues: FormIssues::default(),
        }
    }

    fn submission(&self) -> Result<ScheduleInput, String> {
        let input_data = crate::ui::parse_workflow_input(&self.input)?;
        Ok(ScheduleInput {
            workflow_id: self.id.is_none().then(|| self.workflow_id.clone()),
            cron: self.cron.clone(),
            timezone: self.timezone.clone(),
            input_data,
        })
    }

    fn remove(&mut self, id: &str) {
        if self.id.as_deref() == Some(id) {
            *self = Self::default();
        }
    }
}

#[derive(Default)]
struct FormIssues {
    summary: Option<String>,
    cron: Option<String>,
    timezone: Option<String>,
    workflow: Option<String>,
    input: Option<String>,
}

impl From<ScheduleError> for FormIssues {
    fn from(error: ScheduleError) -> Self {
        let mut fields = Self::default();
        if error.issues.is_empty() {
            fields.summary = Some(error.summary);
        }
        for issue in error.issues {
            match issue.field.as_str() {
                "cron" => fields.cron = Some(issue.message),
                "timezone" => fields.timezone = Some(issue.message),
                "workflowId" => fields.workflow = Some(issue.message),
                "inputData" => fields.input = Some(issue.message),
                _ => fields.summary = Some(issue.message),
            }
        }
        fields
    }
}

#[derive(Clone, PartialEq, Eq)]
struct HistoryRequest {
    id: String,
    generation: u64,
}

#[derive(Default)]
struct History {
    current: Option<HistoryRequest>,
    result: Option<Result<Vec<Trigger>, ScheduleError>>,
    generation: u64,
}

impl History {
    fn begin(&mut self, id: String) -> HistoryRequest {
        self.generation = self.generation.wrapping_add(1);
        let request = HistoryRequest {
            id,
            generation: self.generation,
        };
        self.current = Some(request.clone());
        self.result = None;
        request
    }

    fn finish(&mut self, request: &HistoryRequest, result: Result<Vec<Trigger>, ScheduleError>) {
        if self.current.as_ref() == Some(request) {
            self.result = Some(result);
        }
    }

    fn id(&self) -> Option<&str> {
        self.current.as_ref().map(|request| request.id.as_str())
    }

    fn close(&mut self) {
        self.current = None;
        self.result = None;
    }

    fn remove(&mut self, id: &str) {
        if self.id() == Some(id) {
            self.close();
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Pause,
    Resume,
    Run,
}

impl Operation {
    fn path(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Run => "run",
        }
    }
}

#[component]
pub(crate) fn SchedulesScreen(project_id: String) -> Element {
    let mut list = use_resource(schedules);
    let catalog = use_resource({
        let project_id = project_id.clone();
        move || {
            let project_id = project_id.clone();
            async move { workflows(&project_id).await }
        }
    });
    let mut draft = use_signal(Draft::default);
    let mut history = use_signal(History::default);
    let mut operation_error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);

    let open_history = use_callback(move |id: String| {
        let request = history.write().begin(id);
        spawn(async move {
            let result = triggers(&request.id).await;
            history.write().finish(&request, result);
        });
    });
    let edit = use_callback(move |id: String| {
        if busy() {
            return;
        }
        if let Some(Ok(items)) = &*list.peek()
            && let Some(schedule) = items.iter().find(|schedule| schedule.id == id)
        {
            draft.set(Draft::edit(schedule));
        }
    });
    let submit = use_callback(move |()| {
        if busy() {
            return;
        }
        let submitted = draft.peek().submission();
        let input = match submitted {
            Ok(input) => input,
            Err(message) => {
                draft.write().issues = FormIssues {
                    input: Some(message),
                    ..FormIssues::default()
                };
                return;
            }
        };
        let id = draft.peek().id.clone();
        busy.set(true);
        draft.write().issues = FormIssues::default();
        spawn(async move {
            let result = match id {
                Some(id) => update(&id, &input).await,
                None => create(&input).await,
            };
            match result {
                Ok(_) => {
                    draft.set(Draft::default());
                    list.restart();
                }
                Err(error) => draft.write().issues = error.into(),
            }
            busy.set(false);
        });
    });
    let operate = use_callback(move |(id, operation): (String, Operation)| {
        if busy() {
            return;
        }
        busy.set(true);
        operation_error.set(None);
        spawn(async move {
            match action(&id, operation.path()).await {
                Ok(_) => {
                    list.restart();
                    if operation == Operation::Run && history.peek().id() == Some(id.as_str()) {
                        open_history.call(id);
                    }
                }
                Err(error) => operation_error.set(Some(error.summary)),
            }
            busy.set(false);
        });
    });
    let remove = use_callback(move |id: String| {
        if busy() {
            return;
        }
        if !web_sys::window().is_some_and(|window| {
            window
                .confirm_with_message("Delete this schedule and its trigger history?")
                .unwrap_or(false)
        }) {
            return;
        }
        busy.set(true);
        operation_error.set(None);
        spawn(async move {
            match delete(&id).await {
                Ok(()) => {
                    draft.write().remove(&id);
                    history.write().remove(&id);
                    list.restart();
                }
                Err(error) => operation_error.set(Some(error.summary)),
            }
            busy.set(false);
        });
    });

    let form_key = draft.read().id.clone();
    let busy_now = busy();
    rsx! {
        main { class: "schedules-page", "data-testid": "schedules-page",
            header { class: "schedules-header", h1 { "Schedules" }, Link { to: Route::FactoryHome { project_id }, "Back to factory" } }
            for id in [form_key] {
                ScheduleEditor { key: "{id:?}", draft, catalog, busy: busy_now, on_save: move |_| submit.call(()) }
            }
            if let Some(message) = &*operation_error.read() { ErrorNotice { message: message.clone() } }
            section { class: "schedules-list", "data-testid": "schedules-list",
                h2 { "Scheduled workflows" }
                p { class: "muted", "Run times are shown in your local time." }
                match &*list.read() {
                    None => rsx! { p { role: "status", "Loading schedules…" } },
                    Some(Err(error)) => rsx! {
                        ErrorNotice { message: format!("Could not load schedules: {error}") }
                        button { r#type: "button", onclick: move |_| list.restart(), "Retry schedules" }
                    },
                    Some(Ok(items)) if items.is_empty() => rsx! { p { "No schedules yet." } },
                    Some(Ok(items)) => rsx! {
                        for schedule in items {
                            {schedule_card(schedule, busy_now, edit, operate, remove, open_history)}
                        }
                    },
                }
            }
            {history_view(history)}
        }
    }
}

#[component]
fn ScheduleEditor(
    mut draft: Signal<Draft>,
    catalog: Resource<Result<Catalog, ScheduleError>>,
    busy: bool,
    on_save: EventHandler<()>,
) -> Element {
    let form = draft.read();
    let editing = form.id.is_some();
    let catalog = catalog.read();
    let choices = catalog.as_ref().and_then(|result| result.as_ref().ok());
    let issues = &form.issues;
    rsx! {
        form { class: "schedule-form", "data-testid": "schedule-form",
            onsubmit: move |event| { event.prevent_default(); on_save.call(()); },
            h2 { if editing { "Edit schedule" } else { "Create schedule" } }
            if let Some(id) = &form.id { p { "Schedule: {id}" } }
            if let Some(message) = &issues.summary { ErrorNotice { message: message.clone() } }
            label { r#for: "schedule-workflow", "Workflow" }
            if editing {
                input { id: "schedule-workflow", value: "{form.workflow_id}", readonly: true }
            } else {
                select {
                    id: "schedule-workflow", name: "workflowId", required: true, disabled: busy || choices.is_none(),
                    value: "{form.workflow_id}", aria_invalid: issues.workflow.is_some(),
                    aria_describedby: issues.workflow.as_ref().map(|_| "schedule-workflow-error"),
                    onchange: move |event| draft.write().workflow_id = event.value(),
                    option { value: "", "Choose a workflow" }
                    if let Some(workflows) = choices {
                        for (id, workflow) in workflows {
                            option { key: "{id}", value: "{id}", selected: *id == form.workflow_id, "{workflow.name}" }
                        }
                    }
                }
                match &*catalog {
                    None => rsx! { p { role: "status", "Loading workflows…" } },
                    Some(Err(error)) => rsx! { ErrorNotice { message: format!("Could not load available workflows: {error}") } },
                    Some(Ok(_)) => rsx! {},
                }
            }
            {field_error("schedule-workflow-error", issues.workflow.as_deref())}
            label { r#for: "schedule-cron", "Cron expression" }
            input { id: "schedule-cron", name: "cron", required: true, value: "{form.cron}", disabled: busy,
                aria_invalid: issues.cron.is_some(), aria_describedby: if issues.cron.is_some() { "schedule-cron-error" } else { "schedule-cron-help" },
                oninput: move |event| draft.write().cron = event.value(),
            }
            {field_error("schedule-cron-error", issues.cron.as_deref())}
            if issues.cron.is_none() { p { id: "schedule-cron-help", class: "muted", "For example, 0 * * * * runs hourly." } }
            label { r#for: "schedule-timezone", "Time zone" }
            input { id: "schedule-timezone", name: "timezone", required: true, value: "{form.timezone}", disabled: busy,
                aria_invalid: issues.timezone.is_some(), aria_describedby: issues.timezone.as_ref().map(|_| "schedule-timezone-error"),
                oninput: move |event| draft.write().timezone = event.value(),
            }
            {field_error("schedule-timezone-error", issues.timezone.as_deref())}
            label { r#for: "schedule-input", "JSON input" }
            textarea { id: "schedule-input", name: "inputData", rows: 5, value: "{form.input}", disabled: busy,
                aria_invalid: issues.input.is_some(), aria_describedby: issues.input.as_ref().map(|_| "schedule-input-error"),
                oninput: move |event| draft.write().input = event.value(),
            }
            {field_error("schedule-input-error", issues.input.as_deref())}
            div { class: "schedule-actions",
                crate::ui::Button { primary: true, submit: true, disabled: busy || (!editing && form.workflow_id.is_empty()),
                    if busy { "Working…" } else if editing { "Save changes" } else { "Create schedule" }
                }
                if editing {
                    button { r#type: "button", disabled: busy, onclick: move |_| draft.set(Draft::default()), "Cancel edit" }
                }
            }
        }
    }
}

fn field_error(id: &'static str, message: Option<&str>) -> Element {
    rsx! { if let Some(message) = message { p { id, class: "error", role: "alert", "{message}" } } }
}

fn readable_time(ms: i64) -> String {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
    if date.get_time().is_finite()
        && let Some(iso) = date.to_iso_string().as_string()
    {
        return dates::decision_time(&iso);
    }
    "Not available".into()
}

fn schedule_card(
    schedule: &Schedule,
    busy: bool,
    edit: Callback<String>,
    action: Callback<(String, Operation)>,
    delete: Callback<String>,
    history: Callback<String>,
) -> Element {
    let id = &schedule.id;
    let target = schedule
        .workflow_id
        .as_deref()
        .or(schedule.agent_id.as_deref())
        .unwrap_or("Scheduled target");
    let timezone = schedule.timezone.as_deref().unwrap_or("UTC");
    let next = readable_time(schedule.next_fire_at);
    let pause = schedule.status == "active";
    let fire = action;
    rsx! {
        article { key: "{id}", class: "schedule-card", "data-testid": "schedule-card", "data-schedule-id": "{id}",
            h3 { "{target}" }
            p { "{schedule.cron} · {timezone}" }
            p { "Status: {schedule.status}" }
            p { "Next run: {next}" }
            if let Some(last) = schedule.last_fire_at { p { "Last run: {readable_time(last)}" } }
            div { class: "schedule-actions",
                button { r#type: "button", onclick: { let id = id.clone(); move |_| edit.call(id.clone()) }, disabled: busy || schedule.workflow_id.is_none(), "Edit" }
                button { r#type: "button", onclick: { let id = id.clone(); move |_| action.call((id.clone(), if pause { Operation::Pause } else { Operation::Resume })) }, disabled: busy, if pause { "Pause" } else { "Resume" } }
                button { r#type: "button", onclick: { let id = id.clone(); move |_| fire.call((id.clone(), Operation::Run)) }, disabled: busy, "Run now" }
                button { r#type: "button", onclick: { let id = id.clone(); move |_| history.call(id.clone()) }, "Past triggers" }
                button { r#type: "button", onclick: { let id = id.clone(); move |_| delete.call(id.clone()) }, disabled: busy, "Delete" }
            }
        }
    }
}

fn history_view(mut history: Signal<History>) -> Element {
    let state = history.read();
    rsx! {
        if let Some(id) = state.id() {
            section { class: "schedule-triggers", "data-testid": "schedule-triggers",
                h2 { "Past triggers" }
                p { "Schedule: {id}" }
                button { r#type: "button", onclick: move |_| history.write().close(), "Close trigger history" }
                match &state.result {
                    Some(Ok(rows)) if rows.is_empty() => rsx! { p { "No past triggers." } },
                    Some(Ok(rows)) => rsx! {
                        ol {
                            for row in rows {
                                li { key: "{row.id}",
                                    "{row.outcome} · scheduled {readable_time(row.scheduled_fire_at)} · ran {readable_time(row.actual_fire_at)}"
                                    if let Some(run_id) = &row.run_id { " · run {run_id}" }
                                    if let Some(error) = &row.error { " · {error}" }
                                }
                            }
                        }
                    },
                    Some(Err(error)) => rsx! { ErrorNotice { message: format!("Could not load trigger history: {error}") } },
                    None => rsx! { p { role: "status", "Loading trigger history…" } },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn saved(id: &str, cron: &str, input: serde_json::Value) -> Schedule {
        serde_json::from_value(json!({
            "id": id, "workflowId": "processor", "cron": cron, "timezone": "UTC",
            "inputData": input, "nextFireAt": 1797970673548_i64, "status": "active"
        }))
        .unwrap()
    }

    #[test]
    fn invalid_json_cannot_build_a_request_and_valid_input_is_sent_verbatim() {
        let mut draft = Draft {
            input: "{broken".into(),
            ..Draft::default()
        };
        assert!(
            draft
                .submission()
                .unwrap_err()
                .starts_with("Invalid JSON input:")
        );
        draft.input = r#"{"phase":"input","messages":[]}"#.into();
        draft.workflow_id = "processor".into();
        let body = serde_json::to_value(draft.submission().unwrap()).unwrap();
        assert_eq!(body["inputData"], json!({"phase":"input","messages":[]}));
        assert_eq!(body["workflowId"], "processor");
    }

    #[test]
    fn switching_edit_drafts_replaces_unsaved_values_and_delete_only_clears_its_own_draft() {
        let mut draft = Draft::edit(&saved("A", "0 * * * *", json!({"name":"first"})));
        draft.input = "null".into();
        draft.cron = "15 * * * *".into();
        assert_eq!(draft.input, "null");
        assert_eq!(draft.cron, "15 * * * *");
        draft = Draft::edit(&saved("B", "30 * * * *", json!({"name":"second"})));
        draft.remove("A");
        assert_eq!(draft.id.as_deref(), Some("B"));
        let body = serde_json::to_value(draft.submission().unwrap()).unwrap();
        assert_eq!(body["cron"], "30 * * * *");
        assert_eq!(body["inputData"], json!({"name":"second"}));
        assert!(body.get("workflowId").is_none());
        draft.remove("B");
        assert!(draft.id.is_none());
        assert_eq!(draft.input, "{}");
    }

    #[test]
    fn stale_history_cannot_overwrite_new_data_or_reopen_after_deletion() {
        let mut history = History::default();
        let a = history.begin("A".into());
        let b = history.begin("B".into());
        history.finish(
            &b,
            Ok(vec![Trigger {
                id: "b-trigger".into(),
                run_id: Some("b-run".into()),
                scheduled_fire_at: 1,
                actual_fire_at: 2,
                outcome: "succeeded".into(),
                error: None,
            }]),
        );
        history.finish(
            &a,
            Err(ScheduleError {
                summary: "old failure".into(),
                issues: vec![],
            }),
        );
        history.remove("A");
        assert_eq!(history.id(), Some("B"));
        assert!(
            matches!(&history.result, Some(Ok(rows)) if rows.first().is_some_and(|row| row.id == "b-trigger"))
        );
        let new_b = history.begin("B".into());
        history.finish(&b, Ok(Vec::new()));
        assert!(history.result.is_none());
        history.remove("B");
        history.finish(&new_b, Ok(Vec::new()));
        assert!(history.id().is_none());
        assert!(history.result.is_none());
    }
}
