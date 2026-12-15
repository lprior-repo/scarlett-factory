use std::collections::HashSet;

mod approvals;
mod model_picker;
mod title;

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
}

#[derive(Debug, PartialEq)]
enum PartView<'a> {
    Text(&'a str),
    Reasoning(&'a str),
    File {
        name: &'a str,
        mime: Option<&'a str>,
    },
    Tool {
        name: &'a str,
        state: &'a str,
        args: Option<String>,
        result: Option<String>,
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

fn messages_url(session_id: &str, thread_id: &str, page: u32) -> String {
    format!(
        "{}/threads/{}/messages?page={page}&perPage={TRANSCRIPT_PAGE_SIZE}",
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

fn transcript_session<'a>(workspace_id: Option<&'a str>, thread_id: &'a str) -> &'a str {
    match workspace_id {
        Some(workspace_id) => workspace_id,
        None => thread_id,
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
        }),
        Some("user") => Some(Route::UserSession {
            project_id: project_id.to_owned(),
            thread_id: session_id.to_owned(),
        }),
        _ => None,
    }
}

fn role_label(role: &str) -> &str {
    match role {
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
    PartView::Tool {
        name: or_label(invocation.tool_name.as_deref(), "tool"),
        state: or_label(invocation.state.as_deref(), "unknown"),
        args: invocation.args.as_ref().and_then(pretty_json),
        result: invocation.result.as_ref().and_then(pretty_json),
    }
}

fn part_view(part: &Part) -> Option<PartView<'_>> {
    match part {
        Part::Text { text } => non_blank(text).map(PartView::Text),
        Part::Reasoning { reasoning } => non_blank(reasoning).map(PartView::Reasoning),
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
        PartView::Text(text) => rsx! { div { class: "message-text", "{text}" } },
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
        } => rsx! {
            details { class: "message-tool",
                summary { "Tool {name} · {state}" }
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

fn message_element(message: &Message) -> Option<Element> {
    let parts: Vec<Element> = message
        .content
        .parts
        .iter()
        .filter_map(part_view)
        .map(part_element)
        .collect();
    (!parts.is_empty()).then(|| {
        rsx! {
            article { key: "{message.id}", class: "message message-{message.role}",
                header { span { class: "message-role", "{role_label(&message.role)}" } }
                {parts.into_iter()}
            }
        }
    })
}

struct Feed {
    messages: Vec<Message>,
    next_page: Option<u32>,
    loading_older: bool,
    older_error: Option<String>,
}

impl Feed {
    fn first(response: MessagesResponse) -> Self {
        let mut feed = Feed {
            messages: Vec::new(),
            next_page: None,
            loading_older: false,
            older_error: None,
        };
        feed.prepend(response, 0);
        feed
    }

    fn prepend(&mut self, response: MessagesResponse, page: u32) {
        let more = response.has_more == Some(true);
        let mut older: Vec<Message> = {
            let known: HashSet<&str> = self.messages.iter().map(|m| m.id.as_str()).collect();
            response
                .messages
                .into_iter()
                .rev()
                .filter(|m| !known.contains(m.id.as_str()))
                .collect()
        };
        older.append(&mut self.messages);
        self.messages = older;
        self.next_page = more.then_some(page + 1);
    }
}

fn transcript_body(feed: &Feed, on_older: EventHandler<()>) -> Element {
    let messages: Vec<Element> = feed.messages.iter().filter_map(message_element).collect();
    let label = if feed.loading_older {
        "Loading older messages…"
    } else {
        "Load older messages"
    };
    if messages.is_empty() && feed.next_page.is_none() {
        rsx! { p { class: "muted", "No messages in this thread yet." } }
    } else {
        rsx! {
            if feed.next_page.is_some() {
                button {
                    r#type: "button",
                    class: "load-older",
                    disabled: feed.loading_older,
                    onclick: move |_| on_older.call(()),
                    "{label}"
                }
            } else {
                p { class: "muted", "No older messages." }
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
                span { class: "session-updated", "{updated}" }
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
    page: u32,
) -> Result<MessagesResponse, ApiError> {
    api::get::<MessagesResponse>(&messages_url(session_id, thread_id, page)).await
}

fn load_older(
    mut feed: Signal<Option<Result<Feed, String>>>,
    generation: Signal<u64>,
    session_id: String,
    thread_id: String,
) {
    let token = *generation.peek();
    let page = {
        let mut state = feed.write();
        let Some(Ok(current)) = state.as_mut() else {
            return;
        };
        let Some(page) = current.next_page else {
            return;
        };
        if current.loading_older {
            return;
        }
        current.loading_older = true;
        current.older_error = None;
        page
    };
    spawn(async move {
        let result = load_page(&session_id, &thread_id, page).await;
        if *generation.peek() != token {
            return;
        }
        let mut state = feed.write();
        let Some(Ok(current)) = state.as_mut() else {
            return;
        };
        current.loading_older = false;
        match result {
            Ok(response) => current.prepend(response, page),
            Err(error) => current.older_error = Some(error.to_string()),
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
            h2 { "Sessions" }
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
    thread_id: String,
) -> Element {
    let mut feed = use_signal(|| None::<Result<Feed, String>>);
    let mut generation = use_signal(|| 0_u64);
    let mut revision = use_signal(|| 0_u64);

    use_effect(use_reactive!(|workspace_id, thread_id| {
        revision.read();
        let token = (*generation.peek()).wrapping_add(1);
        generation.set(token);
        feed.set(None);
        let session_id = transcript_session(workspace_id.as_deref(), &thread_id).to_owned();
        spawn(async move {
            let result = load_page(&session_id, &thread_id, 0).await;
            if *generation.peek() != token {
                return;
            }
            feed.set(Some(
                result.map(Feed::first).map_err(|error| error.to_string()),
            ));
        });
    }));

    let session_id = transcript_session(workspace_id.as_deref(), &thread_id).to_owned();
    let controller = session_id.clone();
    let older_thread = thread_id.clone();
    let on_older = EventHandler::new(move |()| {
        load_older(feed, generation, session_id.clone(), older_thread.clone());
    });
    let state = feed.read();
    let body = match &*state {
        None => rsx! { p { role: "status", "Loading transcript…" } },
        Some(Err(error)) => rsx! { ErrorNotice { message: error.clone() } },
        Some(Ok(current)) => transcript_body(current, on_older),
    };
    let share_url = match workspace_id.as_deref() {
        Some(workspace_id) => {
            format!("/factories/{project_id}/workspaces/{workspace_id}/threads/{thread_id}")
        }
        None => format!("/factories/{project_id}/user/threads/{thread_id}"),
    };
    rsx! {
        main { class: "session-page",
            header { class: "session-page-header",
                nav { class: "session-page-nav",
                    Link { to: Route::FactoryHome { project_id: project_id.clone() }, "Back to factory" }
                    ui::SessionSharingPopover { share_url: share_url.clone() }
                }
            }
            title::SessionTitle { key: "{controller}", id: controller.clone() }
            model_picker::SessionModelPicker {
                key: "{controller}-{thread_id}",
                controller_id: controller.clone(),
                thread_id: thread_id.clone(),
            }
            approvals::ToolApprovals {
                key: "{share_url}",
                session_id: controller,
                thread_id,
                on_end: move |()| revision += 1,
            }
            {body}
        }
    }
}
