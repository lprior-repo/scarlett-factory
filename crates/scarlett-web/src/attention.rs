use crate::api::{PROJECTS, encode};
use dioxus::prelude::*;
use gloo_net::http::Request;
use serde::{Deserialize, de::DeserializeOwned, de::IgnoredAny};
use std::collections::BTreeMap;

use crate::{
    api::{self, ApiError},
    feed,
    routes::Route,
    routes::board_route,
    shell::ErrorNotice,
};

const UNCURRENT: &str = "This attention item changed. Refresh the inbox and try again.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum View {
    #[default]
    Open,
    Unread,
    Archived,
}

impl View {
    fn wire(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Unread => "unread",
            Self::Archived => "archived",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "open" => Some(Self::Open),
            "unread" => Some(Self::Unread),
            "archived" => Some(Self::Archived),
            _ => None,
        }
    }

    fn empty_message(self) -> &'static str {
        match self {
            Self::Open => "Nothing needs attention.",
            Self::Unread => "Nothing unread.",
            Self::Archived => "Nothing archived.",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    AutomationFailed,
    AutomationProposed,
    AgentWaiting,
}

impl Kind {
    const ALL: [Self; 3] = [
        Self::AutomationFailed,
        Self::AutomationProposed,
        Self::AgentWaiting,
    ];

