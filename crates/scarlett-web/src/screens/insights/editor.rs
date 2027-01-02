use super::chart::QueryResultView;
use super::keyboard::{insert_tab, restore_caret, selection, utf16_offset};
use super::ports::{ApiError, HistoryEntry, InsightsPort, QueryResult, SavedQuery};
use dioxus::prelude::*;

pub const DEFAULT_SQL: &str = "SELECT workflow_name, AVG(duration_seconds) as avg_duration,\n       COUNT(*) as run_count\nFROM runs\nGROUP BY workflow_name\nORDER BY avg_duration DESC\nLIMIT 20";

/// RunApi's SQL AI dialog is a local prototype: it inserts this fixed statement
/// behind the prompt comment and never calls a generation endpoint.
pub const AI_GENERATED_SQL: &str = DEFAULT_SQL;

pub fn generated_sql(prompt: &str) -> String {
    format!(
        "-- AI-generated query based on: {}\n{AI_GENERATED_SQL}",
        prompt.trim()
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteTarget {
    pub query_id: String,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorDraft {
    pub name: String,
    pub sql: String,
}

impl Default for EditorDraft {
    fn default() -> Self {
        Self {
            name: "Run duration by workflow".to_owned(),
            sql: DEFAULT_SQL.to_owned(),
        }
    }
}

impl EditorDraft {
    pub fn from_url(name: Option<&str>, sql: Option<&str>) -> Self {
        let defaults = Self::default();
        Self {
            name: name
                .filter(|value| !value.trim().is_empty())
                .map_or(defaults.name, str::to_owned),
            sql: sql
                .filter(|value| !value.trim().is_empty())
                .map_or(defaults.sql, str::to_owned),
        }
    }

    pub fn validation(&self) -> Option<&'static str> {
        if self.name.trim().is_empty() {
            Some("Query name is required")
        } else if self.sql.trim().is_empty() {
            Some("SQL is required")
        } else {
            None
        }
    }

    pub fn can_run(&self, running: bool) -> bool {
        !running && !self.sql.trim().is_empty()
    }

    pub fn can_save(&self, saving: bool, saved: Option<&Self>) -> bool {
        !saving && self.validation().is_none() && saved != Some(self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResultView {
    #[default]
    Chart,
    Table,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorOperation {
    Run,
    Save,
    Delete,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EditorRetry {
    Run(String),
    Save(super::ports::SaveQueryRequest),
    Delete(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditorModel {
    pub project_id: String,
    pub generation: u64,
    pub draft: EditorDraft,
    pub saved: Option<EditorDraft>,
    pub query_id: Option<String>,
    pub result: Option<QueryResult>,
    pub view: ResultView,
    pub running: bool,
    pub saving: bool,
    pub deleting: bool,
    pub error: Option<ApiError>,
    pub outcome_unknown: bool,
    pub failed_operation: Option<EditorOperation>,
    pub failed_run: Option<String>,
    pub failed_save: Option<super::ports::SaveQueryRequest>,
    pub failed_delete: Option<String>,
}

impl EditorModel {
    pub fn new(draft: EditorDraft) -> Self {
        Self::for_project("", draft)
    }

    pub fn for_project(project_id: &str, draft: EditorDraft) -> Self {
        Self {
            project_id: project_id.to_owned(),
            generation: 0,
            saved: None,
            draft,
            query_id: None,
            result: None,
            view: ResultView::Chart,
            running: false,
            saving: false,
            deleting: false,
            error: None,
            outcome_unknown: false,
            failed_operation: None,
            failed_run: None,
            failed_save: None,
            failed_delete: None,
        }
    }

    pub fn reset(&mut self, project_id: &str, draft: EditorDraft) {
        let generation = self.generation.wrapping_add(1);
        *self = Self::for_project(project_id, draft);
        self.generation = generation;
    }

    pub fn delete_target(&self) -> Option<DeleteTarget> {
        self.query_id.as_ref().map(|query_id| DeleteTarget {
            query_id: query_id.clone(),
            generation: self.generation,
        })
    }

    pub fn owns_delete_target(&self, target: &DeleteTarget) -> bool {
        self.query_id.as_deref() == Some(target.query_id.as_str())
            && self.generation == target.generation
    }

    pub fn select_query(&mut self, query: SavedQuery) {
        self.generation = self.generation.wrapping_add(1);
        self.failed_run = None;
        self.failed_save = None;
        self.failed_delete = None;
        self.draft = EditorDraft {
            name: query.name,
            sql: query.sql,
        };
        self.saved = Some(self.draft.clone());
        self.query_id = Some(query.id);
        self.running = false;
        self.saving = false;
        self.deleting = false;
        self.error = None;
        self.outcome_unknown = false;
        self.failed_operation = None;
    }

    pub fn begin_run(&mut self) -> Result<String, String> {
        if self.running || self.saving || self.deleting {
            return Err("Another query operation is already in progress".to_owned());
        }
        if self.draft.sql.trim().is_empty() {
            return Err("SQL is required".to_owned());
        }
        self.running = true;
        self.error = None;
        self.outcome_unknown = false;
        self.failed_operation = None;
        self.failed_save = None;
        self.failed_delete = None;
        let sql = self.draft.sql.clone();
        self.failed_run = Some(sql.clone());
        Ok(sql)
    }

    pub fn finish_run(&mut self, result: Result<QueryResult, ApiError>) {
        self.running = false;
        match result {
            Ok(result) => {
                self.result = Some(result);
                self.error = None;
                self.outcome_unknown = false;
                self.failed_operation = None;
            }
            Err(error) => {
                self.outcome_unknown = error.outcome_unknown;
                self.failed_operation = Some(EditorOperation::Run);
                self.error = Some(error);
            }
        }
    }

    pub fn request_delete(&mut self) -> Result<String, String> {
        if self.running || self.saving || self.deleting {
            return Err("Another query operation is already in progress".to_owned());
        }
        let id = self
            .query_id
            .clone()
            .ok_or_else(|| "Select a saved query before deleting".to_owned())?;
        self.deleting = true;
        self.error = None;
        self.outcome_unknown = false;
        self.failed_operation = None;
        self.failed_run = None;
        self.failed_save = None;
        self.failed_delete = Some(id.clone());
        Ok(id)
    }

    pub fn begin_save(&mut self) -> Result<super::ports::SaveQueryRequest, String> {
        if self.running || self.saving || self.deleting {
            return Err("Another query operation is already in progress".to_owned());
        }
        if self.outcome_unknown
            && self.failed_operation == Some(EditorOperation::Save)
            && self.query_id.is_none()
        {
            return Err("The previous save outcome is unknown. Check Saved Queries before creating another query.".to_owned());
        }
        if let Some(message) = self.draft.validation() {
            return Err(message.to_owned());
        }
        if self.saved.as_ref() == Some(&self.draft) {
            return Err("No changes to save".to_owned());
        }
        self.saving = true;
        self.error = None;
        self.outcome_unknown = false;
        self.failed_operation = None;
        self.failed_run = None;
        self.failed_delete = None;
        let request = super::ports::SaveQueryRequest {
            id: self.query_id.clone(),
            name: self.draft.name.clone(),
            sql: self.draft.sql.clone(),
        };
        self.failed_save = Some(request.clone());
        Ok(request)
    }

    pub fn finish_save(&mut self, result: Result<super::ports::SavedQuery, ApiError>) {
        self.saving = false;
        match result {
            Ok(query) => {
                self.query_id = Some(query.id);
                self.saved = Some(EditorDraft {
                    name: query.name,
                    sql: query.sql,
                });
                self.error = None;
                self.outcome_unknown = false;
                self.failed_operation = None;
            }
            Err(error) => {
                self.outcome_unknown = error.outcome_unknown;
                self.failed_operation = Some(EditorOperation::Save);
                self.error = Some(error);
            }
        }
    }

    pub fn finish_delete_for(
        &mut self,
        project_id: &str,
        target: &DeleteTarget,
        result: Result<(), ApiError>,
    ) -> Option<bool> {
        if self.project_id != project_id || !self.owns_delete_target(target) {
            return None;
        }
        self.finish_delete(result);
        Some(self.error.as_ref().is_some_and(|error| error.retryable))
    }

    pub fn finish_delete(&mut self, result: Result<(), ApiError>) {
        self.deleting = false;
        match result {
            Ok(()) => {
                self.query_id = None;
                self.saved = None;
                self.error = None;
                self.outcome_unknown = false;
                self.failed_operation = None;
            }
            Err(error) => {
                self.outcome_unknown = error.outcome_unknown;
                self.failed_operation = Some(EditorOperation::Delete);
                self.error = Some(error);
            }
        }
    }

    pub fn begin_retry(&mut self) -> Result<EditorRetry, String> {
        if self.running || self.saving || self.deleting {
            return Err("Another query operation is already in progress".to_owned());
        }
        let retry = self
            .retry()
            .ok_or_else(|| "There is no retryable operation".to_owned())?;
        match &retry {
            EditorRetry::Run(sql) => {
                if sql.trim().is_empty() {
                    return Err("SQL is required".to_owned());
                }
                self.running = true;
            }
            EditorRetry::Save(request) => {
                let draft = EditorDraft {
                    name: request.name.clone(),
                    sql: request.sql.clone(),
                };
                if let Some(message) = draft.validation() {
                    return Err(message.to_owned());
                }
                self.saving = true;
            }
            EditorRetry::Delete(id) => {
                if self.query_id.as_deref() != Some(id.as_str()) {
                    return Err(
                        "The query selection changed. Reopen the query before deleting it."
                            .to_owned(),
                    );
                }
                return Ok(retry);
            }
        }
        self.error = None;
        self.outcome_unknown = false;
        self.failed_operation = None;
        Ok(retry)
    }

    pub fn retry(&self) -> Option<EditorRetry> {
        if !self.error.as_ref().is_some_and(|error| error.retryable) {
            return None;
        }
        match self.failed_operation? {
            EditorOperation::Run => self.failed_run.clone().map(EditorRetry::Run),
            EditorOperation::Save => self.failed_save.clone().map(EditorRetry::Save),
            EditorOperation::Delete => self.failed_delete.clone().map(EditorRetry::Delete),
        }
    }
}

pub fn numeric_column(result: &QueryResult) -> Option<usize> {
    result
        .columns
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(index, _)| {
            result
                .rows
                .iter()
                .any(|row| row.get(index).is_some_and(serde_json::Value::is_number))
                .then_some(index)
        })
}

#[component]
pub fn EditorScreen(
    project_id: String,
    initial_name: Option<String>,
    initial_sql: Option<String>,
    initial_query: Option<String>,
) -> Element {
    let api = use_hook(|| super::http::HttpApi::new("").insights_port());
    rsx! {
        if project_id.trim().is_empty() {
            super::Unconfigured { screen: super::Screen::InsightsEditor }
        } else {
            InsightsEditor { project_id, api, initial_name, initial_sql, initial_query }
        }
    }
}

#[component]
pub fn InsightsSidebar(project_id: String, api: InsightsPort, revision: u64) -> Element {
    let list_api = api.clone();
    let mut retry = use_signal(|| 0_u64);
    let retry_revision = retry();
    let listed_project = project_id.clone();
    let sidebar = use_resource(use_reactive!(|(revision, listed_project, retry_revision)| {
        let _ = (revision, retry_revision);
        let project_id = listed_project;
        let api = list_api.clone();
        async move { futures::join!(api.list(&project_id), api.history(&project_id)) }
    }));
    let sidebar_state = sidebar.read().clone();
    let sidebar_pending = matches!(sidebar.state().cloned(), UseResourceState::Pending);
    let new_query_path = insights_new_path(&project_id);
    let create_query_path = new_query_path.clone();
    rsx! {
        nav { aria_label: "Insights queries",
            Link { to: NavigationTarget::Internal(new_query_path), "New Query" }
            h2 { "Saved Queries" }
            if sidebar_pending {
                p { role: "status", class: "insights-sidebar-skeleton", "Loading saved queries…" }
            } else {
                match sidebar_state.as_ref() {
                    None => rsx! { p { role: "status", class: "insights-sidebar-skeleton", "Loading saved queries…" } },
                    Some((Err(error), _)) => rsx! {
                        div {
                            p { role: "alert", "Could not load saved queries: {error.message}" }
                            button { r#type: "button", onclick: move |_| retry += 1, "Retry saved queries" }
                        }
                    },
                    Some((Ok(page), _)) if page.data.is_empty() => rsx! {
                        p { "No saved queries yet" }
                        Link { to: NavigationTarget::Internal(create_query_path), "Create a query" }
                    },
                    Some((Ok(page), _)) => rsx! {
                        ul { class: "insights-saved-queries",
                            for query in &page.data {
                                li { key: "{query.id}",
                                    Link {
                                        to: NavigationTarget::Internal(saved_query_path(&project_id, query)),
                                        strong { "{query.name}" }
                                        code { "{first_line(&query.sql)}" }
                                    }
                                }
                            }
                        }
                    },
                }
            }
            h2 { "History" }
            if sidebar_pending {
                p { role: "status", class: "insights-sidebar-skeleton", "Loading history…" }
            } else {
                match sidebar_state.as_ref() {
                    None => rsx! { p { role: "status", class: "insights-sidebar-skeleton", "Loading history…" } },
                    Some((_, Err(error))) => rsx! { div {
                        p { role: "alert", "Could not load history: {error.message}" }
                        button { r#type: "button", onclick: move |_| retry += 1, "Retry history" }
                    } },
                    Some((_, Ok(page))) if page.data.is_empty() => rsx! { p { "No queries yet" } },
                    Some((_, Ok(page))) => rsx! {
                        ul { class: "insights-history",
                            for entry in &page.data {
                                li { key: "{entry.id}",
                                    Link {
                                        to: NavigationTarget::Internal(history_path(&project_id, entry)),
                                        code { "{truncated_sql(&entry.sql)}" }
                                        span { "{entry.timestamp} · {entry.row_count} rows" }
                                    }
                                }
                            }
                        }
                    },
                }
            }
        }
    }
}

pub fn resolve_route_params(
    raw_query: &str,
    initial_name: Option<String>,
    initial_sql: Option<String>,
    initial_query: Option<String>,
) -> (Option<String>, Option<String>, Option<String>) {
    if raw_query.is_empty() {
        return (initial_name, initial_sql, initial_query);
    }
    (
        super::decode_query_value(raw_query, "name").or(initial_name),
        super::decode_query_value(raw_query, "sql").or(initial_sql),
        super::decode_query_value(raw_query, "query").or(initial_query),
    )
}

#[component]
pub fn InsightsEditor(
    project_id: String,
    api: InsightsPort,
    initial_name: Option<String>,
    initial_sql: Option<String>,
    initial_query: Option<String>,
) -> Element {
    let raw_query = super::raw_route_query();
    let (initial_name, initial_sql, initial_query) =
        resolve_route_params(&raw_query, initial_name, initial_sql, initial_query);
    let initial = EditorDraft::from_url(initial_name.as_deref(), initial_sql.as_deref());
    let mut model = use_signal(|| EditorModel::for_project(&project_id, initial));
    let route_draft = EditorDraft::from_url(initial_name.as_deref(), initial_sql.as_deref());
    let mut notice = use_signal(|| None::<String>);
    let mut save_notice = use_signal(|| None::<String>);
    let mut delete_target = use_signal(|| None::<DeleteTarget>);
    let mut name_editing = use_signal(|| false);
    let mut ai_open = use_signal(|| false);
    let mut ai_prompt = use_signal(String::new);
    let mut caret = use_signal(|| None::<usize>);
    let current = model();
    let save_api = api.clone();
    let save_project_id = project_id.clone();
    let key_api = api.clone();
    let key_project_id = project_id.clone();
    let click_api = api.clone();
    let click_project_id = project_id.clone();
    let retry_api = api.clone();
    let retry_project_id = project_id.clone();
    let mut sidebar_revision = use_signal(|| 0_u64);

    // Increment only after a successful save/run; the initial state is zero.
    let sidebar_revision_value = sidebar_revision();

    // `?query=` selects a persisted query for editing; a missing one is reported
    // instead of silently editing a different draft.
    let requested_id = initial_query.clone().filter(|id| !id.trim().is_empty());
    let route_key = (requested_id.clone(), route_draft.clone());
    let load_api = api.clone();
    let load_project_id = project_id.clone();
    let loaded = use_resource(use_reactive!(|requested_id| {
        let api = load_api.clone();
        let project_id = load_project_id.clone();
        async move {
            match requested_id {
                Some(id) => {
                    let result = api.0.get_query(&project_id, &id).await;
                    Some((project_id, id, result))
                }
                None => None,
            }
        }
    }));
    let current_request_id = requested_id.clone();
    let reactive_requested_id = requested_id.clone();
    let reactive_route_key = route_key.clone();
    let reactive_route_draft = route_draft.clone();
    let mut applied_id = use_signal(|| None::<String>);
    let effect_project_id = project_id.clone();
    use_effect(use_reactive(
        &reactive_route_draft,
        move |route_draft| {
            let project_id = effect_project_id.clone();
            if model.peek().project_id != project_id {
                model.write().reset(&project_id, route_draft);
                applied_id.set(None);
                delete_target.set(None);
            }
        },
    ));
    use_effect(use_reactive(
        &reactive_route_key,
        move |route_key| {
        let (requested_id, draft) = route_key;
        if requested_id.is_some() {
            return;
        }
        let changed = applied_id.peek().is_some()
            || model.peek().query_id.is_some()
            || model.peek().draft != draft;
        if !changed {
            return;
        }
        applied_id.set(None);
        delete_target.set(None);
        let mut state = model.write();
        state.generation = state.generation.wrapping_add(1);
        state.draft = draft;
        state.saved = None;
        state.query_id = None;
        state.running = false;
        state.saving = false;
        state.deleting = false;
        state.error = None;
        state.outcome_unknown = false;
        state.failed_operation = None;
        state.failed_run = None;
        state.failed_save = None;
        state.failed_delete = None;
        },
    ));
    let effect_state = loaded();
    let effect_request_id = current_request_id.clone();
    let effect_project_id = project_id.clone();
    use_effect(use_reactive(
        (&effect_state, &reactive_requested_id),
        move |(loaded_state, current_request_id)| {
            let project_id = effect_project_id.clone();
            let Some(Some((loaded_project, requested_id, Ok(query)))) = loaded_state.as_ref()
            else {
                return;
            };
            if loaded_project != &project_id
                || Some(requested_id) != current_request_id.as_ref()
                || requested_id != &query.id
                || applied_id.peek().as_deref() == Some(query.id.as_str())
            {
                return;
            }
            applied_id.set(Some(query.id.clone()));
            model.write().select_query(query.clone());
            delete_target.set(None);
        },
    ));
    let missing_query = matches!(effect_state.as_ref(), Some(Some((loaded_project, id, Err(error)))) if loaded_project == &project_id && Some(id) == requested_id.as_ref() && error.status == Some(404));

    use_effect(move || {
        let Some(position) = caret() else {
            return;
        };
        caret.set(None);
        restore_caret(position);
    });

    let pending_delete = delete_target()
        .filter(|target| model.peek().owns_delete_target(target))
        .map(|target| (target.clone(), target));
    rsx! {
        section { class: "insights-editor", aria_labelledby: "insights-heading",
            h1 { id: "insights-heading", tabindex: -1, "Insights" }
            InsightsSidebar { project_id: project_id.clone(), api: api.clone(), revision: sidebar_revision_value }
            if missing_query {
                div { role: "alert", class: "insights-error",
                    p { "Query not found" }
                    Link { to: NavigationTarget::Internal(insights_path(&project_id)), "Back to the editor" }
                }
            }
            form {
                onsubmit: move |event| {
                    event.prevent_default();
                    let request = {
                        let mut state = model.write();
                        state.begin_save()
                    };
                    match request {
                        Err(message) => notice.set(Some(message)),
                        Ok(request) => {
                            notice.set(None);
                            save_notice.set(None);
                            save_request(
                                &save_api,
                                &save_project_id,
                                request,
                                model,
                                sidebar_revision,
                                save_notice,
                            );
                        }
                    }
                },
                label { r#for: "insight-name", "Query name" }
                if name_editing() {
                    input {
                        id: "insight-name",
                        aria_label: "Query name",
                        value: current.draft.name.clone(),
                        placeholder: "Untitled query",
                        oninput: move |event| model.write().draft.name = event.value(),
                        onkeydown: move |event| {
                            if matches!(event.key(), Key::Enter | Key::Escape) {
                                name_editing.set(false);
                            }
                        },
                        onblur: move |_| name_editing.set(false),
                    }
                } else {
                    button {
                        r#type: "button",
                        aria_label: "Edit query name",
                        onclick: move |_| name_editing.set(true),
                        "{current.draft.name}"
                    }
                }
                label { r#for: "insight-sql", "SQL query" }
                div { class: "insights-sql-editor",
                    div { class: "insights-sql-gutter", aria_hidden: "true",
                        for line in 1..=current.draft.sql.split('\n').count() {
                            span { key: "{line}", "{line}" }
                        }
                    }
                    textarea {
                        id: "insight-sql",
                        aria_label: "SQL query",
                        placeholder: "SELECT * FROM runs LIMIT 10",
                        spellcheck: false,
                        autocapitalize: "off",
                        autocomplete: "off",
                        autocorrect: "off",
                        value: current.draft.sql.clone(),
                        oninput: move |event| model.write().draft.sql = event.value(),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter
                                && (event.modifiers().contains(Modifiers::CONTROL) || event.modifiers().contains(Modifiers::META))
                            {
                                event.prevent_default();
                                run_query(&key_api, &key_project_id, model, sidebar_revision);
                                return;
                            }
                            if event.key() == Key::Tab
                                && !event.modifiers().intersects(Modifiers::SHIFT | Modifiers::CONTROL | Modifiers::META)
                            {
                                event.prevent_default();
                                let sql = model.peek().draft.sql.clone();
                                let (start, end) = selection(&event, &sql);
                                let (updated, position) = insert_tab(&sql, start, end);
                                let caret_position = utf16_offset(&updated, position);
                                model.write().draft.sql = updated;
                                caret.set(Some(caret_position));
                            }
                        },
                    }
                }
                div { class: "insights-toolbar",
                    button { r#type: "button", onclick: move |_| { ai_prompt.set(String::new()); ai_open.set(true); }, "SQL AI" }
                    button { r#type: "submit", disabled: current.running || current.deleting || !current.draft.can_save(current.saving, current.saved.as_ref()), "Save" }
                    if current.query_id.is_some() {
                        button { r#type: "button", disabled: current.running || current.saving || current.deleting, onclick: move |_| delete_target.set(model.peek().delete_target()), "Delete" }
                    }
                    button {
                        r#type: "button",
                        disabled: current.saving || current.deleting || !current.draft.can_run(current.running),
                        onclick: move |_| run_query(&click_api, &click_project_id, model, sidebar_revision),
                        if current.running { "Running…" } else { "Run" }
                    }
                }
            }
            if current.running && current.result.is_none() { p { role: "status", "Executing query…" } }
            if let Some(error) = &current.error {
                div { role: "alert", class: "insights-error",
                    p { "{error.message}" }
                    if error.outcome_unknown { p { "The outcome is unknown. Check the saved queries before creating a duplicate." } }
                    if current.retry().is_some() {
                        button {
                            r#type: "button",
                            disabled: current.running || current.saving || current.deleting,
                            onclick: move |_| retry_operation(&retry_api, &retry_project_id, model, sidebar_revision, delete_target, save_notice),
                            "Retry"
                        }
                    }
                }
            }
            if let Some(message) = notice() { p { role: "alert", "{message}" } }
            if let Some(message) = save_notice() { p { role: "status", "{message}" } }
            if let Some((cancel_target, confirm_target)) = pending_delete {
                DeleteQueryDialog {
                    name: current.draft.name.clone(),
                    busy: current.deleting,
                    on_cancel: move |_| {
                        if !model.peek().deleting && delete_target.peek().as_ref() == Some(&cancel_target) {
                            delete_target.set(None);
                        }
                    },
                    on_confirm: move |_| {
                        let request = {
                            let mut state = model.write();
                            if state.owns_delete_target(&confirm_target) {
                                state.request_delete()
                            } else {
                                Err("The query selection changed. Reopen the query before deleting it.".to_owned())
                            }
                        };
                        match request {
                            Err(message) => {
                                if model.peek().owns_delete_target(&confirm_target) {
                                    model.write().error = Some(ApiError::permanent(message));
                                }
                                if delete_target.peek().as_ref() == Some(&confirm_target) {
                                    delete_target.set(None);
                                }
                            }
                            Ok(id) => {
                                let api = api.clone();
                                let project_id = project_id.clone();
                                let target = confirm_target.clone();
                                spawn(async move {
                                    let result = api.delete(&project_id, &id).await;
                                    let succeeded = result.is_ok();
                                    let retryable = model.write().finish_delete_for(
                                        &project_id,
                                        &target,
                                        result,
                                    );
                                    let Some(retryable) = retryable else {
                                        if delete_target.peek().as_ref() == Some(&target) {
                                            delete_target.set(None);
                                        }
                                        return;
                                    };
                                    if succeeded {
                                        if delete_target.peek().as_ref() == Some(&target) {
                                            delete_target.set(None);
                                        }
                                        sidebar_revision += 1;
                                    } else if !retryable && delete_target.peek().as_ref() == Some(&target) {
                                        delete_target.set(None);
                                    }
                                });
                            }
                        }
                    },
                }
            }
            if let Some(result) = &current.result {
                QueryResultView { result: result.clone(), view: current.view, on_view: move |view| model.write().view = view }
            }
            if ai_open() {
                SqlAiDialog {
                    prompt: ai_prompt(),
                    on_prompt: move |value| ai_prompt.set(value),
                    on_cancel: move |_| ai_open.set(false),
                    on_generate: move |_| {
                        let sql = generated_sql(&ai_prompt());
                        model.write().draft.sql = sql;
                        ai_prompt.set(String::new());
                        ai_open.set(false);
                    },
                }
            }
        }
    }
}

#[component]
fn DeleteQueryDialog(
    name: String,
    busy: bool,
    on_cancel: EventHandler<()>,
    on_confirm: EventHandler<()>,
) -> Element {
    rsx! {
        crate::ui::Dialog {
            title: "Delete saved query".to_owned(),
            class: "insights-dialog",
            alert: true,
            dismissible: !busy,
            on_close: on_cancel,
            p { id: "delete-query-description", "Delete “{name}”? This cannot be undone." }
            button { r#type: "button", disabled: busy, onclick: move |_| on_cancel.call(()), "Cancel" }
            button { r#type: "button", disabled: busy, onclick: move |_| on_confirm.call(()), if busy { "Deleting…" } else { "Delete “{name}”" } }
        }
    }
}

/// RunApi's SQL AI dialog inserts a fixed statement; it is a local prototype and
/// performs no generation request (contract Screen 1 §2/§3).
#[component]
fn SqlAiDialog(
    prompt: String,
    on_prompt: EventHandler<String>,
    on_cancel: EventHandler<()>,
    on_generate: EventHandler<()>,
) -> Element {
    rsx! {
        crate::ui::Dialog {
            title: "SQL AI".to_owned(),
            class: "insights-dialog",
            on_close: on_cancel,
            p { role: "note", "Prototype: this inserts the fixed SQL template locally; no AI request is made." }
            button { r#type: "button", aria_label: "Close SQL AI", onclick: move |_| on_cancel.call(()), "Close" }
            label { r#for: "sql-ai-prompt", "Describe what you want to query" }
            textarea {
                id: "sql-ai-prompt",
                aria_label: "SQL AI prompt",
                rows: 3,
                placeholder: "e.g. Show me the average build time per workflow over the last 30 days",
                value: prompt.clone(),
                oninput: move |event| on_prompt.call(event.value()),
            }
            div { class: "insights-dialog-actions",
                button { r#type: "button", onclick: move |_| on_cancel.call(()), "Cancel" }
                button {
                    r#type: "button",
                    disabled: prompt.trim().is_empty(),
                    onclick: move |_| on_generate.call(()),
                    "Generate SQL"
                }
            }
        }
    }
}

pub fn first_line(sql: &str) -> &str {
    sql.lines().next().unwrap_or("")
}

pub fn truncated_sql(sql: &str) -> String {
    let single_line = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() > 80 {
        format!("{}…", single_line.chars().take(79).collect::<String>())
    } else {
        single_line
    }
}

pub fn saved_query_path(project_id: &str, query: &SavedQuery) -> String {
    format!(
        "{}?name={}&sql={}&query={}",
        insights_path(project_id),
        super::encode(&query.name),
        super::encode(&query.sql),
        super::encode(&query.id)
    )
}

pub fn history_path(project_id: &str, entry: &HistoryEntry) -> String {
    format!(
        "{}?sql={}",
        insights_path(project_id),
        super::encode(&entry.sql)
    )
}

fn run_query(
    api: &InsightsPort,
    project_id: &str,
    mut model: Signal<EditorModel>,
    sidebar_revision: Signal<u64>,
) {
    let request = { model.write().begin_run() };
    match request {
        Err(message) => model.write().error = Some(ApiError::permanent(message)),
        Ok(sql) => execute_request(api, project_id, sql, model, sidebar_revision),
    }
}

fn execute_request(
    api: &InsightsPort,
    project_id: &str,
    sql: String,
    mut model: Signal<EditorModel>,
    mut sidebar_revision: Signal<u64>,
) {
    let api = api.clone();
    let project_id = project_id.to_owned();
    let generation = model.peek().generation;
    spawn(async move {
        let result = api.execute(&project_id, &sql).await;
        let succeeded = result.is_ok();
        let mut state = model.write();
        if state.project_id != project_id || state.generation != generation {
            return;
        }
        state.finish_run(result);
        drop(state);
        if succeeded {
            sidebar_revision += 1;
        }
    });
}

fn save_request(
    api: &InsightsPort,
    project_id: &str,
    request: super::ports::SaveQueryRequest,
    mut model: Signal<EditorModel>,
    mut sidebar_revision: Signal<u64>,
    mut save_notice: Signal<Option<String>>,
) {
    let api = api.clone();
    let project_id = project_id.to_owned();
    let generation = model.peek().generation;
    spawn(async move {
        let result = api.save(&project_id, request).await;
        let saved_name = result.as_ref().ok().map(|query| query.name.clone());
        let mut state = model.write();
        if state.project_id != project_id || state.generation != generation {
            return;
        }
        state.finish_save(result);
        drop(state);
        if let Some(name) = saved_name {
            save_notice.set(Some(format!("Saved query “{name}”")));
            sidebar_revision += 1;
        }
    });
}

fn retry_operation(
    api: &InsightsPort,
    project_id: &str,
    mut model: Signal<EditorModel>,
    sidebar_revision: Signal<u64>,
    mut delete_target: Signal<Option<DeleteTarget>>,
    save_notice: Signal<Option<String>>,
) {
    let request = { model.write().begin_retry() };
    match request {
        Ok(EditorRetry::Run(sql)) => execute_request(api, project_id, sql, model, sidebar_revision),
        Ok(EditorRetry::Save(request)) => save_request(
            api,
            project_id,
            request,
            model,
            sidebar_revision,
            save_notice,
        ),
        Ok(EditorRetry::Delete(_)) => delete_target.set(model.peek().delete_target()),
        Err(message) => {
            let mut state = model.write();
            if !state.running && !state.saving && !state.deleting {
                state.error = Some(ApiError::permanent(message));
            }
        }
    }
}

pub fn insights_path(project_id: &str) -> String {
    format!("/factories/{}/insights", super::encode(project_id))
}

pub fn insights_new_path(project_id: &str) -> String {
    format!("{}/new", insights_path(project_id))
}

pub fn template_path(project_id: &str, template: &super::templates::QueryTemplate) -> String {
    format!(
        "{}?name={}&sql={}",
        insights_path(project_id),
        super::encode(template.title),
        super::encode(template.sql)
    )
}
