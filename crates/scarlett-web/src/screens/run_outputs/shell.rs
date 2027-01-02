use dioxus::prelude::*;

use super::client::{Api, ApiError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenContext {
    pub project_id: String,
    pub run_id: String,
    pub query: std::collections::BTreeMap<String, String>,
    pub api: Api,
    pub source_loader: Option<super::model::source::SourceLoader>,
}

impl ScreenContext {
    pub fn new(project_id: String, run_id: String, api: Api) -> Self {
        Self {
            project_id,
            run_id,
            query: Default::default(),
            api,
            source_loader: None,
        }
    }

    pub fn with_source_loader(mut self, loader: super::model::source::SourceLoader) -> Self {
        self.source_loader = Some(loader);
        self
    }

    pub fn first(&self, key: &str) -> Option<&str> {
        self.query.get(key).map(String::as_str)
    }

    pub fn run(&self) -> super::client::ProjectRun {
        self.api.run(self.run_id.clone())
    }

    pub fn path(&self, suffix: &str) -> String {
        self.run().web_path(&self.project_id, suffix)
    }
}

#[component]
pub fn Loading(label: &'static str) -> Element {
    rsx! {
        div { class: "run-outputs-loading", role: "status", aria_live: "polite",
            p { "{label}" }
        }
    }
}

#[component]
pub fn Failure(title: String, message: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        section { class: "run-outputs-error", role: "alert",
            h2 { "{title}" }
            p { "{message}" }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

#[component]
pub fn Empty(title: &'static str, description: &'static str) -> Element {
    rsx! {
        section { class: "run-outputs-empty",
            h2 { "{title}" }
            p { "{description}" }
        }
    }
}

#[component]
pub fn Notice(message: String, error: bool, on_retry: Option<EventHandler<()>>) -> Element {
    rsx! {
        div { class: if error { "run-outputs-notice run-outputs-error" } else { "run-outputs-notice" }, role: if error { "alert" } else { "status" }, aria_live: "polite",
            span { "{message}" }
            if let Some(on_retry) = on_retry {
                button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceTab {
    Source,
    Logs,
    Events,
    Artifacts,
    Settings,
}

impl EvidenceTab {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Logs => "logs",
            Self::Events => "events",
            Self::Artifacts => "artifacts",
            Self::Settings => "settings",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Source => "Graph Source",
            Self::Logs => "Run Logs",
            Self::Events => "Run Events",
            Self::Artifacts => "Artifacts",
            Self::Settings => "Run Settings",
        }
    }
}

pub const TABS: [EvidenceTab; 5] = [
    EvidenceTab::Source,
    EvidenceTab::Logs,
    EvidenceTab::Events,
    EvidenceTab::Artifacts,
    EvidenceTab::Settings,
];

#[component]
pub fn EvidenceShell(
    context: ScreenContext,
    active: Option<EvidenceTab>,
    stages: Option<Result<Vec<super::client::Stage>, ApiError>>,
    children: Element,
) -> Element {
    let mut collapsed = use_signal(|| false);
    let sidebar_id = "run-outputs-stage-sidebar";
    let collapse_label = if collapsed() {
        "Expand sidebar"
    } else {
        "Collapse sidebar"
    };
    let collapse_icon = if collapsed() { "›" } else { "‹" };
    let sidebar_class = if collapsed() {
        "run-outputs-sidebar run-outputs-collapsed"
    } else {
        "run-outputs-sidebar"
    };
    rsx! {
        main { class: "run-outputs-shell",
            if active.is_some() {
                aside { id: sidebar_id, class: sidebar_class,
                    button {
                        r#type: "button",
                        aria_label: collapse_label,
                        title: collapse_label,
                        aria_expanded: !collapsed(),
                        aria_controls: sidebar_id,
                        onclick: move |_| collapsed.toggle(),
                        "{collapse_icon}"
                    }
                    if !collapsed() {
                        EvidenceNav { context: context.clone(), active }
                        match stages {
                            None => rsx! { p { role: "status", "Loading stages…" } },
                            Some(Err(error)) => rsx! { p { role: "alert", "Couldn't load stages: {error.message}" } },
                            Some(Ok(stages)) => {
                                let stages = stages
                                    .iter()
                                    .filter(|stage| super::model::artifacts::is_visible_stage(&stage.node_id))
                                    .collect::<Vec<_>>();
                                rsx! {
                                    if stages.is_empty() {
                                        p { role: "status", "No stages available for this run." }
                                    } else {
                                        ol { class: "run-outputs-stages", aria_label: "Run stages",
                                            for stage in stages {
                                                li { key: "{stage.id}", "data-stage-id": "{stage.id}",
                                                    span { "{stage.label()}" }
                                                    span { class: "run-outputs-stage-status", "{stage.status}" }
                                                    span { "{stage.wall_time_ms.map(|ms| super::stream::format_duration(ms as i64)).unwrap_or_else(|| \"--\".to_owned())}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            },
                        }
                    }
                }
            }
            section { class: "run-outputs-content", {children} }
        }
    }
}

#[derive(Clone, Debug)]
pub struct RunStages {
    pub run: super::client::Run,
    pub stages: Vec<super::client::Stage>,
}

pub async fn load_run_stages(run: &super::client::ProjectRun) -> Result<RunStages, ApiError> {
    let (run, stages) = futures::future::join(run.run(), run.stages()).await;
    Ok(RunStages {
        run: run?,
        stages: stages?,
    })
}

pub fn error_text(error: &ApiError, fallback: &str) -> String {
    if error.message.trim().is_empty() {
        fallback.to_owned()
    } else {
        error.message.clone()
    }
}

pub fn changed_summary(total: u64, additions: u64, deletions: u64) -> String {
    let noun = if total == 1 { "file" } else { "files" };
    let mut summary = format!("{total} {noun} changed");
    if total > 0 && (additions > 0 || deletions > 0) {
        summary.push_str(&format!(" +{additions} −{deletions}"));
    }
    summary
}

pub fn retry(revision: &mut Signal<u64>) {
    let next = revision.peek().wrapping_add(1);
    *revision.write() = next;
}

pub fn apply_generation<T: Clone>(
    latest_generation: u64,
    request_generation: u64,
    current: &Option<Result<T, ApiError>>,
    next: Result<T, ApiError>,
) -> Option<(Option<Result<T, ApiError>>, Option<ApiError>)> {
    if latest_generation != request_generation {
        return None;
    }
    let update = match next {
        Ok(value) => (Some(Ok(value)), None),
        Err(error) if current.as_ref().is_some_and(Result::is_ok) => (current.clone(), Some(error)),
        Err(error) => (Some(Err(error)), None),
    };
    Some(update)
}

pub fn evidence_route(context: &ScreenContext, tab: Option<EvidenceTab>) -> crate::routes::Route {
    let project_id = context.project_id.clone();
    let run_id = context.run_id.clone();
    match tab {
        None => crate::routes::Route::RunFiles {
            project_id,
            run_id,
            scope: None,
            commit: None,
        },
        Some(EvidenceTab::Artifacts) => crate::routes::Route::RunArtifacts { project_id, run_id },
        Some(EvidenceTab::Logs) => crate::routes::Route::RunLogs { project_id, run_id },
        Some(EvidenceTab::Events) => crate::routes::Route::RunEvents {
            project_id,
            run_id,
            view: None,
        },
        Some(EvidenceTab::Source) => crate::routes::Route::RunSource { project_id, run_id },
        Some(EvidenceTab::Settings) => crate::routes::Route::RunSettings {
            project_id,
            run_id,
            view: None,
        },
    }
}

#[component]
pub fn EvidenceNav(context: ScreenContext, active: Option<EvidenceTab>) -> Element {
    rsx! {
        nav { aria_label: "Evidence views",
            Link {
                to: evidence_route(&context, None),
                aria_current: if active.is_none() { "page" } else { "false" },
                "Files"
            }
            for tab in TABS {
                Link {
                    to: evidence_route(&context, Some(tab)),
                    aria_current: if active == Some(tab) { "page" } else { "false" },
                    "{tab.label()}"
                }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub fn set_query(key: &str, value: Option<&str>, replace: bool) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let location = window.location();
    let Ok(search) = location.search() else {
        return;
    };
    let mut params = search
        .strip_prefix('?')
        .unwrap_or_default()
        .split('&')
        .filter(|part| !part.is_empty())
        .filter_map(|part| {
            part.split_once('=')
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
        })
        .filter(|(name, _)| name != key)
        .collect::<Vec<_>>();
    if let Some(value) = value {
        params.push((super::client::encode(key), super::client::encode(value)));
    }
    let search = if params.is_empty() {
        String::new()
    } else {
        format!(
            "?{}",
            params
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join("&")
        )
    };
    let path = location.pathname().unwrap_or_default();
    let hash = location.hash().unwrap_or_default();
    let target = format!("{path}{search}{hash}");
    if replace {
        if let Ok(history) = window.history() {
            let _ = history.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&target));
        }
    } else if let Ok(history) = window.history() {
        let _ = history.push_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&target));
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn set_query(_key: &str, _value: Option<&str>, _replace: bool) {}

#[cfg(target_arch = "wasm32")]
pub fn set_hash(value: Option<&str>, replace: bool) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let location = window.location();
    let path = location.pathname().unwrap_or_default();
    let search = location.search().unwrap_or_default();
    let hash = value
        .map(|value| format!("#file={}", super::client::encode(value)))
        .unwrap_or_default();
    let target = format!("{path}{search}{hash}");
    if let Ok(history) = window.history() {
        if replace {
            let _ = history.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&target));
        } else {
            let _ = history.push_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&target));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn set_hash(_value: Option<&str>, _replace: bool) {}

pub fn deep_link() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        let hash = web_sys::window()
            .and_then(|window| Some(window.location()))
            .and_then(|location| location.hash().ok())?;
        let value = hash.strip_prefix("#file=")?;
        return percent_encoding::percent_decode_str(value)
            .decode_utf8()
            .ok()
            .map(|value| value.into_owned());
    }
    #[cfg(not(target_arch = "wasm32"))]
    None
}

#[cfg(target_arch = "wasm32")]
pub fn keyboard_ignored(event: &Event<KeyboardData>) -> bool {
    use dioxus::html::ModifiersInteraction;
    use wasm_bindgen::JsCast;
    let data = event.data();
    let modifiers = data.modifiers();
    if !(modifiers
        & (dioxus::html::Modifiers::CONTROL
            | dioxus::html::Modifiers::META
            | dioxus::html::Modifiers::ALT))
        .is_empty()
    {
        return true;
    }
    let Some(target) = data
        .downcast::<web_sys::KeyboardEvent>()
        .and_then(|event| event.target())
    else {
        return false;
    };
    let Some(element) = target.dyn_ref::<web_sys::Element>() else {
        return false;
    };
    element.tag_name().eq_ignore_ascii_case("INPUT")
        || element.tag_name().eq_ignore_ascii_case("TEXTAREA")
        || element.tag_name().eq_ignore_ascii_case("SELECT")
        || element.has_attribute("contenteditable")
}

#[cfg(not(target_arch = "wasm32"))]
pub fn keyboard_ignored(_event: &Event<KeyboardData>) -> bool {
    false
}

#[cfg(target_arch = "wasm32")]
pub fn focus_element(id: &str) {
    use wasm_bindgen::JsCast;
    if let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(id))
    {
        if let Ok(element) = element.clone().dyn_into::<web_sys::HtmlElement>() {
            let _ = element.focus();
        }
        if let Ok(element) = element.dyn_into::<web_sys::Element>() {
            let _ = element.scroll_into_view();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn focus_element(_id: &str) {}

#[cfg(target_arch = "wasm32")]
pub fn now_millis() -> f64 {
    js_sys::Date::now()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn now_millis() -> f64 {
    0.0
}

pub fn elapsed_seconds(since: f64) -> u64 {
    ((now_millis() - since).max(0.0) / 1000.0).floor() as u64
}

#[cfg(target_arch = "wasm32")]
pub fn timestamp_age(timestamp: Option<&str>) -> Option<u64> {
    let timestamp = timestamp?;
    let parsed = js_sys::Date::parse(timestamp);
    parsed.is_finite().then(|| elapsed_seconds(parsed))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn timestamp_age(_timestamp: Option<&str>) -> Option<u64> {
    None
}

pub async fn copy_text(text: &str) -> Result<(), String> {
    copy_text_impl(text).await
}

#[cfg(target_arch = "wasm32")]
async fn copy_text_impl(text: &str) -> Result<(), String> {
    let promise = web_sys::window()
        .ok_or_else(|| "Clipboard is unavailable.".to_owned())?
        .navigator()
        .clipboard()
        .write_text(text);
    wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))
}

#[cfg(not(target_arch = "wasm32"))]
async fn copy_text_impl(_text: &str) -> Result<(), String> {
    Err("Clipboard is available in the browser build.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_results_ignore_stale_generations_and_keep_success_on_refresh_error() {
        let current = Some(Ok("new".to_owned()));
        assert_eq!(apply_generation(2, 1, &current, Ok("old".to_owned())), None);
        let error = ApiError::transport("offline");
        let (data, refresh_error) = apply_generation(2, 2, &current, Err(error.clone())).unwrap();
        assert_eq!(data, current);
        assert_eq!(refresh_error, Some(error));
        let (data, refresh_error) =
            apply_generation(3, 3, &current, Ok("latest".to_owned())).unwrap();
        assert_eq!(data, Some(Ok("latest".to_owned())));
        assert_eq!(refresh_error, None);
    }

    #[test]
    fn initial_errors_do_not_become_retained_data() {
        let error = ApiError::transport("offline");
        let (data, refresh_error) =
            apply_generation::<String>(1, 1, &None, Err(error.clone())).unwrap();
        assert_eq!(data, Some(Err(error)));
        assert_eq!(refresh_error, None);
    }
}

pub async fn save_bytes(bytes: Vec<u8>, name: &str) -> Result<(), String> {
    save_bytes_impl(bytes, name).await
}

#[cfg(target_arch = "wasm32")]
async fn save_bytes_impl(bytes: Vec<u8>, name: &str) -> Result<(), String> {
    use wasm_bindgen::JsCast;

    let window = web_sys::window().ok_or_else(|| "Downloads are unavailable.".to_owned())?;
    let document = window
        .document()
        .ok_or_else(|| "Downloads are unavailable.".to_owned())?;
    let array = js_sys::Uint8Array::from(bytes.as_slice());
    let parts = js_sys::Array::new();
    parts.push(&array);
    let blob =
        web_sys::Blob::new_with_u8_array_sequence(&parts).map_err(|error| format!("{error:?}"))?;
    let url =
        web_sys::Url::create_object_url_with_blob(&blob).map_err(|error| format!("{error:?}"))?;
    let anchor = document
        .create_element("a")
        .map_err(|error| format!("{error:?}"))?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|error| format!("{error:?}"))?;
    anchor.set_href(&url);
    anchor.set_download(name);
    anchor.click();
    gloo_timers::future::TimeoutFuture::new(1_000).await;
    let _ = web_sys::Url::revoke_object_url(&url);
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
async fn save_bytes_impl(_bytes: Vec<u8>, _name: &str) -> Result<(), String> {
    Err("Downloads are available in the browser build.".to_owned())
}
