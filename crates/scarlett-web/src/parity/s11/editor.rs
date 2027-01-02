use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use super::chart::QueryResultView;
use super::ports::{ApiError, HistoryEntry, InsightsPort, QueryResult, SavedQuery};

pub const DEFAULT_SQL: &str = "SELECT workflow_name, AVG(duration_seconds) as avg_duration,\n       COUNT(*) as run_count\nFROM runs\nGROUP BY workflow_name\nORDER BY avg_duration DESC\nLIMIT 20";

/// Fabro's SQL AI dialog is a local prototype: it inserts this fixed statement
/// behind the prompt comment and never calls a generation endpoint.
pub const AI_GENERATED_SQL: &str = DEFAULT_SQL;

pub fn generated_sql(prompt: &str) -> String {
    format!(
        "-- AI-generated query based on: {}\n{AI_GENERATED_SQL}",
        prompt.trim()
    )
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
        self.error = None;
        self.outcome_unknown = false;
        self.failed_operation = None;
    }

    pub fn begin_run(&mut self) -> Result<String, String> {
        if self.running {
            return Err("Query is already running".to_owned());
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

    pub fn begin_save(&mut self) -> Result<super::ports::SaveQueryRequest, String> {
        if self.saving {
            return Err("Query is already being saved".to_owned());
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

    pub fn finish_delete(&mut self, result: Result<(), ApiError>) {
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
        let retry = self
            .retry()
            .ok_or_else(|| "There is no retryable operation".to_owned())?;
        match &retry {
            EditorRetry::Run(sql) => {
                if self.running {
                    return Err("Query is already running".to_owned());
                }
                if sql.trim().is_empty() {
                    return Err("SQL is required".to_owned());
                }
                self.running = true;
            }
            EditorRetry::Save(request) => {
                if self.saving {
                    return Err("Query is already being saved".to_owned());
                }
                let draft = EditorDraft {
                    name: request.name.clone(),
                    sql: request.sql.clone(),
                };
                if let Some(message) = draft.validation() {
                    return Err(message.to_owned());
                }
                self.saving = true;
            }
            EditorRetry::Delete(_) => {}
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

pub fn insert_tab(value: &str, start: usize, end: usize) -> (String, usize) {
    let start = start.min(value.len());
    let end = end.min(value.len()).max(start);
    if !value.is_char_boundary(start) || !value.is_char_boundary(end) {
        return (value.to_owned(), start);
    }
    let mut updated = String::with_capacity(value.len() + 2);
    updated.push_str(&value[..start]);
    updated.push_str("  ");
    updated.push_str(&value[end..]);
    (updated, start + 2)
}

pub fn numeric_column(result: &QueryResult) -> Option<usize> {
    result
        .columns
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(index, _)| result.rows.first()?.get(index)?.as_f64().map(|_| index))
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
    let sidebar = use_resource(use_reactive!(|revision, project_id| {
        let _ = revision;
        let api = list_api.clone();
        async move { futures::join!(api.list(&project_id), api.history(&project_id)) }
    }));
    let sidebar_state = sidebar.read().clone();
    rsx! {
        nav { aria_label: "Insights queries",
            a { href: insights_new_path(&project_id), "New Query" }
            h2 { "Saved Queries" }
            match sidebar_state.as_ref() {
                None => rsx! { p { role: "status", class: "insights-sidebar-skeleton", "Loading saved queries…" } },
                Some((Err(error), _)) => rsx! {
                    p { role: "alert", "Could not load saved queries: {error.message}" }
                },
                Some((Ok(page), _)) if page.data.is_empty() => rsx! {
                    p { "No saved queries yet" }
                    a { href: insights_new_path(&project_id), "Create a query" }
                },
                Some((Ok(page), _)) => rsx! {
                    ul { class: "insights-saved-queries",
                        for query in &page.data {
                            li { key: "{query.id}",
                                a {
                                    href: saved_query_path(&project_id, query),
                                    strong { "{query.name}" }
                                    code { "{first_line(&query.sql)}" }
                                }
                            }
                        }
                    }
                },
            }
            h2 { "History" }
            match sidebar_state.as_ref() {
                None => rsx! { p { role: "status", class: "insights-sidebar-skeleton", "Loading history…" } },
                Some((_, Err(error))) => rsx! { p { role: "alert", "Could not load history: {error.message}" } },
                Some((_, Ok(page))) if page.data.is_empty() => rsx! { p { "No queries yet" } },
                Some((_, Ok(page))) => rsx! {
                    ul { class: "insights-history",
                        for entry in &page.data {
                            li { key: "{entry.id}",
                                a {
                                    href: history_path(&project_id, entry),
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

#[component]
pub fn InsightsEditor(
    project_id: String,
    api: InsightsPort,
    initial_name: Option<String>,
    initial_sql: Option<String>,
    initial_query: Option<String>,
) -> Element {
    let initial = EditorDraft::from_url(initial_name.as_deref(), initial_sql.as_deref());
    let mut model = use_signal(|| EditorModel::for_project(&project_id, initial));
    let route_draft = EditorDraft::from_url(initial_name.as_deref(), initial_sql.as_deref());
    let mut notice = use_signal(|| None::<String>);
    let mut save_notice = use_signal(|| None::<String>);
    let mut delete_open = use_signal(|| false);
    let mut deleting = use_signal(|| false);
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
    let loaded = use_resource(use_reactive!(|requested_id, project_id| {
        let api = load_api.clone();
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
    let loaded_state = loaded.read().clone();
    let current_request_id = requested_id.clone();
    let mut applied_id = use_signal(|| None::<String>);
    use_effect(use_reactive!(|project_id, route_draft| {
        if model.peek().project_id != project_id {
            model.write().reset(&project_id, route_draft);
            applied_id.set(None);
            delete_open.set(false);
            deleting.set(false);
        }
    }));
    use_effect(use_reactive!(|route_key| {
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
        let mut state = model.write();
        state.generation = state.generation.wrapping_add(1);
        state.draft = draft;
        state.saved = None;
        state.query_id = None;
        state.running = false;
        state.saving = false;
        state.error = None;
        state.outcome_unknown = false;
        state.failed_operation = None;
        state.failed_run = None;
        state.failed_save = None;
        state.failed_delete = None;
    }));
    use_effect(use_reactive!(|(
        loaded_state,
        current_request_id,
        project_id,
    )| {
        let Some(Some((loaded_project, requested_id, Ok(query)))) = loaded_state.as_ref() else {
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
    }));
    let missing_query = matches!(loaded_state.as_ref(), Some(Some((loaded_project, id, Err(error)))) if loaded_project == &project_id && Some(id) == requested_id.as_ref() && error.status == Some(404));

    use_effect(move || {
        let Some(position) = caret() else {
            return;
        };
        caret.set(None);
        restore_caret(position);
    });

    rsx! {
        section { class: "insights-editor", aria_labelledby: "insights-heading",
            h1 { id: "insights-heading", tabindex: -1, "Insights" }
            InsightsSidebar { project_id: project_id.clone(), api: api.clone(), revision: sidebar_revision_value }
            if missing_query {
                div { role: "alert", class: "insights-error",
                    p { "Query not found" }
                    a { href: insights_path(&project_id), "Back to the editor" }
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
                            let api = save_api.clone();
                            let project_id = save_project_id.clone();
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
                            if event.key() == Key::Tab && !event.modifiers().contains(Modifiers::SHIFT) {
                                event.prevent_default();
                                let sql = model.peek().draft.sql.clone();
                                let (start, end) = selection(&event, &sql);
                                let (updated, position) = insert_tab(&sql, start, end);
                                model.write().draft.sql = updated;
                                caret.set(Some(utf16_offset(&updated, position)));
                            }
                        },
                    }
                }
                div { class: "insights-toolbar",
                    button { r#type: "button", onclick: move |_| { ai_prompt.set(String::new()); ai_open.set(true); }, "SQL AI" }
                    button { r#type: "submit", disabled: !current.draft.can_save(current.saving, current.saved.as_ref()), "Save" }
                    if current.query_id.is_some() {
                        button { r#type: "button", disabled: current.saving || deleting(), onclick: move |_| delete_open.set(true), "Delete" }
                    }
                    button {
                        r#type: "button",
                        disabled: !current.draft.can_run(current.running),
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
                        button { r#type: "button", onclick: move |_| retry_operation(&retry_api, &retry_project_id, model, sidebar_revision, delete_open), "Retry" }
                    }
                }
            }
            if let Some(message) = notice() { p { role: "alert", "{message}" } }
            if let Some(message) = save_notice() { p { role: "status", "{message}" } }
            if delete_open() {
                DeleteQueryDialog {
                    name: current.draft.name.clone(),
                    busy: deleting(),
                    on_cancel: move |_| if !deleting() { delete_open.set(false); },
                    on_confirm: move |_| {
                        let Some(id) = model.peek().query_id.clone() else {
                            delete_open.set(false);
                            return;
                        };
                        deleting.set(true);
                        let api = api.clone();
                        let project_id = project_id.clone();
                        model.write().failed_delete = Some(id.clone());
                        let generation = model.peek().generation;
                        spawn(async move {
                            let result = api.delete(&project_id, &id).await;
                            let mut state = model.write();
                            if state.project_id != project_id || state.generation != generation {
                                return;
                            }
                            state.finish_delete(result);
                            let succeeded = state.failed_operation != Some(EditorOperation::Delete);
                            let retryable = state.error.as_ref().is_some_and(|error| error.retryable);
                            drop(state);
                            deleting.set(false);
                            if succeeded {
                                delete_open.set(false);
                                sidebar_revision += 1;
                            } else if !retryable {
                                delete_open.set(false);
                            }
                        });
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
        div { class: "insights-dialog-backdrop",
            div {
                class: "insights-dialog",
                role: "alertdialog",
                aria_modal: "true",
                aria_labelledby: "delete-query-heading",
                aria_describedby: "delete-query-description",
                tabindex: -1,
                onkeydown: move |event| {
                    if event.key() == Key::Escape && !busy {
                        event.prevent_default();
                        on_cancel.call(());
                    }
                },
                h2 { id: "delete-query-heading", "Delete saved query" }
                p { id: "delete-query-description", "Delete “{name}”? This cannot be undone." }
                button { r#type: "button", disabled: busy, onclick: move |_| on_cancel.call(()), "Cancel" }
                button { r#type: "button", disabled: busy, onclick: move |_| on_confirm.call(()), if busy { "Deleting…" } else { "Delete “{name}”" } }
            }
        }
    }
}

/// Fabro's SQL AI dialog inserts a fixed statement; it is a local prototype and
/// performs no generation request (contract Screen 1 §2/§3).
#[component]
fn SqlAiDialog(
    prompt: String,
    on_prompt: EventHandler<String>,
    on_cancel: EventHandler<()>,
    on_generate: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: "insights-dialog-backdrop",
            div {
                class: "insights-dialog",
                role: "dialog",
                aria_modal: "true",
                aria_labelledby: "sql-ai-heading",
                tabindex: -1,
                onkeydown: move |event| {
                    if event.key() == Key::Escape {
                        event.prevent_default();
                        on_cancel.call(());
                    }
                },
                h2 { id: "sql-ai-heading", "SQL AI" }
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

/// Browser selection offsets are UTF-16 code units; `insert_tab` uses UTF-8 bytes.
fn byte_offset(value: &str, utf16_offset: usize) -> usize {
    let mut units = 0;
    for (index, character) in value.char_indices() {
        if units >= utf16_offset {
            return index;
        }
        units += character.len_utf16();
        if units > utf16_offset {
            return index;
        }
    }
    value.len()
}

fn utf16_offset(value: &str, byte_offset: usize) -> usize {
    value.get(..byte_offset.min(value.len())).map_or_else(
        || value.encode_utf16().count(),
        |prefix| prefix.encode_utf16().count(),
    )
}

#[cfg(target_arch = "wasm32")]
fn selection(event: &KeyboardEvent, sql: &str) -> (usize, usize) {
    use dioxus_web::WebEventExt;
    use wasm_bindgen::JsCast;

    let Some(native) = event.data.try_as_web_event() else {
        return (0, 0);
    };
    let Some(target) = native.target() else {
        return (0, 0);
    };
    let Ok(textarea) = target.dyn_into::<web_sys::HtmlTextAreaElement>() else {
        return (0, 0);
    };
    let start = textarea
        .selection_start()
        .ok()
        .flatten()
        .map_or(0, |value| value as usize);
    let end = textarea
        .selection_end()
        .ok()
        .flatten()
        .map_or(start, |value| value as usize);
    (byte_offset(sql, start), byte_offset(sql, end))
}

#[cfg(not(target_arch = "wasm32"))]
fn selection(_event: &KeyboardEvent, _sql: &str) -> (usize, usize) {
    (0, 0)
}

#[cfg(target_arch = "wasm32")]
fn restore_caret(position: usize) {
    use wasm_bindgen::JsCast;

    let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("insight-sql"))
    else {
        return;
    };
    let Ok(textarea) = element.dyn_into::<web_sys::HtmlTextAreaElement>() else {
        return;
    };
    let position = position as u32;
    let _ = textarea.set_selection_range(position, position);
    let _ = textarea.focus();
}

#[cfg(not(target_arch = "wasm32"))]
fn restore_caret(_position: usize) {}

fn run_query(
    api: &InsightsPort,
    project_id: &str,
    model: Signal<EditorModel>,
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
) {
    let api = api.clone();
    let project_id = project_id.to_owned();
    let generation = model.peek().generation;
    spawn(async move {
        let result = api.save(&project_id, request).await;
        let succeeded = result.is_ok();
        let mut state = model.write();
        if state.project_id != project_id || state.generation != generation {
            return;
        }
        state.finish_save(result);
        drop(state);
        if succeeded {
            sidebar_revision += 1;
        }
    });
}

fn retry_operation(
    api: &InsightsPort,
    project_id: &str,
    model: Signal<EditorModel>,
    sidebar_revision: Signal<u64>,
    mut delete_open: Signal<bool>,
) {
    let request = { model.write().begin_retry() };
    match request {
        Ok(EditorRetry::Run(sql)) => execute_request(api, project_id, sql, model, sidebar_revision),
        Ok(EditorRetry::Save(request)) => {
            save_request(api, project_id, request, model, sidebar_revision)
        }
        Ok(EditorRetry::Delete(id)) => {
            if model.peek().query_id.as_deref() != Some(id.as_str()) {
                model.write().error = Some(ApiError::permanent(
                    "The query selection changed. Reopen the query before deleting it.",
                ));
                delete_open.set(false);
            } else {
                delete_open.set(true);
            }
        }
        Err(message) => model.write().error = Some(ApiError::permanent(message)),
    }
}

pub fn insights_path(project_id: &str) -> String {
    format!("/dioxus/factories/{}/insights", super::encode(project_id))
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditorUrlState {
    pub name: Option<String>,
    pub sql: Option<String>,
    pub query: Option<String>,
}
