use dioxus::prelude::*;

use super::api::{self, Schedule, ScheduleTrigger};
use super::common_ui::{
    ErrorState, Loading, ScheduleStatus, Toast, access_error, schedule_cron, schedule_kind,
    schedule_path, schedules_path, workflow_path, workflow_run_path,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScheduleSort {
    #[default]
    Target,
    Status,
    NextFire,
    LastFire,
}

impl ScheduleSort {
    pub fn from_query(value: &str) -> Self {
        match value {
            "status" => Self::Status,
            "nextFireAt" => Self::NextFire,
            "lastFireAt" => Self::LastFire,
            _ => Self::Target,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Target => "target",
            Self::Status => "status",
            Self::NextFire => "nextFireAt",
            Self::LastFire => "lastFireAt",
        }
    }
}

pub fn sorted_schedules(
    mut schedules: Vec<Schedule>,
    query: &str,
    sort: ScheduleSort,
    ascending: bool,
) -> Vec<Schedule> {
    let query = query.to_lowercase();
    schedules.retain(|schedule| query.is_empty() || schedule.matches(&query));
    schedules.sort_by(|left, right| {
        let ordering = match sort {
            ScheduleSort::Target => left.target().cmp(right.target()),
            ScheduleSort::Status => left.status.cmp(&right.status),
            ScheduleSort::NextFire => left.next_fire_at.cmp(&right.next_fire_at),
            ScheduleSort::LastFire => left.last_fire_at.cmp(&right.last_fire_at),
        };
        ordering.then_with(|| left.id.cmp(&right.id))
    });
    if !ascending {
        schedules.reverse();
    }
    schedules
}

pub fn optional_timestamp(value: Option<i64>) -> String {
    value
        .map(super::common::format_timestamp)
        .unwrap_or_else(|| "—".to_owned())
}

pub fn schedule_cron_text(schedule: &Schedule) -> String {
    super::common_ui::schedule_cron(schedule)
}

pub fn trigger_duration(trigger: &ScheduleTrigger) -> String {
    trigger
        .run
        .as_ref()
        .and_then(|run| run.duration_ms)
        .map(format_duration)
        .unwrap_or_else(|| "—".to_owned())
}

pub fn trigger_drift_milliseconds(trigger: &ScheduleTrigger) -> i64 {
    trigger
        .actual_fire_at
        .saturating_sub(trigger.scheduled_fire_at)
}

pub fn show_drift_warning(trigger: &ScheduleTrigger) -> bool {
    trigger.outcome != "failed"
        && (30_000..=300_000).contains(&trigger_drift_milliseconds(trigger).abs())
}

pub fn linked_trigger_run<'a>(
    trigger: &'a ScheduleTrigger,
    workflow_id: Option<&'a str>,
) -> Option<(&'a str, &'a str)> {
    (trigger.outcome != "failed")
        .then(|| workflow_id.zip(trigger.run_id.as_deref()))
        .flatten()
}

const TRIGGER_PAGE_SIZE: u32 = 50;
const MAX_TRIGGER_HISTORY: u32 = 1_000;

#[derive(Clone, Debug)]
struct TriggerHistoryState {
    records: Vec<ScheduleTrigger>,
    loaded: bool,
    loading_more: bool,
    has_more: bool,
    error: Option<api::RequestError>,
    generation: u64,
    request: u64,
    limit: u32,
}

impl Default for TriggerHistoryState {
    fn default() -> Self {
        Self {
            records: Vec::new(),
            loaded: false,
            loading_more: false,
            has_more: false,
            error: None,
            generation: 0,
            request: 0,
            limit: TRIGGER_PAGE_SIZE,
        }
    }
}

impl TriggerHistoryState {
    fn begin_reload(&mut self) -> (u64, u64) {
        self.generation = self.generation.wrapping_add(1);
        self.request = self.request.wrapping_add(1);
        self.loaded = false;
        self.loading_more = false;
        self.error = None;
        self.limit = TRIGGER_PAGE_SIZE;
        (self.generation, self.request)
    }

