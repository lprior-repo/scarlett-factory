use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use super::ports::{ApiError, InsightsPort, QueryResult};

pub const DEFAULT_SQL: &str = "SELECT workflow_name, AVG(duration_seconds) as avg_duration,\n       COUNT(*) as run_count\nFROM runs\nGROUP BY workflow_name\nORDER BY avg_duration DESC\nLIMIT 20";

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
            name: name.filter(|value| !value.trim().is_empty()).map_or(defaults.name, str::to_owned),
            sql: sql.filter(|value| !value.trim().is_empty()).map_or(defaults.sql, str::to_owned),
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

#[derive(Clone, Debug, PartialEq)]
pub struct EditorModel {
    pub draft: EditorDraft,
    pub saved: Option<EditorDraft>,
    pub query_id: Option<String>,
    pub result: Option<QueryResult>,
    pub view: ResultView,
    pub running: bool,
    pub saving: bool,
    pub error: Option<ApiError>,
    pub outcome_unknown: bool,
}

impl EditorModel {
    pub fn new(draft: EditorDraft) -> Self {
        Self {
            saved: Some(draft.clone()),
            draft,
            query_id: None,
            result: None,
            view: ResultView::Chart,
            running: false,
            saving: false,
            error: None,
            outcome_unknown: false,
        }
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
        Ok(self.draft.sql.clone())
    }

    pub fn finish_run(&mut self, result: Result<QueryResult, ApiError>) {
        self.running = false;
        match result {
            Ok(result) => {
                self.result = Some(result);
                self.error = None;
                self.outcome_unknown = false;
            }
            Err(error) => {
                self.outcome_unknown = error.outcome_unknown;
                self.error = Some(error);
            }
        }
    }

