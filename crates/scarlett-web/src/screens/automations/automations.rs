use dioxus::prelude::*;

use super::api::{self, Automation, RequestError};
use super::common_ui::{
    self, ConfirmDialog, ErrorState, Loading, Toast, access_error, automation_path,
    automations_path, navigate, replace_query, request_error,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TriggerFilter {
    #[default]
    All,
    Manual,
    Scheduled,
}

impl TriggerFilter {
    fn from_query(value: &str) -> Self {
        match value {
            "manual" => Self::Manual,
            "scheduled" => Self::Scheduled,
            _ => Self::All,
        }
    }

    fn matches(self, automation: &Automation) -> bool {
        match self {
            Self::All => true,
            Self::Manual => automation.schedules().next().is_none(),
            Self::Scheduled => automation.schedules().next().is_some(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PendingAction {
    automation: Automation,
    kind: ActionKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActionKind {
    Run,
    Delete,
}

#[derive(Clone, Debug)]
struct AutomationOverride {
    generation: u64,
    record: Automation,
}

#[derive(Clone, Debug, Default)]
struct AutomationListState {
    records: Vec<Automation>,
    loaded: bool,
    generation: u64,
    request: u64,
    override_record: Option<AutomationOverride>,
    error: Option<RequestError>,
}

impl AutomationListState {
    fn begin_mutation(&mut self, replacement: Automation) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.request = self.request.wrapping_add(1);
        self.error = None;
        self.override_record = Some(AutomationOverride {
            generation: self.generation,
            record: replacement,
        });
        self.generation
    }

    fn mutation_succeeded(&mut self, generation: u64, id: &str, record: Automation) {
        if self.generation == generation
            && let Some(override_record) = &mut self.override_record
            && override_record.generation == generation
            && override_record.record.id == id
        {
            override_record.record = record;
            self.error = None;
        }
    }

    fn mutation_failed(&mut self, generation: u64, id: &str) {
        if self.generation == generation
            && self
                .override_record
                .as_ref()
                .is_some_and(|record| record.generation == generation && record.record.id == id)
        {
            self.override_record = None;
            self.generation = self.generation.wrapping_add(1);
            self.request = self.request.wrapping_add(1);
        }
    }

    fn begin_fetch(&mut self) -> (u64, u64) {
        self.request = self.request.wrapping_add(1);
        (self.generation, self.request)
    }

    fn finish_fetch(
        &mut self,
        generation: u64,
        request: u64,
        result: Result<Vec<Automation>, RequestError>,
    ) {
        if self.generation != generation || self.request != request {
            return;
        }
        match result {
            Ok(records) => {
                self.loaded = true;
                self.error = None;
                self.records = records;
                if self
                    .override_record
                    .as_ref()
                    .is_some_and(|record| record.generation == generation)
                {
                    self.override_record = None;
                }
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn visible_records(&self) -> Vec<Automation> {
        self.records
            .iter()
            .map(|record| match &self.override_record {
                Some(override_record)
                    if override_record.generation == self.generation
                        && override_record.record.id == record.id =>
                {
                    override_record.record.clone()
                }
                _ => record.clone(),
            })
            .collect()
    }
}

pub fn filtered_automations<'a>(
    automations: &'a [Automation],
    query: &str,
    trigger: &str,
) -> Vec<&'a Automation> {
    let filter = TriggerFilter::from_query(trigger);
    automations
        .iter()
        .filter(|automation| automation.matches(query) && filter.matches(automation))
        .collect()
}

#[component]
pub fn AutomationsScreen(project_id: String) -> Element {
    let query_params = common_ui::current_query();
    let search = query_params.value("q");
    let trigger = query_params.value("trigger");
    let mut refresh = use_signal(|| 0u32);
    let mut toast = use_signal(|| None::<(String, bool)>);
    let mut pending = use_signal(|| None::<PendingAction>);
    let mut action_error = use_signal(|| None::<String>);
    let mut running = use_signal(|| None::<String>);
    let mut deleting = use_signal(|| false);
    let mut toggling = use_signal(|| None::<(String, String)>);
    let mut list_state = use_signal(AutomationListState::default);
    let request_project_id = project_id.clone();
    let toggle_project_id = project_id.clone();
    let run_project_id = project_id.clone();
    let delete_project_id = project_id.clone();
    let mut automations = use_resource(move || {
        let project_id = request_project_id.clone();
        async move {
            refresh();
            let (generation, request) = list_state.write().begin_fetch();
            let result = api::automations(&project_id).await;
            list_state.write().finish_fetch(generation, request, result);
        }
    });
    let current_path = automations_path(&project_id);
    let list = list_state();
    let loaded = list.loaded.then(|| list.visible_records());

    rsx! {
        main { class: "automations-page", "data-testid": "automations-screen",
            div { class: "automations-page-header",
                h1 { "Automations" }
                Link { class: "automations-primary", to: NavigationTarget::Internal(format!("{current_path}/new")), "New automation" }
            }
            if let Some(error) = &list.error {
                if let Some(element) = access_error(error) {
                    {element}
                } else {
                    ErrorState { title: "Could not load automations".to_owned(), message: request_error(error, "Try again."), on_retry: move |_| *refresh.write() = refresh().wrapping_add(1) }
                }
            }
            if loaded.is_none() && list.error.is_none() {
                Loading { message: "Loading automations…".to_owned() }
            } else if let Some(records) = loaded {
                AutomationList {
                    project_id: project_id.clone(),
                    automations: records,
                    query: search,
                    trigger,
                    pending: pending(),
                    action_error: action_error(),
                    running: running(),
                    deleting: deleting(),
                    toggling: toggling(),
                    on_action: move |action| pending.set(Some(action)),
                    on_toggle: move |(automation, schedule_id): (Automation, String)| {
                        let toggle_project_id = toggle_project_id.clone();
                        if toggling().is_some() {
                            return;
                        }
                        let mut replacement = automation.clone();
                        for trigger in &mut replacement.triggers {
                            if trigger.id() == schedule_id.as_str() {
                                trigger.set_enabled(!trigger.enabled());
                            }
                        }
                        let resumed = replacement.triggers.iter()
                            .find(|trigger| trigger.id() == schedule_id.as_str())
                            .is_some_and(|trigger| trigger.enabled());
                        let id = automation.id.clone();
                        let revision = automation.revision.clone();
                        let name = automation.name.clone();
                        let generation = list_state.write().begin_mutation(replacement.clone());
                        toggling.set(Some((id.clone(), schedule_id.clone())));
                        action_error.set(None);
                        let toggle_id = toggle_project_id.clone();
                        spawn(async move {
                            let result = api::replace_automation(&toggle_id, &id, &revision, &replacement.replacement()).await;
                            match result {
                                Ok(updated) => {
                                    list_state.write().mutation_succeeded(generation, &id, updated);
                                    toast.set(Some((format!("Schedule “{schedule_id}” {} for “{name}”.", if resumed { "resumed" } else { "paused" }), false)));
                                    automations.restart();
                                }
                                Err(error) if error.status == Some(409) => {
                                    list_state.write().mutation_failed(generation, &id);
                                    action_error.set(Some("This automation changed since it was loaded. Reloading the latest settings; please try again.".to_owned()));
                                    *refresh.write() = refresh().wrapping_add(1);
                                }
                                Err(error) => {
                                    list_state.write().mutation_failed(generation, &id);
                                    action_error.set(Some(request_error(&error, &format!("Couldn't {} the schedule. Please try again.", if resumed { "resume" } else { "pause" }))));
                                }
                            }
                            toggling.set(None);
                        });
                    },
                    on_clear_error: move |_| action_error.set(None),
                    on_run: move |automation: Automation| {
                        let run_project_id = run_project_id.clone();
                        let id = automation.id.clone();
                        let run_id_project = run_project_id.clone();
                        running.set(Some(id.clone()));
                        action_error.set(None);
                        spawn(async move {
                            match api::create_automation_run(&run_id_project, &id).await {
                                Ok(run_id) => navigate(common_ui::run_path(&run_id_project, &run_id)),
                                Err(error) => action_error.set(Some(request_error(&error, "Could not start the run."))),
                            }
                            running.set(None);
                            pending.set(None);
                        });
                    },
                    on_delete: move |automation: Automation| {
                        if deleting() { return; }
                        let id = automation.id.clone();
                        let revision = automation.revision.clone();
                        let delete_id_project = delete_project_id.clone();
                        deleting.set(true);
                        spawn(async move {
                            match api::delete_automation(&delete_id_project, &id, &revision).await {
                                Ok(()) => { toast.set(Some(("Automation deleted.".to_owned(), false))); *refresh.write() = refresh().wrapping_add(1); }
                                Err(error) => action_error.set(Some(request_error(&error, "Could not delete the automation."))),
                            }
                            deleting.set(false);
                            pending.set(None);
                        });
                    },
                    on_cancel: move |_| pending.set(None),
                }
            }
            if let Some((message, error)) = toast() {
                Toast { message, error, on_dismiss: move |_| toast.set(None) }
            }
        }
    }
}

#[component]
fn AutomationList(
    project_id: String,
    automations: Vec<Automation>,
    query: String,
    trigger: String,
    pending: Option<PendingAction>,
    action_error: Option<String>,
    running: Option<String>,
    deleting: bool,
    toggling: Option<(String, String)>,
    on_action: EventHandler<PendingAction>,
    on_toggle: EventHandler<(Automation, String)>,
    on_clear_error: EventHandler<()>,
    on_run: EventHandler<Automation>,
    on_delete: EventHandler<Automation>,
    on_cancel: EventHandler<()>,
) -> Element {
    let current_path = automations_path(&project_id);
    let search_path = current_path.clone();
    let filter_path = current_path.clone();
    let search_trigger = trigger.clone();
    let filter_query = query.clone();
    let filtered = filtered_automations(&automations, &query, &trigger);
    rsx! {
        section {
            form { class: "automations-filters", onsubmit: |event| event.prevent_default(),
                label { r#for: "automation-search", "Search" }
                input { id: "automation-search", r#type: "search", value: "{query}",
                    placeholder: "Search name, workflow, repository, or source…",
                    oninput: move |event| replace_query(search_path.clone(), &common_ui::current_query(), &[("q", Some(event.value())), ("trigger", Some(search_trigger.clone()))]) }
                label { r#for: "automation-trigger-filter", "Trigger" }
                select { id: "automation-trigger-filter", value: "{trigger}",
                    onchange: move |event| replace_query(filter_path.clone(), &common_ui::current_query(), &[("q", Some(filter_query.clone())), ("trigger", Some(event.value()))]),
                    option { value: "", selected: trigger.is_empty(), "All triggers" }
                    option { value: "manual", selected: trigger == "manual", "Manual / API" }
                    option { value: "scheduled", selected: trigger == "scheduled", "Scheduled" }
                }
            }
            if let Some(error) = action_error {
                div { role: "alert", span { "{error}" } button { r#type: "button", onclick: move |_| on_clear_error.call(()), "Dismiss" } }
            }
            if automations.is_empty() {
                div { class: "automations-empty", h2 { "No automations yet" }
                    p { "Create an automation to run a workflow against a Git repository." }
                    Link { to: NavigationTarget::Internal(format!("{current_path}/new")), "Create automation" } }
            } else if filtered.is_empty() {
                p { class: "automations-empty", "No automations match these filters." }
            } else {
                table { class: "automations-table",
                    thead { tr { th { "Name" } th { "Workflow" } th { "Target" } th { "Environment" } th { "Triggers" } th { "Actions" } } }
                    tbody {
                        for automation in filtered {
                            AutomationRow { key: "{automation.id}", project_id: project_id.clone(), automation: automation.clone(),
                                busy: running.as_deref() == Some(automation.id.as_str()),
                                schedule_pending: toggling.as_ref().filter(|(id, _)| id == &automation.id).map(|(_, schedule_id)| schedule_id.clone()),
                                on_action, on_toggle }
                        }
                    }
                }
            }
        }
        if let Some(action) = pending {
            ConfirmDialog {
                title: (if action.kind == ActionKind::Run { "Run automation?" } else { "Delete automation?" }).to_owned(),
                description: if action.kind == ActionKind::Run {
                    format!("Start {} now? This creates a new workflow run.", action.automation.name)
                } else { format!("Permanently delete {}? This cannot be undone.", action.automation.name) },
                confirm_label: (if action.kind == ActionKind::Run { "Run" } else { "Delete" }).to_owned(),
                pending_label: (if action.kind == ActionKind::Run { "Starting…" } else { "Deleting…" }).to_owned(),
                pending: running.is_some() || deleting,
                on_confirm: move |_| match action.kind {
                    ActionKind::Run => on_run.call(action.automation.clone()),
                    ActionKind::Delete => on_delete.call(action.automation.clone()),
                },
                on_cancel,
            }
        }
    }
}

#[component]
fn AutomationRow(
    project_id: String,
    automation: Automation,
    busy: bool,
    schedule_pending: Option<String>,
    on_action: EventHandler<PendingAction>,
    on_toggle: EventHandler<(Automation, String)>,
) -> Element {
    let id = automation.id.clone();
    let run_automation = automation.clone();
    let delete_automation = automation.clone();
    let has_schedules = automation.schedules().next().is_some();
    let run_disabled = if automation.environment_id.is_none() {
        Some("Select an environment before running this automation")
    } else if !automation.api_enabled() {
        Some("Enable the API trigger to run it")
    } else {
        None
    };
    rsx! {
        tr {
            td { Link { to: NavigationTarget::Internal(automation_path(&project_id, &id)), "{automation.name}" } }
            td { "{automation.workflow}" }
            td { "{automation.repository()}" }
            td { "{automation.environment_id.as_deref().unwrap_or(\"Not configured\")}" }
            td { span { if automation.api_enabled() { "API" } else { "API disabled" } }
                for schedule in automation.schedules() {
                    if let Some((schedule_id, enabled, expression)) = schedule.schedule() {
                        ScheduleTriggerChip { key: "{schedule_id}", automation: automation.clone(), schedule_id: schedule_id.to_owned(),
                            enabled, expression: expression.to_owned(), pending: schedule_pending.as_deref() == Some(schedule_id), disabled: busy, on_toggle }
                    }
                } }
            td { class: "automations-row-actions",
                if !has_schedules {
                    button { r#type: "button", disabled: busy || run_disabled.is_some(), title: run_disabled.unwrap_or("Run automation"),
                        aria_label: if busy { "Starting run…" } else { "Run automation" },
                        onclick: move |_| on_action.call(PendingAction { automation: run_automation.clone(), kind: ActionKind::Run }),
                        if busy { "Starting…" } else { "Run" } }
                }
                Link { to: NavigationTarget::Internal(format!("{}/edit", automation_path(&project_id, &id))), "Edit" }
                button { r#type: "button", disabled: busy,
                    onclick: move |_| on_action.call(PendingAction { automation: delete_automation.clone(), kind: ActionKind::Delete }), "Delete" }
            }
        }
    }
}

#[component]
fn ScheduleTriggerChip(
    automation: Automation,
    schedule_id: String,
    enabled: bool,
    expression: String,
    pending: bool,
    disabled: bool,
    on_toggle: EventHandler<(Automation, String)>,
) -> Element {
    let action = if enabled { "Pause" } else { "Resume" };
    let toggle_automation = automation.clone();
    let toggle_schedule_id = schedule_id.clone();
    rsx! {
        span { class: "automations-schedule-chip",
            "{schedule_id} · {expression}" if !enabled { " · Paused" }
            button { r#type: "button", aria_label: "{action} schedule {schedule_id} for {automation.name}", title: "{action} schedule",
                disabled: disabled || pending,
                onclick: move |_| on_toggle.call((toggle_automation.clone(), toggle_schedule_id.clone())),
                if pending { "Saving…" } else { "{action}" } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn automation(revision: &str, name: &str) -> Automation {
        serde_json::from_value(json!({
            "id": "one", "revision": revision, "name": name,
            "target": {"kind": "git", "repo": "acme/one", "branch": "main"},
            "workflow": "patch", "triggers": []
        }))
        .unwrap()
    }

    #[test]
    fn put_record_survives_slow_failed_and_stale_refetches() {
        let original = automation("1", "Before");
        let optimistic = automation("1", "Optimistic");
        let updated = automation("2", "PUT response");
        let mut state = AutomationListState::default();
        let (initial_generation, initial_request) = state.begin_fetch();
        state.finish_fetch(
            initial_generation,
            initial_request,
            Ok(vec![original.clone()]),
        );

        let generation = state.begin_mutation(optimistic);
        state.mutation_succeeded(generation, "one", updated.clone());
        let (refetch_generation, refetch_request) = state.begin_fetch();
        assert_eq!(refetch_generation, generation);
        assert_eq!(state.visible_records()[0].name, "PUT response");

        state.finish_fetch(
            refetch_generation,
            refetch_request,
            Err(RequestError {
                status: Some(500),
                message: "refetch failed".to_owned(),
            }),
        );
        assert_eq!(state.visible_records()[0].name, "PUT response");
        assert_eq!(state.error.as_ref().unwrap().status, Some(500));

        state.begin_mutation(automation("2", "Other mutation"));
        state.finish_fetch(
            generation,
            refetch_request.wrapping_add(1),
            Ok(vec![original.clone()]),
        );
        assert_eq!(state.visible_records()[0].name, "Other mutation");

        let other_generation = state.generation;
        let (current_generation, current_request) = state.begin_fetch();
        assert_eq!(current_generation, other_generation);
        state.finish_fetch(
            current_generation,
            current_request,
            Ok(vec![updated.clone()]),
        );
        assert_eq!(state.visible_records()[0].name, "PUT response");
        assert!(state.override_record.is_none());
        assert!(state.error.is_none());
    }

    #[test]
    fn mutation_errors_clear_optimistic_records_and_invalidate_old_fetches() {
        let original = automation("1", "Before");
        let mut state = AutomationListState::default();
        let (fetch_generation, fetch_request) = state.begin_fetch();
        state.finish_fetch(fetch_generation, fetch_request, Ok(vec![original.clone()]));
        let generation = state.begin_mutation(automation("1", "Optimistic"));
        let (_, pending_request) = state.begin_fetch();
        state.mutation_failed(generation, "one");
        assert_eq!(state.visible_records()[0].name, "Before");
        state.finish_fetch(
            generation,
            pending_request,
            Ok(vec![automation("2", "Stale")]),
        );
        assert_eq!(state.visible_records()[0].name, "Before");
    }

    #[test]
    fn filters_search_and_active_triggers() {
        let automations: Vec<Automation> = vec![
            serde_json::from_value(json!({"id":"one","revision":"1","name":"Fix Build","target":{"kind":"git","repo":"acme/one","branch":"main"},"workflow":"patch","triggers":[{"id":"api","type":"api","enabled":true}]})).unwrap(),
            serde_json::from_value(json!({"id":"two","revision":"1","name":"Audit","target":{"kind":"git","repo":"acme/two","branch":"main"},"workflow":"audit","triggers":[{"id":"cron","type":"schedule","enabled":true,"expression":"0 9 * * *"}]})).unwrap(),
        ];
        assert_eq!(filtered_automations(&automations, "fix", "").len(), 1);
        assert_eq!(
            filtered_automations(&automations, "", "manual")[0].id,
            "one"
        );
        assert_eq!(
            filtered_automations(&automations, "", "scheduled")[0].id,
            "two"
        );
        assert_eq!(TriggerFilter::from_query("unknown"), TriggerFilter::All);
    }
}