    fn finish_reload(
        &mut self,
        generation: u64,
        request: u64,
        result: Result<Vec<ScheduleTrigger>, api::RequestError>,
    ) {
        if self.generation != generation || self.request != request {
            return;
        }
        match result {
            Ok(records) => {
                self.has_more =
                    records.len() == self.limit as usize && self.limit < MAX_TRIGGER_HISTORY;
                self.records = records;
                self.loaded = true;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn begin_page(&mut self) -> Option<(u64, u64, u32)> {
        if !self.loaded || self.loading_more || !self.has_more {
            return None;
        }
        self.limit = self
            .limit
            .saturating_add(TRIGGER_PAGE_SIZE)
            .min(MAX_TRIGGER_HISTORY);
        self.request = self.request.wrapping_add(1);
        self.loading_more = true;
        self.error = None;
        Some((self.generation, self.request, self.limit))
    }

    fn finish_page(
        &mut self,
        generation: u64,
        request: u64,
        result: Result<Vec<ScheduleTrigger>, api::RequestError>,
    ) {
        if self.generation != generation || self.request != request {
            return;
        }
        self.loading_more = false;
        match result {
            Ok(records) => {
                self.has_more =
                    records.len() == self.limit as usize && self.limit < MAX_TRIGGER_HISTORY;
                self.records = records;
                self.error = None;
            }
            Err(error) => {
                self.limit = self
                    .limit
                    .saturating_sub(TRIGGER_PAGE_SIZE)
                    .max(TRIGGER_PAGE_SIZE);
                self.error = Some(error);
            }
        }
    }
}

fn load_trigger_page(
    project_id: String,
    schedule_id: String,
    mut history: Signal<TriggerHistoryState>,
) {
    let Some((generation, request, limit)) = history.write().begin_page() else {
        return;
    };
    spawn(async move {
        let result = api::schedule_triggers(&project_id, &schedule_id, limit).await;
        history.write().finish_page(generation, request, result);
    });
}

#[component]
pub fn SchedulesListScreen(project_id: String, workflow_id: Option<String>, query: String) -> Element {
    let params = super::common::QueryParams::parse(&query);
    let search = params.value("q");
    let sort = ScheduleSort::from_query(&params.value("sort"));
    let ascending = params.value("direction") == "asc";
    let mut refresh = use_signal(|| 0_u32);
    let scoped_id = workflow_id.clone();
    let request_project_id = project_id.clone();
    let schedules = use_resource(move || {
        let scoped_id = scoped_id.clone();
        let project_id = request_project_id.clone();
        async move {
            refresh();
            api::schedules(&project_id, scoped_id.as_deref()).await
        }
    });
    let loaded = schedules.read();
    let values = match loaded.as_ref() {
        Some(Ok(values)) => values.clone(),
        _ => Vec::new(),
    };
    let base = if workflow_id.is_some() {
        format!(
            "/factories/{}/workflows/{}/schedules",
            api::encode(&project_id),
            api::encode(workflow_id.as_deref().unwrap_or_default())
        )
    } else {
        schedules_path(&project_id)
    };
    let rows = sorted_schedules(values, &search, sort, ascending);
    let navigator = use_navigator();
    let search_path = base.clone();
    let search_params = params.clone();

    rsx! {
        main { class: "automations-page", "data-testid": "schedules-list-screen",
            div { class: "automations-page-header", h1 { "Schedules" } }
            form { class: "automations-filters", onsubmit: |event| event.prevent_default(),
                label { r#for: "schedule-search", "Search schedules" }
                input { id: "schedule-search", r#type: "search", placeholder: "Search by id or workflow", value: "{search}",
                    oninput: move |event| {
                        let query = search_params.update(&[("q", Some(event.value()))]);
                        let _ = navigator.replace(super::common::with_query(&search_path, &query));
                    } }
            }
            if let Some(Err(cause)) = loaded.as_ref() {
                if let Some(element) = access_error(cause) {
                    {element}
                } else {
                    ErrorState { title: "Failed to load schedules".to_owned(), message: cause.message.clone(), on_retry: move |_| *refresh.write() = refresh().wrapping_add(1) }
                }
            } else if loaded.is_none() {
                Loading { message: "Loading schedules…".to_owned() }
            } else {
                if rows.is_empty() {
                    p { class: "automations-empty", if search.is_empty() { "No schedules configured" } else { "No schedules match your search" } }
                }
                div { class: "automations-table-scroll",
                    table { class: "automations-table", "data-testid": "schedules-list",
                        thead { tr {
                            SortHeader { label: "Target".to_owned(), sort_key: ScheduleSort::Target, active: sort, ascending, path: base.clone(), params: params.clone() }
                            th { "Schedule ID" }
                            th { "Schedule" }
                            SortHeader { label: "Status".to_owned(), sort_key: ScheduleSort::Status, active: sort, ascending, path: base.clone(), params: params.clone() }
                            SortHeader { label: "Next fire".to_owned(), sort_key: ScheduleSort::NextFire, active: sort, ascending, path: base.clone(), params: params.clone() }
                            SortHeader { label: "Last run".to_owned(), sort_key: ScheduleSort::LastFire, active: sort, ascending, path: base.clone(), params: params.clone() }
                        } }
                        tbody {
                            for schedule in rows {
                                tr { key: "{schedule.id}",
                                    td { Link { to: NavigationTarget::Internal(schedule_path(&project_id, &schedule.id)), "{schedule.target()}" } }
                                    td { code { title: "{schedule.id}", "{schedule.id}" } }
                                    td { "{schedule_cron(&schedule)}" if let Some(timezone) = &schedule.timezone { " {timezone}" } }
                                    td { ScheduleStatus { status: schedule.status.clone() } }
                                    td { "{optional_timestamp(schedule.next_fire_at)}" }
                                    td {
                                        if let Some(last_run_id) = &schedule.last_run_id {
                                            code { "{last_run_id}" }
                                            if let Some(last_fire_at) = schedule.last_fire_at {
                                                " {super::common::format_timestamp(last_fire_at)}"
                                            }
                                        } else if let Some(last_fire_at) = schedule.last_fire_at {
                                            "{super::common::format_timestamp(last_fire_at)}"
                                        } else { "Never" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn SortHeader(
    label: String,
    sort_key: ScheduleSort,
    active: ScheduleSort,
    ascending: bool,
    path: String,
    params: super::common::QueryParams,
) -> Element {
    let selected = active == sort_key;
    let next_ascending = if selected { !ascending } else { true };
    let destination = super::common::with_query(
        &path,
        &params.update(&[
            ("sort", Some(sort_key.key().to_owned())),
            (
                "direction",
                Some(if next_ascending { "asc" } else { "desc" }.to_owned()),
            ),
        ]),
    );
    let state = if selected && ascending {
        "ascending"
    } else if selected {
        "descending"
    } else {
        "none"
    };
    let next_direction = if selected && ascending {
        "descending"
    } else {
        "ascending"
    };
    let aria_label = format!("{label}, {state}, sort {next_direction}");
    rsx! {
        th { aria_sort: state,
            Link { to: NavigationTarget::Internal(destination), aria_label: "{aria_label}", "{label}" }
        }
    }
}

#[component]
pub fn ScheduleDetailScreen(project_id: String, schedule_id: String) -> Element {
    let mut refresh = use_signal(|| 0_u32);
    let mut trigger_refresh = use_signal(|| 0_u32);
    let pending = use_signal(|| false);
    let mut toast = use_signal(|| None::<(String, bool)>);
    let mut history = use_signal(TriggerHistoryState::default);
    let id = schedule_id.clone();
    let schedule_project_id = project_id.clone();
    let schedule = use_resource(move || {
        let id = id.clone();
        let project_id = schedule_project_id.clone();
        async move {
            refresh();
            api::schedule(&project_id, &id).await
        }
    });
    let history_project_id = project_id.clone();
    let history_schedule_id = schedule_id.clone();
    let _triggers = use_resource(move || {
        let id = history_schedule_id.clone();
        let project_id = history_project_id.clone();
        async move {
            trigger_refresh();
            let (generation, request) = history.write().begin_reload();
            let result = api::schedule_triggers(&project_id, &id, TRIGGER_PAGE_SIZE).await;
            history.write().finish_reload(generation, request, result);
        }
    });
    let current = schedule.read().as_ref().cloned();
    let history_snapshot = history();
    let retry_project_id = project_id.clone();
    let retry_schedule_id = schedule_id.clone();
    let more_project_id = project_id.clone();
    let more_schedule_id = schedule_id.clone();
    let list_path = schedules_path(&project_id);

    rsx! {
        main { class: "automations-page", "data-testid": "schedule-detail-screen",
            if let Some(Err(cause)) = &current {
                if let Some(element) = access_error(cause) {
                    {element}
                } else {
                    ErrorState { title: "Failed to load schedule".to_owned(), message: cause.message.clone(), on_retry: move |_| *refresh.write() = refresh().wrapping_add(1) }
                }
            } else if current.is_none() {
                Loading { message: "Loading schedule…".to_owned() }
            } else if let Some(Ok(record)) = &current {
                ScheduleDetail {
                    project_id: project_id.clone(),
                    record: record.clone(),
                    list_path: list_path.clone(),
                    history_error: history_snapshot.error.clone(),
                    history_pending: !history_snapshot.loaded && history_snapshot.error.is_none(),
                    history_loading_more: history_snapshot.loading_more,
                    has_more: history_snapshot.has_more,
                    triggers: history_snapshot.records.clone(),
                    pending: pending(),
                    refresh,
                    toast,
                    on_retry_history: move |_| {
                        if history().records.is_empty() {
                            *trigger_refresh.write() = trigger_refresh().wrapping_add(1);
                        } else {
                            load_trigger_page(retry_project_id.clone(), retry_schedule_id.clone(), history);
                        }
                    },
                    on_load_more: move |_| load_trigger_page(more_project_id.clone(), more_schedule_id.clone(), history),
                }
            }
            if let Some((message, error)) = toast() {
                Toast { message, error, on_dismiss: move |_| toast.set(None) }
            }
        }
    }
}

#[component]
fn ScheduleDetail(
    project_id: String,
    record: Schedule,
    list_path: String,
    history_error: Option<api::RequestError>,
    history_pending: bool,
    history_loading_more: bool,
    has_more: bool,
    triggers: Vec<ScheduleTrigger>,
    pending: bool,
    mut refresh: Signal<u32>,
    mut toast: Signal<Option<(String, bool)>>,
    on_retry_history: EventHandler<()>,
    on_load_more: EventHandler<()>,
) -> Element {
    let action_id = record.id.clone();
    let action_status = record.status.clone();
    let action_project_id = project_id.clone();
    let mut local_pending = use_signal(|| pending);
    rsx! {
                nav { aria_label: "Breadcrumb", Link { to: NavigationTarget::Internal(list_path.clone()), "Schedules" } " › {record.id}" }
                h1 { "{record.id}" }
                div { class: "automations-row-actions",
                    Link { to: NavigationTarget::Internal(list_path.clone()), "Back to schedules" }
                    if let Some(workflow_id) = &record.workflow_id {
                        Link { to: NavigationTarget::Internal(workflow_path(workflow_id)), "Open workflow" }
                    }
                    if record.status != "completed" {
                        button { r#type: "button", "data-testid": "schedule-toggle-button", disabled: local_pending(),
                            onclick: move |_| {
                                if local_pending() { return; }
                                local_pending.set(true);
                                let action = if action_status == "active" { "pause" } else { "resume" };
                                let action_id = action_id.clone();
                                let action_project = action_project_id.clone();
                                spawn(async move {
                                    match api::schedule_action(&action_project, &action_id, action).await {
                                        Ok(_) => {
                                            toast.set(Some((if action == "pause" { "Schedule paused" } else { "Schedule resumed" }.to_owned(), false)));
                                            *refresh.write() = refresh().wrapping_add(1);
                                        }
                                        Err(cause) => toast.set(Some((cause.message, true))),
                                    }
                                    local_pending.set(false);
                                });
                            },
                            if local_pending() { "Working…" } else if record.status == "active" { "Pause" } else { "Resume" }
                        }
                    }
                }
                div { class: "automations-schedule-layout",
                    section { class: "automations-metadata",
                        p { strong { if record.workflow_id.is_some() { "Workflow" } else { "Agent" } } " "
                            if let Some(workflow_id) = &record.workflow_id { Link { to: NavigationTarget::Internal(workflow_path(workflow_id)), "{workflow_id}" } }
                            else if let Some(agent_id) = &record.agent_id { "{agent_id}" } else { "—" } }
                        p {
                            strong { "{schedule_kind(&record)}" }
                            " {schedule_cron_text(&record)}"
                            if let Some(end_at) = record.end_at { " until {super::common::format_timestamp(end_at)}" }
                            if let Some(timezone) = &record.timezone { " {timezone}" }
                        }
                        p { strong { "Status" } " " ScheduleStatus { status: record.status.clone() } }
                        p { strong { "Next fire" } " {optional_timestamp(record.next_fire_at)}" }
                        p {
                            strong { "Last run" }
                            if let Some(last_run_id) = &record.last_run_id { " " code { "{last_run_id}" } }
                            if record.last_run_id.is_some() || record.last_fire_at.is_some() {
                                " {optional_timestamp(record.last_fire_at)}"
                            } else { " Never" }
                        }
                    }
                    section { "data-testid": "schedule-triggers-panel",
                        h2 { "Trigger history" }
                        if let Some(cause) = &history_error {
                            ErrorState { title: "Failed to load trigger history".to_owned(), message: cause.message.clone(), on_retry: move |_| on_retry_history.call(()) }
                        }
                        if history_pending {
                            Loading { message: "Loading trigger history…".to_owned() }
                        } else if history_error.is_none() || !triggers.is_empty() {
                            TriggerHistory { project_id: project_id.clone(), workflow_id: record.workflow_id.clone(), triggers }
                        }
                        if has_more || history_loading_more {
                            button { r#type: "button", disabled: history_loading_more, onclick: move |_| on_load_more.call(()),
                                if history_loading_more { "Loading more…" } else { "Load more" } }
                        }
                    }
                }
    }
}

#[component]
fn TriggerHistory(
    project_id: String,
    workflow_id: Option<String>,
    triggers: Vec<ScheduleTrigger>,
) -> Element {
    let _ = project_id;
    rsx! {
        if triggers.is_empty() {
            p { class: "automations-empty", "No trigger history yet." }
        }
        div { class: "automations-table-scroll",
            table { class: "automations-table", "data-testid": "schedule-triggers",
                thead { tr { th { "Run" } th { "Status" } th { "Started" } th { "Duration" } th { "Error" } } }
                tbody {
                    for trigger in triggers {
                        tr { key: "{trigger.id}",
                            td {
                                if let Some((workflow_id, run_id)) = linked_trigger_run(&trigger, workflow_id.as_deref()) {
                                    Link { to: NavigationTarget::Internal(workflow_run_path(workflow_id, run_id)), "{run_id}" }
                                } else if let Some(run_id) = &trigger.run_id { "{run_id}" } else { "—" }
                            }
                            td {
                                if trigger.outcome == "failed" { "publish failed" }
                                else if let Some(run) = &trigger.run { "{run.status.as_deref().unwrap_or(\"pending\")}" }
                                else { "pending" }
                            }
                            td { "{super::common::format_timestamp(trigger.actual_fire_at)}"
                                if show_drift_warning(&trigger) { span { title: format!("Published {} after the scheduled fire time", format_duration(trigger_drift_milliseconds(&trigger))), " ⚠" } }
                            }
                            td { "{trigger_duration(&trigger)}" }
                            td { if let Some(error) = trigger.error.as_ref().or_else(|| trigger.run.as_ref().and_then(|run| run.error.as_ref())) { span { title: "{error}", "{error}" } } }
                        }
                    }
                }
            }
        }
    }
}

pub fn format_duration(milliseconds: i64) -> String {
    let sign = if milliseconds < 0 { "-" } else { "" };
    let absolute = milliseconds.unsigned_abs();
    if absolute < 1_000 {
        format!("{sign}{absolute}ms")
    } else if absolute < 60_000 {
        format!("{sign}{:.1}s", absolute as f64 / 1_000.0)
    } else {
        format!(
            "{sign}{}m {}s",
            absolute / 60_000,
            (absolute % 60_000) / 1_000
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schedule(id: &str, target: &str, status: &str, next: Option<i64>) -> Schedule {
        serde_json::from_value(
            json!({"id": id, "workflowId": target, "status": status, "nextFireAt": next}),
        )
        .unwrap()
    }

    #[test]
    fn search_sort_and_direction_are_stable() {
        let rows = vec![
            schedule("b", "deploy", "paused", Some(20)),
            schedule("a", "triage", "active", Some(10)),
        ];
        assert_eq!(
            sorted_schedules(rows.clone(), "tri", ScheduleSort::Target, true)[0].id,
            "a"
        );
        let sorted = sorted_schedules(rows, "", ScheduleSort::NextFire, false);
        assert_eq!(sorted[0].id, "b");
    }

    #[test]
    fn trigger_links_exclude_publish_failures_and_warn_only_for_meaningful_drift() {
        let trigger: ScheduleTrigger = serde_json::from_value(json!({
            "id": "t", "runId": "r", "scheduledFireAt": 0, "actualFireAt": 45_000,
            "outcome": "published", "run": {"status": "succeeded", "durationMs": 1200}
        }))
        .unwrap();
        assert_eq!(
            linked_trigger_run(&trigger, Some("deploy")),
            Some(("deploy", "r"))
        );
        assert!(show_drift_warning(&trigger));
        assert_eq!(format_duration(45_000), "45.0s");
        let mut failed = trigger;
        failed.outcome = "failed".into();
        assert_eq!(linked_trigger_run(&failed, Some("deploy")), None);
        assert!(!show_drift_warning(&failed));
    }

    fn trigger(id: &str, fired_at: i64) -> ScheduleTrigger {
        serde_json::from_value(json!({
            "id": id, "scheduledFireAt": fired_at, "actualFireAt": fired_at, "outcome": "published"
        }))
        .unwrap()
    }

    #[test]
    fn trigger_history_grows_its_limit_without_losing_equal_timestamps() {
        let mut state = TriggerHistoryState::default();
        let (generation, request) = state.begin_reload();
        let initial = (0..TRIGGER_PAGE_SIZE)
            .map(|index| trigger(&format!("initial-{index}"), 10_000))
            .collect();
        state.finish_reload(generation, request, Ok(initial));
        assert_eq!(state.records.len(), TRIGGER_PAGE_SIZE as usize);
        assert!(state.has_more);

        let (page_generation, page_request, limit) = state.begin_page().unwrap();
        assert_eq!(limit, TRIGGER_PAGE_SIZE * 2);
        let (stale_generation, stale_request) = state.begin_reload();
        state.finish_page(page_generation, page_request, Ok(vec![trigger("stale", 1)]));
        assert!(!state.records.iter().any(|record| record.id == "stale"));
        state.finish_reload(
            stale_generation,
            stale_request,
            Ok(vec![trigger("current", 20)]),
        );
        assert_eq!(state.records.len(), 1);
        assert!(!state.has_more);

        state.has_more = true;
        let (generation, request, limit) = state.begin_page().unwrap();
        assert_eq!(limit, TRIGGER_PAGE_SIZE * 2);
        let records = vec![
            trigger("current", 20),
            trigger("same-time", 20),
            trigger("older", 10),
        ];
        state.finish_page(generation, request, Ok(records));
        assert_eq!(
            state
                .records
                .iter()
                .map(|record| record.id.as_str())
                .collect::<Vec<_>>(),
            ["current", "same-time", "older"]
        );
        assert!(!state.loading_more);
        assert!(!state.has_more);
    }

    #[test]
    fn failed_history_growth_restores_the_previous_limit() {
        let mut state = TriggerHistoryState::default();
        let (generation, request) = state.begin_reload();
        state.finish_reload(
            generation,
            request,
            Ok((0..TRIGGER_PAGE_SIZE)
                .map(|index| trigger(&index.to_string(), 20))
                .collect()),
        );
        let (generation, request, _) = state.begin_page().unwrap();
        state.finish_page(
            generation,
            request,
            Err(api::RequestError {
                status: Some(500),
                message: "failed".to_owned(),
            }),
        );
        assert_eq!(state.limit, TRIGGER_PAGE_SIZE);
        assert_eq!(state.records.len(), TRIGGER_PAGE_SIZE as usize);
        assert!(state.error.is_some());
    }
}
