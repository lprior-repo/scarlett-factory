use std::collections::HashSet;

mod approvals;
mod composer;
mod model_picker;
mod prose;
mod thread_actions;
mod title;
#[cfg(test)]
mod transcript_tests;
mod workspace;

use crate::api::{PROJECTS, encode};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    ErrorNotice, Route,
    api::{self, ApiError},
    ui,
};

const CONTROLLER_ID: &str = "code";
const TRANSCRIPT_PAGE_SIZE: u32 = 100;
const MAX_EXTRA_REFRESH_PAGES: u32 = 16;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowsResponse {
    #[serde(default)]
    groups: Vec<RowGroup>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RowGroup {
    key: Option<String>,
    #[serde(default)]
    rows: Vec<SessionRow>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionRow {
    session: SessionInfo,
    origin: Option<String>,
    status: Option<String>,
    updated_at: Option<String>,
    #[serde(default)]
    pinned: bool,
    card: Option<CardInfo>,
    thread_id: Option<String>,
    phase_label: Option<String>,
    pull_request: Option<PullRequest>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionInfo {
    session_id: String,
    title: Option<String>,
    branch: Option<String>,
    owner: Option<Owner>,
}

#[derive(Debug, Deserialize)]
struct Owner {
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CardInfo {
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PullRequest {
    number: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessagesResponse {
    #[serde(default)]
    messages: Vec<Message>,
    has_more: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct Message {
    id: String,
    role: String,
    #[serde(default)]
    content: Content,
}

#[derive(Debug, Default, Deserialize)]
struct Content {
    #[serde(default)]
    parts: Vec<Part>,
    #[serde(default)]
    metadata: Value,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum Part {
    Text {
        #[serde(default)]
        text: String,
    },
    Reasoning {
        #[serde(default)]
        reasoning: String,
    },
    File {
        filename: Option<String>,
        #[serde(default, rename = "mimeType")]
        mime_type: String,
    },
    ToolInvocation {
        #[serde(rename = "toolInvocation")]
        invocation: Option<Invocation>,
    },
    Error {
        #[serde(default)]
        error: Value,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Invocation {
    tool_name: Option<String>,
    state: Option<String>,
    args: Option<Value>,
    result: Option<Value>,
    error_text: Option<String>,
}

#[derive(Debug, PartialEq)]
enum PartView<'a> {
    Text(&'a str),
    Reasoning(&'a str),
    Error(&'static str),
    File {
        name: &'a str,
        mime: Option<&'a str>,
    },
    Tool {
        name: &'a str,
        state: &'a str,
        args: Option<String>,
        result: Option<String>,
        error: Option<&'a str>,
    },
}

trait FilterChoice: Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    fn wire(self) -> &'static str;
    fn label(self) -> &'static str;
    fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|choice| choice.wire() == value)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum SortKey {
    #[default]
    Activity,
    Updated,
    Created,
}

impl FilterChoice for SortKey {
    const ALL: &'static [Self] = &[Self::Activity, Self::Updated, Self::Created];
    fn wire(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Updated => "updated",
            Self::Created => "created",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Updated => "Last updated",
            Self::Created => "Created",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum GroupBy {
    Board,
    Status,
    Owner,
    #[default]
    Ungrouped,
}

impl FilterChoice for GroupBy {
    const ALL: &'static [Self] = &[Self::Board, Self::Status, Self::Owner, Self::Ungrouped];
    fn wire(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Status => "status",
            Self::Owner => "owner",
            Self::Ungrouped => "none",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Board => "Board",
            Self::Status => "Status",
            Self::Owner => "Owner",
            Self::Ungrouped => "No grouping",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum OwnerScope {
    #[default]
    Everyone,
    Mine,
}

impl FilterChoice for OwnerScope {
    const ALL: &'static [Self] = &[Self::Everyone, Self::Mine];
    fn wire(self) -> &'static str {
        match self {
            Self::Everyone => "all",
            Self::Mine => "mine",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Everyone => "Everyone",
            Self::Mine => "Mine",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum StatusFilter {
    #[default]
    Any,
    Waiting,
    Working,
    Initializing,
    Idle,
    Done,
}

impl FilterChoice for StatusFilter {
    const ALL: &'static [Self] = &[
        Self::Any,
        Self::Waiting,
        Self::Working,
        Self::Initializing,
        Self::Idle,
        Self::Done,
    ];
    fn wire(self) -> &'static str {
        match self {
            Self::Any => "all",
            Self::Waiting => "waiting",
            Self::Working => "working",
            Self::Initializing => "initializing",
            Self::Idle => "idle",
            Self::Done => "done",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Any => "Any status",
            Self::Waiting => "Waiting",
            Self::Working => "Working",
            Self::Initializing => "Initializing",
            Self::Idle => "Idle",
            Self::Done => "Done",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SessionQuery {
    sort: SortKey,
    group_by: GroupBy,
    owner: OwnerScope,
    status: StatusFilter,
}

#[derive(Clone, Debug, PartialEq)]
struct SessionRequest {
    project_id: String,
    query: SessionQuery,
}

struct LoadedRows {
    request: SessionRequest,
    result: Result<RowsResponse, ApiError>,
}

fn choice_select<T: FilterChoice>(
    test_id: &'static str,
    label: &'static str,
    current: T,
    on_change: EventHandler<T>,
) -> Element {
    let options: Vec<Element> = T::ALL
        .iter()
        .map(|choice| {
            let choice = *choice;
            rsx! {
                option { value: "{choice.wire()}", selected: choice == current, "{choice.label()}" }
            }
        })
        .collect();
    rsx! {
        label { class: "session-filter",
            span { "{label}" }
            select {
                "data-testid": test_id,
                onchange: move |event: FormEvent| {
                    if let Some(choice) = T::parse(&event.value()) {
                        on_change.call(choice);
                    }
                },
                {options.into_iter()}
            }
        }
    }
}

fn filter_controls(mut filters: Signal<SessionQuery>) -> Element {
    let query = filters();
    rsx! {
        div { class: "session-filters", role: "group", "aria-label": "Session filters",
            {choice_select("session-filter-sort", "Sort", query.sort, EventHandler::new(move |sort: SortKey| {
                filters.with_mut(|query| query.sort = sort);
            }))}
            {choice_select("session-filter-group", "Group", query.group_by, EventHandler::new(move |group_by: GroupBy| {
                filters.with_mut(|query| query.group_by = group_by);
            }))}
            {choice_select("session-filter-owner", "Owner", query.owner, EventHandler::new(move |owner: OwnerScope| {
                filters.with_mut(|query| query.owner = owner);
            }))}
            {choice_select("session-filter-status", "Status", query.status, EventHandler::new(move |status: StatusFilter| {
                filters.with_mut(|query| query.status = status);
            }))}
            button {
                r#type: "button",
                "data-testid": "session-filter-reset",
                disabled: query == SessionQuery::default(),
                onclick: move |_| filters.set(SessionQuery::default()),
                "Reset filters"
            }
        }
    }
}

fn session_rows_url(project_id: &str, query: SessionQuery) -> String {
    let mut url = format!(
        "{PROJECTS}/{}/session-rows?sort={}&groupBy={}&owner={}",
        encode(project_id),
        query.sort.wire(),
        query.group_by.wire(),
        query.owner.wire()
    );
    if query.status != StatusFilter::Any {
        url.push_str("&status=");
        url.push_str(query.status.wire());
    }
    url
}

fn session_url(session_id: &str) -> String {
    format!(
        "/api/agent-controller/{}/sessions/{}",
        encode(CONTROLLER_ID),
        encode(session_id),
    )
}

fn messages_url(session_id: &str, thread_id: &str, page: u32, per_page: u64) -> String {
    format!(
        "{}/threads/{}/messages?page={page}&perPage={per_page}",
        session_url(session_id),
        encode(thread_id)
    )
}

fn non_blank(text: &str) -> Option<&str> {
    (!text.trim().is_empty()).then_some(text)
}

fn or_label<'a>(value: Option<&'a str>, fallback: &'a str) -> &'a str {
    match value {
        Some(value) => value,
        None => fallback,
    }
}

fn transcript_session<'a>(
    workspace_id: Option<&'a str>,
    session_id_override: Option<&'a str>,
    thread_id: &'a str,
) -> &'a str {
    match (session_id_override.and_then(non_blank), workspace_id) {
        (Some(session_id), _) => session_id,
        (None, Some(workspace_id)) => workspace_id,
        (None, None) => thread_id,
    }
}

fn row_title(row: &SessionRow) -> &str {
    let session_title = row.session.title.as_deref().and_then(non_blank);
    let card_title = row
        .card
        .as_ref()
        .and_then(|card| card.title.as_deref())
        .and_then(non_blank);
    or_label(
        session_title.or(card_title),
        row.session.session_id.as_str(),
    )
}

fn owner_name(row: &SessionRow) -> Option<&str> {
    row.session
        .owner
        .as_ref()
        .and_then(|owner| owner.name.as_deref())
        .and_then(non_blank)
}

fn row_route(project_id: &str, row: &SessionRow) -> Option<Route> {
    let session_id = row.session.session_id.as_str();
    match row.origin.as_deref() {
        Some("factory") => Some(Route::WorkspaceSession {
            project_id: project_id.to_owned(),
            workspace_id: session_id.to_owned(),
            thread_id: or_label(row.thread_id.as_deref().and_then(non_blank), session_id)
                .to_owned(),
            sessionId: None,
        }),
        Some("user") => Some(Route::UserSession {
            project_id: project_id.to_owned(),
            thread_id: session_id.to_owned(),
        }),
        _ => None,
    }
}

fn role_label(message: &Message) -> &str {
    match message.role.as_str() {
        "signal" if message.content.metadata["signal"]["type"] == "user" => "You",
        "user" => "You",
        "assistant" => "Assistant",
        "system" => "System",
        "tool" => "Tool",
        other => other,
    }
}

fn pretty_json(value: &Value) -> Option<String> {
    (!value.is_null())
        .then(|| serde_json::to_string_pretty(value).ok())
        .flatten()
}

fn tool_view(invocation: &Invocation) -> PartView<'_> {
    let error = invocation.error_text.as_deref().and_then(non_blank);
    let (state, result) = if error.is_some() {
        ("output-error", None)
    } else {
        (
            or_label(invocation.state.as_deref(), "unknown"),
            invocation.result.as_ref().and_then(pretty_json),
        )
    };
    PartView::Tool {
        name: or_label(invocation.tool_name.as_deref(), "tool"),
        state,
        args: invocation.args.as_ref().and_then(pretty_json),
        result,
        error,
    }
}

fn failure_text(error: &Value) -> &'static str {
    match error["name"].as_str() {
        Some("ToolRunError") => "A tool failed, so the run stopped before its next step.",
        Some("ToolArgumentsError") => "The model called a tool with invalid arguments.",
        Some("ApprovalGateError") => "The approval could not be completed, so the run stopped.",
        Some("RequestBudgetError") => "The run reached its model request limit.",
        Some("TurnCancelledError") => "The run was cancelled.",
        _ => "The model provider could not return a reply.",
    }
}

fn part_view(part: &Part) -> Option<PartView<'_>> {
    match part {
        Part::Text { text } => non_blank(text).map(PartView::Text),
        Part::Reasoning { reasoning } => non_blank(reasoning).map(PartView::Reasoning),
        Part::Error { error } => Some(PartView::Error(failure_text(error))),
        Part::File {
            filename,
            mime_type,
        } => Some(PartView::File {
            name: or_label(filename.as_deref().and_then(non_blank), "Attachment"),
            mime: non_blank(mime_type),
        }),
        Part::ToolInvocation {
            invocation: Some(invocation),
        } => Some(tool_view(invocation)),
        Part::ToolInvocation { invocation: None } | Part::Other => None,
    }
}

fn part_element(part: PartView<'_>) -> Element {
    match part {
        PartView::Text(text) => prose::message(text),
        PartView::Error(text) => rsx! { p { class: "error", "{text}" } },
        PartView::Reasoning(text) => rsx! {
            details { class: "message-reasoning",
                summary { "Reasoning" }
                pre { "{text}" }
            }
        },
        PartView::File { name, mime } => {
            let label = mime.map_or_else(|| name.to_owned(), |mime| format!("{name} ({mime})"));
            rsx! { p { class: "message-file", "Attachment: {label}" } }
        }
        PartView::Tool {
            name,
            state,
            args,
            result,
            error,
        } => rsx! {
            details { class: "message-tool", open: error.is_some(),
                summary { "Tool {name} · {state}" }
                if let Some(error) = error {
                    p { class: "error", "{error}" }
                }
                if let Some(args) = &args {
                    pre { class: "tool-args", "{args}" }
                }
                if let Some(result) = &result {
                    pre { class: "tool-result", "{result}" }
                }
            }
        },
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SignalRow {
    Hidden,
    Shown(String),
}

fn signal_row(message: &Message) -> Option<SignalRow> {
    if message.role != "signal" {
        return None;
    }
    let signal = &message.content.metadata["signal"];
    let tag = signal["tagName"].as_str();
    let attribute = signal["attributes"]["type"].as_str();
    let reminder = || {
        let file = signal["attributes"]["path"]
            .as_str()
            .filter(|_| attribute == Some("dynamic-agents-md"));
        SignalRow::Shown(file.map_or_else(
            || "System reminder".to_owned(),
            |path| format!("Project instructions · {path}"),
        ))
    };
    match (signal["type"].as_str()?, tag) {
        _ if attribute == Some("temporal-gap") => Some(SignalRow::Hidden),
        ("state", _) => {
            let state = &signal["metadata"]["state"];
            let id = or_label(state["id"].as_str().or(tag), "state");
            if matches!(id, "tasks" | "goal") {
                return Some(SignalRow::Hidden);
            }
            let mode = if state["mode"] == "delta" {
                "delta"
            } else {
                "snapshot"
            };
            Some(SignalRow::Shown(format!("{} · {mode}", sentence_case(id))))
        }
        ("system-reminder", _) | ("reactive", Some("system-reminder")) => Some(reminder()),
        ("reactive", Some("github-subscribe-pr" | "github-unsubscribe-pr")) => {
            Some(SignalRow::Hidden)
        }
        ("reactive", Some("factory-session-owner")) => None,
        ("reactive", tag) => Some(SignalRow::Shown(sentence_case(or_label(tag, "signal")))),
        _ => None,
    }
}

fn sentence_case(id: &str) -> String {
    let words = id.replace(['-', '_'], " ");
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

fn message_element(message: &Message) -> Option<Element> {
    let signal = signal_row(message);
    if signal == Some(SignalRow::Hidden) {
        return None;
    }
    let parts: Vec<Element> = message
        .content
        .parts
        .iter()
        .filter_map(part_view)
        .map(part_element)
        .collect();
    if parts.is_empty() {
        return None;
    }
    if let Some(SignalRow::Shown(label)) = signal {
        return Some(rsx! {
            article { key: "{message.id}", class: "message message-signal",
                details { class: "message-reasoning", aria_label: "Signal: {label}",
                    summary { "{label}" }
                    {parts.into_iter()}
                }
            }
        });
    }
    Some(rsx! {
        article { key: "{message.id}", class: "message message-{message.role}",
            header { span { class: "message-role", "{role_label(message)}" } }
            {parts.into_iter()}
        }
    })
}

struct Feed {
    messages: Vec<Message>,
    pages: u32,
    next_page: Option<u32>,
    pending_pages: Option<u32>,
    older_error: Option<String>,
}

impl Feed {
    fn snapshot(response: MessagesResponse, pages: u32) -> Self {
        Self {
            messages: response.messages.into_iter().rev().collect(),
            pages,
            next_page: (response.has_more == Some(true)).then_some(pages),
            pending_pages: None,
            older_error: None,
        }
    }

    fn begin_refresh(&mut self, older: bool) -> Option<u32> {
        let pages = if older {
            if self.pending_pages.is_some() {
                return None;
            }
            self.next_page?.checked_add(1)?
        } else {
            self.pending_pages.unwrap_or(self.pages)
        };
        self.pending_pages = Some(pages);
        self.older_error = None;
        Some(pages)
    }
}

fn show_turn_failure(failure: Option<&approvals::TurnFailure>, feed: Option<&Feed>) -> bool {
    match failure {
        None => false,
        Some(approvals::TurnFailure::Unsaved) => true,
        Some(approvals::TurnFailure::Saved(id)) => !feed.is_some_and(|feed| {
            feed.messages.iter().any(|message| {
                message.id == *id
                    && message.role == "assistant"
                    && message
                        .content
                        .parts
                        .iter()
                        .any(|part| matches!(part, Part::Error { .. }))
            })
        }),
    }
}

fn transcript_body(feed: &Feed, on_older: EventHandler<()>, has_live_message: bool) -> Element {
    let messages: Vec<Element> = feed.messages.iter().filter_map(message_element).collect();
    let label = if feed.pending_pages.is_some_and(|pages| pages > feed.pages) {
        "Loading older messages…"
    } else {
        "Load older messages"
    };
    if messages.is_empty() && feed.next_page.is_none() {
        rsx! {
            if !has_live_message {
                p { class: "muted", "No messages in this thread yet." }
            }
        }
    } else {
        rsx! {
            if feed.next_page.is_some() {
                button {
                    r#type: "button",
                    class: "load-older",
                    disabled: feed.pending_pages.is_some(),
                    onclick: move |_| on_older.call(()),
                    "{label}"
                }
            } else {
                p { class: "thread-start", "No older messages." }
            }
            if let Some(message) = &feed.older_error {
                ErrorNotice { message: message.clone() }
            }
            section { class: "transcript", {messages.into_iter()} }
        }
    }
}

fn session_row(project_id: &str, row: &SessionRow) -> Element {
    let title = row_title(row);
    let status = or_label(row.status.as_deref(), "unknown");
    let label = match row_route(project_id, row) {
        Some(route) => rsx! { Link { to: route, "{title}" } },
        None => rsx! { span { "{title}" } },
    };
    rsx! {
        li { key: "{row.session.session_id}", class: "session-row", "data-status": "{status}",
            {label}
            span { class: "session-status", "{status}" }
            if row.pinned {
                span { class: "session-pinned", "Pinned" }
            }
            if let Some(branch) = row.session.branch.as_deref().and_then(non_blank) {
                span { class: "session-branch", "{branch}" }
            }
            if let Some(name) = owner_name(row) {
                span { class: "session-owner", "{name}" }
            }
            if let Some(phase) = row.phase_label.as_deref().and_then(non_blank) {
                span { class: "session-phase", "{phase}" }
            }
            if let Some(number) = row.pull_request.as_ref().and_then(|pr| pr.number) {
                span { class: "session-pr", "PR #{number}" }
            }
            if let Some(updated) = row.updated_at.as_deref().and_then(non_blank) {
                time { class: "session-updated", datetime: "{updated}", title: "{updated}",
                    {crate::dates::updated_time(updated, &js_sys::Date::new_0())}
                }
            }
        }
    }
}

fn group_element(project_id: &str, group: &RowGroup) -> Element {
    let rows: Vec<Element> = group
        .rows
        .iter()
        .map(|row| session_row(project_id, row))
        .collect();
    let heading = group.key.as_deref().and_then(non_blank);
    rsx! {
        section { class: "session-group",
            if let Some(heading) = heading {
                h3 { "{heading}" }
            }
            ul { class: "session-rows", {rows.into_iter()} }
        }
    }
}

fn sidebar_body(project_id: &str, response: &RowsResponse, query: SessionQuery) -> Element {
    let groups: Vec<Element> = response
        .groups
        .iter()
        .filter(|group| !group.rows.is_empty())
        .map(|group| group_element(project_id, group))
        .collect();
    if !groups.is_empty() {
        rsx! { div { class: "session-groups", {groups.into_iter()} } }
    } else if query == SessionQuery::default() {
        rsx! { p { class: "muted", "No sessions yet." } }
    } else {
        rsx! { p { class: "muted", "No sessions match these filters." } }
    }
}

async fn load_page(
    session_id: &str,
    thread_id: &str,
    pages: u32,
) -> Result<MessagesResponse, ApiError> {
    let per_page = u64::from(TRANSCRIPT_PAGE_SIZE) * u64::from(pages);
    api::get::<MessagesResponse>(&messages_url(session_id, thread_id, 0, per_page)).await
}

fn covers_loaded_history(snapshot: &MessagesResponse, loaded: &[Message]) -> bool {
    if snapshot.has_more != Some(true) || loaded.is_empty() {
        return true;
    }
    let fresh: HashSet<_> = snapshot
        .messages
        .iter()
        .map(|message| message.id.as_str())
        .collect();
    loaded
        .iter()
        .all(|message| fresh.contains(message.id.as_str()))
}

fn reconcile_live(live: &mut Vec<approvals::LiveMessage>, saved: &MessagesResponse) {
    live.retain(|message| {
        !message.settled && !saved.messages.iter().any(|row| row.id == message.id)
    });
}

fn refresh_transcript(
    mut feed: Signal<Option<Result<Feed, String>>>,
    mut live: Signal<Vec<approvals::LiveMessage>>,
    mut generation: Signal<u64>,
    session_id: String,
    thread_id: String,
    older: bool,
) {
    let pages = {
        let mut state = feed.write();
        match state.as_mut() {
            Some(Ok(current)) => current.begin_refresh(older),
            _ => (!older).then_some(1),
        }
    };
    let Some(mut pages) = pages else { return };
    let token = (*generation.peek()).wrapping_add(1);
    generation.set(token);
    spawn(async move {
        let max = pages.saturating_add(MAX_EXTRA_REFRESH_PAGES);
        let result = loop {
            let result = load_page(&session_id, &thread_id, pages).await;
            if *generation.peek() != token {
                return;
            }
            match result {
                Ok(snapshot)
                    if feed.peek().as_ref().is_some_and(|state| {
                        state.as_ref().is_ok_and(|current| {
                            !covers_loaded_history(&snapshot, &current.messages)
                        })
                    }) =>
                {
                    if pages == max {
                        if let Some(Ok(current)) = feed.write().as_mut() {
                            current.pending_pages = None;
                            current.older_error = Some("Could not refresh the loaded history. Reload the page to show the newest messages.".to_owned());
                        }
                        return;
                    }
                    pages = pages.saturating_add((pages / 2).max(1)).min(max);
                }
                result => break result,
            }
        };
        let mut state = feed.write();
        match result {
            Ok(snapshot) => {
                if !live.peek().is_empty() {
                    reconcile_live(&mut live.write(), &snapshot);
                }
                *state = Some(Ok(Feed::snapshot(snapshot, pages)));
            }
            Err(error) => {
                if !matches!(
                    &error,
                    ApiError::Http {
                        status: 401 | 403 | 404,
                        ..
                    }
                ) && let Some(Ok(current)) = state.as_mut()
                {
                    current.pending_pages = None;
                    current.older_error = Some(error.to_string());
                } else {
                    *state = Some(Err(error.to_string()));
                }
            }
        }
    });
}

#[component]
pub(super) fn SessionSidebar(project_id: String) -> Element {
    let revision = use_context::<crate::feed::ProjectFeed>().revision;
    let filters = use_signal(SessionQuery::default);
    let query = filters();
    let request = SessionRequest {
        project_id: project_id.clone(),
        query,
    };
    let mut rows = use_resource(use_reactive!(|project_id, query| async move {
        let result = api::get::<RowsResponse>(&session_rows_url(&project_id, query)).await;
        LoadedRows {
            request: SessionRequest { project_id, query },
            result,
        }
    }));
    use_effect(move || {
        if revision() != 0 {
            rows.restart();
        }
    });
    let state = rows.read();
    let body = match &*state {
        Some(LoadedRows {
            request: loaded,
            result,
        }) if *loaded == request => match result {
            Ok(response) => sidebar_body(&project_id, response, query),
            Err(error) => rsx! { ErrorNotice { message: error.to_string() } },
        },
        _ => rsx! { p { role: "status", "Loading sessions…" } },
    };
    rsx! {
        aside { class: "session-sidebar",
            h2 { class: "visually-hidden", "Sessions" }
            details { class: "session-filter-disclosure",
                summary { "Filters" }
                {filter_controls(filters)}
            }
            {body}
        }
    }
}

#[component]
pub(super) fn SessionPage(
    project_id: String,
    workspace_id: Option<String>,
    session_id_override: Option<String>,
    thread_id: String,
) -> Element {
    let feed = use_signal(|| None::<Result<Feed, String>>);
    let generation = use_signal(|| 0_u64);
    let mut revision = use_signal(|| 0_u64);
    let mut turn_failure = use_signal(|| None::<approvals::TurnFailure>);
    let live = use_signal(Vec::<approvals::LiveMessage>::new);
    let running = use_signal(|| false);
    let mut threads_revision = use_signal(|| 0_u64);
    let mut retry = use_signal(|| 0_u64);

    use_effect(use_reactive!(|workspace_id,
                              session_id_override,
                              thread_id| {
        revision.read();
        retry.read();
        let session_id = transcript_session(
            workspace_id.as_deref(),
            session_id_override.as_deref(),
            &thread_id,
        )
        .to_owned();
        refresh_transcript(feed, live, generation, session_id, thread_id, false);
    }));

    let session_id = transcript_session(
        workspace_id.as_deref(),
        session_id_override.as_deref(),
        &thread_id,
    )
    .to_owned();
    let controller = session_id.clone();
    let mut models = model_picker::use_session_models(&controller, &thread_id);
    let older_thread = thread_id.clone();
    let on_older = EventHandler::new(move |()| {
        refresh_transcript(
            feed,
            live,
            generation,
            session_id.clone(),
            older_thread.clone(),
            true,
        );
    });
    let state = feed.read();
    let failure = turn_failure.read();
    let show_failure = show_turn_failure(
        failure.as_ref(),
        state.as_ref().and_then(|result| result.as_ref().ok()),
    );
    let body = match &*state {
        None => rsx! { p { role: "status", "Loading transcript…" } },
        Some(Err(error)) => rsx! {
            ErrorNotice { message: error.clone() }
            button { r#type: "button", onclick: move |_| retry += 1, "Retry loading transcript" }
        },
        Some(Ok(current)) => transcript_body(
            current,
            on_older,
            live.read().iter().any(|message| !message.text.is_empty()),
        ),
    };
    let share_url = match (
        workspace_id.as_deref(),
        session_id_override.as_deref().and_then(non_blank),
    ) {
        (Some(workspace_id), Some(session_id)) => format!(
            "/factories/{project_id}/workspaces/{workspace_id}/threads/{thread_id}?sessionId={}",
            api::encode(session_id)
        ),
        (Some(workspace_id), None) => {
            format!("/factories/{project_id}/workspaces/{workspace_id}/threads/{thread_id}")
        }
        (None, Some(session_id)) => format!(
            "/factories/{project_id}/user/threads/{thread_id}?sessionId={}",
            api::encode(session_id)
        ),
        (None, None) => format!("/factories/{project_id}/user/threads/{thread_id}"),
    };
    rsx! {
        main { class: "session-page",
            header { class: "session-page-header",
                nav { class: "session-page-nav",
                    Link { to: Route::FactoryHome { project_id: project_id.clone() }, "← Back to factory" }
                    ui::SessionSharingPopover { share_url: share_url.clone() }
                    thread_actions::ThreadActions {
                        project_id: project_id.clone(),
                        session_id: controller.clone(),
                        thread_id: thread_id.clone(),
                        workspace_id: workspace_id.clone(),
                        running: running(),
                        revision: threads_revision(),
                    }
                }
            }
            title::SessionTitle { key: "{controller}", id: controller.clone() }
            div { class: "thread-controls",
                workspace::WakeWorkspace {
                    key: "workspace-{controller}",
                    session_id: controller.clone(),
                    on_started: move |()| {
                        models.restart();
                        threads_revision += 1;
                    },
                }
                model_picker::SessionModelPicker {
                    key: "{controller}-{thread_id}",
                    data: models,
                }
            }
            approvals::ToolApprovals {
                key: "{share_url}",
                session_id: controller.clone(),
                thread_id: thread_id.clone(),
                on_end: move |()| revision += 1,
                on_failure: move |failure| turn_failure.set(failure),
                on_binding: move |()| {
                    models.restart();
                    threads_revision += 1;
                },
                live,
                running,
            }
            if show_failure {
                p { class: "error", role: "alert", "The assistant could not complete the turn." }
            }
            {body}
            for message in live.read().iter().filter(|message| {
                !message.text.is_empty() && !state.as_ref().is_some_and(|result| {
                    result.as_ref().is_ok_and(|feed| feed.messages.iter().any(|row| row.id == message.id))
                })
            }) {
                article {
                    key: "live-{message.id}",
                    class: if message.user { "message message-user" } else { "message message-assistant" },
                    "data-live-message": "true",
                    header { class: "message-header",
                        span { class: "message-role", if message.user { "You" } else { "Assistant" } }
                    }
                    {prose::message(&message.text)}
                }
            }
            if matches!(&*state, Some(Ok(_))) {
                composer::Composer {
                    key: "{share_url}",
                    session_id: controller,
                    thread_id,
                    active: model_picker::can_send(models),
                    on_sent: move |()| revision += 1,
                    running: running(),
                }
            }
        }
    }
}