    fn wire(self) -> &'static str {
        match self {
            Self::AutomationFailed => "automation-failed",
            Self::AutomationProposed => "automation-proposed",
            Self::AgentWaiting => "agent-waiting",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::AutomationFailed => "Failed automation",
            Self::AutomationProposed => "Proposed automation",
            Self::AgentWaiting => "Agent waiting",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum Target {
    Rules,
    Thread {
        session_id: String,
        thread_id: Option<String>,
    },
    WorkItem {
        work_item_id: String,
        board: String,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct AttentionItem {
    key: String,
    kind: Kind,
    title: String,
    detail: String,
    occurred_at: String,
    read: bool,
    archived: bool,
    target: Target,
    decision_id: Option<String>,
    session_id: Option<String>,
    occurrence: u64,
    decision_type: Option<String>,
    can_retry: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct KindCounts {
    open: u64,
    unread: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Page {
    items: Vec<AttentionItem>,
    #[serde(default)]
    waiting_runs: Vec<AttentionItem>,
    kinds: BTreeMap<Kind, KindCounts>,
    has_more: bool,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadAll {
    has_more: bool,
    next_cursor: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Query {
    view: View,
    kinds: Vec<Kind>,
    search: String,
}

impl Query {
    fn selected(&self, kind: Kind) -> bool {
        self.kinds.is_empty() || self.kinds.contains(&kind)
    }

    fn toggled(&self, kind: Kind) -> Self {
        let kinds: Vec<Kind> = Kind::ALL
            .into_iter()
            .filter(|candidate| self.selected(*candidate) != (*candidate == kind))
            .collect();
        Self {
            kinds: if kinds.len() == Kind::ALL.len() {
                Vec::new()
            } else {
                kinds
            },
            ..self.clone()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Read,
    Archive,
    Restore,
    Retry,
}

fn inbox_url(project: &str, query: &Query, before: Option<&str>) -> String {
    let mut url = format!(
        "{PROJECTS}/{}/attention?view={}",
        encode(project),
        query.view.wire()
    );
    for kind in &query.kinds {
        url.push_str("&kind=");
        url.push_str(kind.wire());
    }
    if !query.search.is_empty() {
        url.push_str("&search=");
        url.push_str(&encode(&query.search).to_string());
    }
    if let Some(cursor) = before {
        url.push_str("&before=");
        url.push_str(&encode(cursor).to_string());
    }
    url
}

async fn post<T: DeserializeOwned>(url: &str) -> Result<T, ApiError> {
    let response = Request::post(url)
        .header("accept", "application/json")
        .send()
        .await?;
    if response.ok() {
        return Ok(response.json().await?);
    }
    let status = response.status();
    let message = response
        .json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|body| {
            body.get("message")
                .or_else(|| body.get("error"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });
    Err(ApiError::Http { status, message })
}

fn describe(error: ApiError) -> String {
    match error {
        ApiError::Http { status: 409, .. } => UNCURRENT.to_owned(),
        other => other.to_string(),
    }
}

fn receipt_url(project: &str, item: &AttentionItem, verb: &str) -> Option<String> {
    let source = match item.kind {
        Kind::AgentWaiting => item.session_id.as_deref()?,
        Kind::AutomationFailed | Kind::AutomationProposed => item.decision_id.as_deref()?,
    };
    Some(format!(
        "{PROJECTS}/{}/attention/{}/{}/{}/{verb}",
        encode(project),
        item.kind.wire(),
        encode(source),
        item.occurrence
    ))
}

async fn perform(project: &str, item: &AttentionItem, action: Action) -> Result<(), String> {
    let url = match action {
        Action::Retry => {
            let decision = item
                .decision_id
                .as_deref()
                .ok_or_else(|| "This item can't be retried here.".to_owned())?;
            Some(format!(
                "{PROJECTS}/{}/decisions/{}/retry",
                encode(project),
                encode(decision)
            ))
        }
        Action::Read => receipt_url(project, item, "read"),
        Action::Archive => receipt_url(project, item, "archive"),
        Action::Restore => receipt_url(project, item, "restore"),
    }
    .ok_or_else(|| "This item can't be updated here.".to_owned())?;
    post::<IgnoredAny>(&url).await.map(drop).map_err(describe)
}

async fn read_all(project: &str) -> Result<(), String> {
    let base = format!("{PROJECTS}/{}/attention/read-all", encode(project));
    const MAX_READ_ALL_PAGES: usize = 200;
    let mut before: Option<String> = None;
    for _ in 0..MAX_READ_ALL_PAGES {
        let url = match &before {
            Some(cursor) => format!("{base}?before={}", encode(cursor)),
            None => base.clone(),
        };
        let page: ReadAll = post(&url).await.map_err(describe)?;
        let Some(next) = page.next_cursor.filter(|_| page.has_more) else {
            return Ok(());
        };
        if before.as_deref() == Some(next.as_str()) {
            return Err("Read-all cursor did not advance.".into());
        }
        before = Some(next);
    }
    Err("Read-all page limit reached. Try again to continue.".into())
}

fn attention_type_filters(
    current: &Query,
    summary: Option<&BTreeMap<Kind, KindCounts>>,
    pending: bool,
    on_toggle: EventHandler<Kind>,
) -> Element {
    rsx! {
        details { class: "attention-filters",
            summary { "Types" }
            fieldset { class: "attention-kinds",
                legend { "Kinds" }
                for kind in Kind::ALL {
                    label { key: "{kind.wire()}",
                        input { r#type: "checkbox", checked: current.selected(kind), disabled: pending,
                            onchange: move |_| on_toggle.call(kind),
                        }
                        " {kind.label()} "
                        span { class: "count", "{summary_count(summary, kind)}" }
                    }
                }
            }
        }
    }
}

#[component]
pub(super) fn AttentionPage(project_id: String) -> Element {
    let mut query = use_signal(Query::default);
    let mut inbox = use_signal(|| None::<Result<Page, String>>);
    let mut generation = use_signal(|| 0u64);
    let mut pending = use_signal(|| false);
    let mut notice = use_signal(|| None::<String>);
    let mut search_draft = use_signal(String::new);

    let feed::ProjectFeed {
        connected,
        revision,
        ..
    } = use_context();
    use_effect(move || {
        revision.read();
        *generation.write() += 1;
    });

    let load_project = project_id.clone();
    use_effect(move || {
        let current = query();
        let tick = generation();
        let project = load_project.clone();
        spawn(async move {
            let result = api::get::<Page>(&inbox_url(&project, &current, None)).await;
            if *generation.peek() == tick {
                inbox.set(Some(result.map_err(describe)));
            }
        });
    });

    let mut apply = move |next: Query| {
        query.set(next);
        inbox.set(None);
        notice.set(None);
        *generation.write() += 1;
    };

    let more_project = project_id.clone();
    let show_more = move |_| {
        if pending() {
            return;
        }
        let cursor = match &*inbox.peek() {
            Some(Ok(page)) => page.next_cursor.clone(),
            _ => None,
        };
        let Some(cursor) = cursor else { return };
        let project = more_project.clone();
        let current = query.peek().clone();
        let tick = *generation.peek();
        pending.set(true);
        spawn(async move {
            let result = api::get::<Page>(&inbox_url(&project, &current, Some(&cursor))).await;
            if *generation.peek() == tick {
                match result {
                    Ok(next) => {
                        if let Some(Ok(page)) = inbox.write().as_mut() {
                            page.items.extend(next.items);
                            page.kinds = next.kinds;
                            page.has_more = next.has_more;
                            page.next_cursor = next.next_cursor;
                        }
                    }
                    Err(error) => notice.set(Some(describe(error))),
                }
            }
            pending.set(false);
        });
    };

    let action_project = project_id.clone();
    let on_action = EventHandler::new(move |(item, action): (AttentionItem, Action)| {
        if pending() {
            return;
        }
        let project = action_project.clone();
        pending.set(true);
        notice.set(None);
        spawn(async move {
            match perform(&project, &item, action).await {
                Ok(()) => *generation.write() += 1,
                Err(message) => notice.set(Some(message)),
            }
            pending.set(false);
        });
    });

    let all_project = project_id.clone();
    let mark_all = move |_| {
        if pending() {
            return;
        }
        let project = all_project.clone();
        pending.set(true);
        notice.set(None);
        spawn(async move {
            match read_all(&project).await {
                Ok(()) => *generation.write() += 1,
                Err(message) => notice.set(Some(message)),
            }
            pending.set(false);
        });
    };

    let current = query();
    let view = current.view;
    let read_all_disabled = pending() || view == View::Archived;
    let body = match &*inbox.read() {
        Some(Ok(page)) => rsx! {
            if page.items.is_empty() && page.waiting_runs.is_empty() {
                p { class: "muted", "{empty_message(&current)}" }
            }
            ul { class: "attention-list",
                for item in page.waiting_runs.iter().chain(&page.items) {
                    li { key: "{item.key}",
                        AttentionRow {
                            project_id: project_id.clone(),
                            item: item.clone(),
                            pending: pending(),
                            on_action,
                        }
                    }
                }
            }
            if page.has_more {
                button { r#type: "button", disabled: pending(), onclick: show_more, "Show more" }
            }
        },
        Some(Err(message)) => rsx! {
            ErrorNotice { message: message.clone() }
            button {
                r#type: "button",
                onclick: move |_| {
                    inbox.set(None);
                    *generation.write() += 1;
                },
                "Retry loading attention"
            }
        },
        None => rsx! { p { role: "status", "Loading attention…" } },
    };
    let summary = match &*inbox.read() {
        Some(Ok(page)) => Some(page.kinds.clone()),
        _ => None,
    };

    rsx! {
        main { class: "attention", "data-testid": "factory-attention",
            header { class: "attention-header",
                div { h1 { "Needs Attention" } p { "Decisions and blockers waiting for you" } }
                crate::ui::LiveStatus { connected: connected() }
            }
            crate::ui::FilterBar { label: "Attention filters", class: "attention-toolbar",
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    let mut next = query();
                    next.search = search_draft()
                        .trim()
                        .chars()
                        .take(200)
                        .collect::<String>()
                        .to_lowercase();
                    apply(next);
                },
                label { r#for: "attention-view", "View" }
                select { id: "attention-view", value: "{view.wire()}", disabled: pending(),
                    onchange: move |event| {
                        if let Some(view) = View::parse(&event.value()) {
                            let mut next = query();
                            next.view = view;
                            apply(next);
                        }
                    },
                    option { value: "open", "Open" }
                    option { value: "unread", "Unread" }
                    option { value: "archived", "Archived" }
                }
                {attention_type_filters(&current, summary.as_ref(), pending(), EventHandler::new(move |kind| apply(query().toggled(kind))))}
                label { class: "visually-hidden", r#for: "attention-search", "Search attention" }
                input {
                    id: "attention-search",
                    name: "search",
                    r#type: "search",
                    placeholder: "Search inbox",
                    maxlength: 200,
                    disabled: pending(),
                    value: "{search_draft}",
                    oninput: move |event| search_draft.set(event.value()),
                }
                button { r#type: "submit", disabled: pending(), "Search" }
                if !search_draft().is_empty() {
                    button {
                        r#type: "button",
                        disabled: pending(),
                        onclick: move |_| {
                            search_draft.set(String::new());
                            let mut next = query();
                            next.search.clear();
                            apply(next);
                        },
                        "Clear search"
                    }
                }
                button { r#type: "button", disabled: read_all_disabled, onclick: mark_all, "Mark all read" }
            }
            if let Some(message) = notice() {
                ErrorNotice { message }
                button {
                    r#type: "button",
                    onclick: move |_| {
                        notice.set(None);
                        inbox.set(None);
                        *generation.write() += 1;
                    },
                    "Refresh inbox"
                }
            }
            {body}
        }
    }
}

fn empty_message(query: &Query) -> &'static str {
    if !query.search.is_empty() || !query.kinds.is_empty() {
        "No attention items match these filters."
    } else {
        query.view.empty_message()
    }
}

fn summary_count(summary: Option<&BTreeMap<Kind, KindCounts>>, kind: Kind) -> String {
    summary
        .and_then(|kinds| kinds.get(&kind))
        .map_or_else(String::new, |counts| {
            format!("{} open · {} unread", counts.open, counts.unread)
        })
}

#[cfg(test)]
mod tests {
    use super::{Kind, Query};

    #[test]
    fn removing_the_last_kind_filter_restores_all_kinds() {
        let mut query = Query::default();
        query.kinds = vec![Kind::AutomationFailed];

        let query = query.toggled(Kind::AutomationFailed);

        assert!(query.kinds.is_empty());
        assert!(Kind::ALL.into_iter().all(|kind| query.selected(kind)));
    }
}

#[component]
fn AttentionRow(
    project_id: String,
    item: AttentionItem,
    pending: bool,
    on_action: EventHandler<(AttentionItem, Action)>,
) -> Element {
    let unread = !item.read && !item.archived;
    let occurred = crate::dates::decision_time(&item.occurred_at);
    let retryable = item.kind == Kind::AutomationFailed && item.can_retry == Some(true);
    rsx! {
        article { class: "attention-item", "data-kind": "{item.kind.wire()}",
            div { class: "attention-body",
            header {
                span { class: "badge reason", "{item.kind.label()}" }
                if unread { span { class: "badge unread", "Unread" } }
                if item.archived { span { class: "badge muted", "Archived" } }
            }
            h2 { class: "attention-title", "{item.title}" }
            p { class: "muted", "{item.detail}" }
            p { class: "meta",
                time { datetime: "{item.occurred_at}", "{occurred}" }
                if let Some(decision_type) = &item.decision_type { span { " · {decision_type}" } }
            }
            }
            div { class: "attention-controls",
            match &item.target {
                Target::WorkItem { work_item_id, board } => rsx! {
                    Link { class: "attention-open", to: board_route(&project_id, board, Some(work_item_id.clone())), "Open work item" }
                },
                Target::Rules => rsx! {
                    Link {
                        to: Route::RuleDecisions {
                            project_id: project_id.clone(),
                            group: None,
                            fragment: String::new(),
                        },
                        "Review project rules"
                    }
                },
                Target::Thread { session_id, thread_id } => {
                    let thread = thread_id.clone().unwrap_or_else(|| session_id.clone());
                    rsx! {
                        Link {
                            to: Route::WorkspaceSession {
                                project_id: project_id.clone(),
                                workspace_id: session_id.clone(),
                                thread_id: thread,
                                sessionId: None,
                            },
                            "Open thread"
                        }
                    }
                }
            }
            div { class: "actions",
                if item.kind != Kind::AgentWaiting {
                if !item.read && !item.archived {
                    button { r#type: "button", disabled: pending,
                        onclick: {
                            let item = item.clone();
                            move |_| on_action.call((item.clone(), Action::Read))
                        },
                        "Mark read"
                    }
                }
                if item.archived {
                    button { r#type: "button", disabled: pending,
                        onclick: {
                            let item = item.clone();
                            move |_| on_action.call((item.clone(), Action::Restore))
                        },
                        "Restore"
                    }
                } else {
                    button { r#type: "button", disabled: pending,
                        onclick: {
                            let item = item.clone();
                            move |_| on_action.call((item.clone(), Action::Archive))
                        },
                        "Archive"
                    }
                }
                if retryable {
                    button { r#type: "button", disabled: pending,
                        onclick: {
                            let item = item.clone();
                            move |_| on_action.call((item.clone(), Action::Retry))
                        },
                        "Retry"
                    }
                }
                }
            }
            }
        }
    }
}

#[cfg(test)]
mod passive_filter_tests {
    use super::{Kind, KindCounts, Query, attention_type_filters, summary_count};
    use dioxus::core::{DynamicNode, NoOpMutations, TemplateNode};
    use dioxus::prelude::*;
    use std::collections::BTreeMap;

    fn observe(component: fn() -> Element) -> (usize, String) {
        let mut dom = VirtualDom::new(component);
        dom.rebuild(&mut NoOpMutations);
        let root = dom.base_scope().root_node();
        let mut nodes = root
            .template
            .roots
            .iter()
            .rev()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        let mut inputs = 0;
        let mut text = String::new();
        while let Some((vnode, node)) = nodes.pop() {
            match node {
                TemplateNode::Text { text: value } => text.push_str(value),
                TemplateNode::Element { tag, children, .. } => {
                    inputs += usize::from(*tag == "input");
                    nodes.extend(children.iter().rev().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(value) => text.push_str(&value.value),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().rev().flat_map(|child| {
                            child
                                .template
                                .roots
                                .iter()
                                .rev()
                                .map(move |node| (child, node))
                        }))
                    }
                    DynamicNode::Component(component) => {
                        if let Some(scope) = component.mounted_scope(*id, vnode, &dom) {
                            let child = scope.root_node();
                            nodes.extend(
                                child.template.roots.iter().rev().map(|node| (child, node)),
                            );
                        }
                    }
                },
            }
        }
        (inputs, text)
    }

    #[test]
    fn filters_show_all_labels_without_inventing_counts() {
        fn fixture() -> Element {
            attention_type_filters(&Query::default(), None, false, EventHandler::new(|_| {}))
        }
        let (inputs, text) = observe(fixture);
        assert_eq!(inputs, Kind::ALL.len());
        assert_eq!(
            text,
            "TypesKinds Failed automation  Proposed automation  Agent waiting "
        );
    }

    #[test]
    fn filters_display_only_supplied_counts_in_kind_order() {
        fn fixture() -> Element {
            let summary = BTreeMap::from([
                (Kind::AutomationFailed, KindCounts { open: 3, unread: 2 }),
                (Kind::AgentWaiting, KindCounts { open: 0, unread: 0 }),
            ]);
            attention_type_filters(
                &Query::default(),
                Some(&summary),
                true,
                EventHandler::new(|_| {}),
            )
        }
        let (inputs, text) = observe(fixture);
        assert_eq!(inputs, Kind::ALL.len());
        assert_eq!(
            text,
            "TypesKinds Failed automation 3 open · 2 unread Proposed automation  Agent waiting 0 open · 0 unread"
        );
    }

    #[test]
    fn known_zero_remains_distinct_from_unknown_count() {
        let stats = BTreeMap::from([(Kind::AutomationFailed, KindCounts { open: 0, unread: 0 })]);
        assert_eq!(
            summary_count(Some(&stats), Kind::AutomationFailed),
            "0 open · 0 unread"
        );
        assert_eq!(summary_count(Some(&stats), Kind::AgentWaiting), "");
    }
}