    pub fn begin_save(&mut self) -> Result<super::ports::SaveQueryRequest, String> {
        if self.saving {
            return Err("Query is already being saved".to_owned());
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
        Ok(super::ports::SaveQueryRequest {
            name: self.draft.name.trim().to_owned(),
            sql: self.draft.sql.trim().to_owned(),
        })
    }

    pub fn finish_save(&mut self, result: Result<super::ports::SavedQuery, ApiError>) {
        self.saving = false;
        match result {
            Ok(query) => {
                self.query_id = Some(query.id);
                self.saved = Some(EditorDraft { name: query.name, sql: query.sql });
                self.error = None;
                self.outcome_unknown = false;
            }
            Err(error) => {
                self.outcome_unknown = error.outcome_unknown;
                self.error = Some(error);
            }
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
    result.columns.iter().enumerate().skip(1).find_map(|(index, _)| {
        result.rows.first()?.get(index)?.as_f64().map(|_| index)
    })
}

pub fn display_cell(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(value) => value.clone(),
        serde_json::Value::Number(value) => value.to_string(),
        other => other.to_string(),
    }
}

#[component]
pub fn InsightsEditor(project_id: String, api: InsightsPort, initial_name: Option<String>, initial_sql: Option<String>) -> Element {
    let initial = EditorDraft::from_url(initial_name.as_deref(), initial_sql.as_deref());
    let mut model = use_signal(|| EditorModel::new(initial));
    let mut notice = use_signal(|| None::<String>);
    let mut name_editing = use_signal(|| false);
    let current = model();
    let saved_label = current.saved.as_ref().map(|saved| saved.name.clone());
    let save_api = api.clone();
    let save_project_id = project_id.clone();
    let key_api = api.clone();
    let key_project_id = project_id.clone();
    let click_api = api.clone();
    let click_project_id = project_id.clone();
    let retry_api = api.clone();
    let retry_project_id = project_id.clone();
    rsx! {
        section { class: "insights-editor", aria_labelledby: "insights-heading",
            h1 { id: "insights-heading", tabindex: -1, "Insights" }
            nav { aria_label: "Insights queries",
                a { href: insights_new_path(&project_id), "New Query" }
                h2 { "Saved Queries" }
                if saved_label.is_none() { p { "No saved queries yet" } }
                if let Some(name) = saved_label { button { r#type: "button", "{name}" } }
                h2 { "History" }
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
                            let id = model.peek().query_id.clone();
                            let api = save_api.clone();
                            let project_id = save_project_id.clone();
                            spawn(async move {
                                let result = api.save(&project_id, id.as_deref(), request).await;
                                model.write().finish_save(result);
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
                        if event.key() == Key::Enter && (event.modifiers().contains(Modifiers::CONTROL) || event.modifiers().contains(Modifiers::META)) {
                            event.prevent_default();
                            run_query(&key_api, &key_project_id, model);
                        }
                    },
                }
                div { class: "insights-toolbar",
                    button { r#type: "button", disabled: true, title: "SQL generation requires a configured generation endpoint", "SQL AI" }
                    button { r#type: "submit", disabled: !current.draft.can_save(current.saving, current.saved.as_ref()), "Save" }
                    button {
                        r#type: "button",
                        disabled: !current.draft.can_run(current.running),
                        onclick: move |_| run_query(&click_api, &click_project_id, model),
                        if current.running { "Running…" } else { "Run" }
                    }
                }
            }
            if current.running && current.result.is_none() { p { role: "status", "Executing query…" } }
            if let Some(error) = &current.error {
                div { role: "alert", class: "insights-error",
                    p { "{error.message}" }
                    if error.outcome_unknown { p { "The outcome is unknown. Retry before creating a duplicate." } }
                    button { r#type: "button", onclick: move |_| run_query(&retry_api, &retry_project_id, model), "Retry" }
                }
            }
            if let Some(message) = notice() { p { role: "alert", "{message}" } }
            if let Some(result) = &current.result {
                QueryResultView { result: result.clone(), view: current.view, on_view: move |view| model.write().view = view }
            }
        }
    }
}

fn run_query(api: &InsightsPort, project_id: &str, mut model: Signal<EditorModel>) {
    let request = model.write().begin_run();
    match request {
        Err(message) => model.write().error = Some(ApiError::permanent(message)),
        Ok(sql) => {
            let api = api.clone();
            let project_id = project_id.to_owned();
            spawn(async move {
                let result = api.execute(&project_id, &sql).await;
                model.write().finish_run(result);
            });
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
    format!("{}?name={}&sql={}", insights_path(project_id), super::encode(template.title), super::encode(template.sql))
}

#[component]
fn QueryResultView(result: QueryResult, view: ResultView, on_view: EventHandler<ResultView>) -> Element {
    let numeric = numeric_column(&result);
    rsx! {
        div { class: "query-result", "data-testid": "query-result",
            p { role: "status",
                "Elapsed: {result.elapsed:.3}s · Returned: {result.row_count} rows"
                if let Some(read) = result.rows_read { " · Read: {read} rows" }
                if let Some(bytes) = result.bytes_read { " ({bytes} bytes)" }
            }
            div { role: "group", aria_label: "Result view",
                button { r#type: "button", aria_pressed: view == ResultView::Chart, onclick: move |_| on_view.call(ResultView::Chart), "Chart" }
                button { r#type: "button", aria_pressed: view == ResultView::Table, onclick: move |_| on_view.call(ResultView::Table), "Table" }
            }
            if view == ResultView::Table || numeric.is_none() {
                if result.rows.is_empty() { p { "No rows returned" } }
                div { class: "query-result-scroll", tabindex: 0,
                    table {
                        thead { tr { for column in &result.columns { th { key: "{column}", "{column}" } } } }
                        tbody {
                            for (index, row) in result.rows.iter().enumerate() {
                                tr { key: "{index}", for value in row { td { "{display_cell(value)}" } } }
                            }
                        }
                    }
                }
                if view == ResultView::Chart && numeric.is_none() { p { "No numeric columns to chart" } }
            } else if let Some(column) = numeric {
                ResultChart { result: result.clone(), column }
            }
        }
    }
}

#[component]
fn ResultChart(result: QueryResult, column: usize) -> Element {
    let values = result.rows.iter().filter_map(|row| row.get(column)?.as_f64()).collect::<Vec<_>>();
    let maximum = values.iter().copied().fold(0.0_f64, f64::max).max(1.0);
    rsx! {
        svg { class: "insights-chart", role: "img", "aria-label": "Query result bar chart", view_box: "0 0 640 240",
            for (index, value) in values.iter().enumerate() {
                rect {
                    key: "{index}",
                    x: index * 40 + 20,
                    y: 220 - (value / maximum * 200.0) as i32,
                    width: 28,
                    height: (value / maximum * 200.0) as i32,
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditorUrlState {
    pub name: Option<String>,
    pub sql: Option<String>,
    pub query: Option<String>,
}
