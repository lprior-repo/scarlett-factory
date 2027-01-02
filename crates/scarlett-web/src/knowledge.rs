use crate::api::encode;
use dioxus::prelude::*;
use serde::Deserialize;

use crate::{api, shell::ErrorNotice, ui::form_text};

const TREE_LIMIT: &str = "100";
const NOTE_LIMIT: &str = "50";
const SEARCH_LIMIT: &str = "20";
const ACTIVITY_LIMIT: &str = "25";

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Page {
    id: String,
    #[serde(default)]
    is_scope: bool,
    address: Option<String>,
    display_label: Option<String>,
    name: String,
    description: Option<String>,
    body: Option<String>,
    child_count: Option<usize>,
    child_count_capped: Option<bool>,
}

impl Page {
    fn title(&self) -> &str {
        self.display_label.as_deref().unwrap_or(&self.name)
    }

    fn children_label(&self) -> Option<String> {
        match (self.child_count, self.child_count_capped) {
            (Some(0), _) => None,
            (Some(count), Some(true)) => Some(format!("{count}+ children")),
            (Some(1), _) => Some("1 child".into()),
            (Some(count), _) => Some(format!("{count} children")),
            (None, _) => Some("children".into()),
        }
    }

    fn can_browse(&self) -> bool {
        self.child_count != Some(0)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Provenance {
    author: Option<String>,
}

impl Provenance {
    fn author(&self) -> &str {
        self.author.as_deref().unwrap_or("Unknown author")
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Note {
    id: String,
    text: String,
    provenance: Provenance,
    updated_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Pin {
    kind: String,
    depth: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct PageView {
    page: Page,
    ancestors: Vec<Page>,
    notes: Vec<Note>,
    notes_next_cursor: Option<String>,
    pin: Option<Pin>,
    related: Vec<Page>,
    mentioned_by: Vec<Note>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TreeLevel {
    pages: Vec<Page>,
    next_cursor: Option<String>,
    truncated: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Hit {
    Page { page: Page },
    Note { note: Note, page: Page },
}

#[derive(Deserialize)]
struct SearchResponse {
    results: Vec<Hit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ActivityEvent {
    id: String,
    action: String,
    page_id: String,
    provenance: Provenance,
    created_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ActivityResponse {
    events: Vec<ActivityEvent>,
    next_cursor: Option<String>,
}

fn endpoint(project_id: &str, rest: &str, params: &[(&str, &str)]) -> String {
    let mut url = format!(
        "/web/factory/projects/{}/knowledge{rest}",
        encode(project_id)
    );
    for (index, (key, value)) in params.iter().enumerate() {
        url.push(if index == 0 { '?' } else { '&' });
        url.push_str(&format!("{key}={}", encode(value)));
    }
    url
}

async fn load_tree(
    project_id: &str,
    parent: Option<&str>,
    cursor: Option<&str>,
) -> Result<TreeLevel, api::ApiError> {
    let mut params = vec![("limit", TREE_LIMIT)];
    if let Some(parent) = parent {
        params.push(("parentId", parent));
    }
    if let Some(cursor) = cursor {
        params.push(("cursor", cursor));
    }
    api::get(&endpoint(project_id, "/tree", &params)).await
}

async fn load_page(project_id: &str, page_id: &str) -> Result<PageView, api::ApiError> {
    api::get(&endpoint(
        project_id,
        &format!("/pages/{}", encode(page_id)),
        &[("noteLimit", NOTE_LIMIT)],
    ))
    .await
}

async fn load_search(project_id: &str, query: &str) -> Result<Vec<Hit>, api::ApiError> {
    Ok(api::get::<SearchResponse>(&endpoint(
        project_id,
        "/search",
        &[("q", query), ("limit", SEARCH_LIMIT)],
    ))
    .await?
    .results)
}

async fn load_activity(project_id: &str) -> Result<ActivityResponse, api::ApiError> {
    api::get(&endpoint(
        project_id,
        "/activity",
        &[("limit", ACTIVITY_LIMIT)],
    ))
    .await
}

#[component]
pub(crate) fn KnowledgePage(project_id: String) -> Element {
    let selected = use_signal(|| None::<String>);
    rsx! {
        main { class: "knowledge", "data-testid": "factory-knowledge",
            header { class: "knowledge-header",
                h1 { "Knowledge" }
            }
            SearchPane { project_id: project_id.clone(), selected }
            div { class: "knowledge-layout",
                TreePane { key: "{project_id}", project_id: project_id.clone(), selected }
                PagePane { project_id: project_id.clone(), selected }
            }
            ActivityPane { project_id, selected }
        }
    }
}

#[component]
fn SearchPane(project_id: String, mut selected: Signal<Option<String>>) -> Element {
    let mut submitted = use_signal(String::new);
    let results = use_resource(use_reactive!(|project_id| {
        let query = submitted();
        async move {
            if query.is_empty() {
                Ok(Vec::new())
            } else {
                load_search(&project_id, &query).await
            }
        }
    }));
    rsx! {
        section { class: "knowledge-search",
            form {
                onsubmit: move |event: FormEvent| {
                    event.prevent_default();
                    let query = form_text(&event, "query").unwrap_or_default();
                    submitted.set(query.trim().to_string());
                },
                label { r#for: "knowledge-search", "Search knowledge" }
                input { id: "knowledge-search", name: "query", r#type: "search", maxlength: 128 }
                button { r#type: "submit", "Search" }
            }
            match &*results.read() {
                None => rsx! { p { role: "status", "Searching…" } },
                Some(Err(error)) => crate::ui::problem_notice(error),
                Some(Ok(hits)) if hits.is_empty() && submitted().is_empty() => rsx! {},
                Some(Ok(hits)) if hits.is_empty() => rsx! { p { class: "muted", "No matches." } },
                Some(Ok(hits)) => rsx! {
                    ul { class: "knowledge-hits",
                        for hit in hits.iter() {
                            li { key: "{hit_key(hit)}",
                                match hit {
                                    Hit::Page { page } => {
                                        let id = page.id.clone();
                                        rsx! {
                                            span { "{page.title()}" }
                                            button { r#type: "button", onclick: move |_| selected.set(Some(id.clone())), "Open" }
                                        }
                                    }
                                    Hit::Note { note, page } => {
                                        let id = page.id.clone();
                                        rsx! {
                                            span { class: "muted", "Note on {page.title()}: " }
                                            span { "{note.text}" }
                                            button { r#type: "button", onclick: move |_| selected.set(Some(id.clone())), "Open" }
                                        }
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

fn hit_key(hit: &Hit) -> String {
    match hit {
        Hit::Page { page } => format!("page:{}", page.id),
        Hit::Note { note, .. } => format!("note:{}", note.id),
    }
}

fn parent_id(path: &[Page]) -> Option<String> {
    path.last().map(|page| page.id.clone())
}

#[component]
fn TreePane(project_id: String, selected: Signal<Option<String>>) -> Element {
    let mut path = use_signal(Vec::<Page>::new);
    let mut more = use_signal(TreeMore::default);
    let generation = use_memo(move || more.read().generation);
    let level = use_resource(use_reactive!(|project_id| {
        let parent = parent_id(&path.read());
        let generation = generation();
        async move {
            (
                generation,
                load_tree(&project_id, parent.as_deref(), None).await,
            )
        }
    }));
    let browse = move |page: Page| {
        path.write().push(page);
        more.write().reset();
    };

    let depth = path.read().len();
    let extra = more.read().clone();
    let trail = path.read().clone();
    let body = match &*level.read() {
        Some((loaded_for, Err(error))) if *loaded_for == extra.generation => {
            crate::ui::problem_notice(error)
        }
        Some((loaded_for, Ok(first))) if *loaded_for == extra.generation => {
            let loaded_for = *loaded_for;
            let initial_cursor = first.next_cursor.clone();
            let parent = parent_id(&trail);
            let next = extra
                .next_cursor(first.next_cursor.as_deref())
                .map(str::to_owned);
            let project_id = project_id.clone();
            rsx! {
                if first.pages.is_empty() && extra.pages.is_empty() { p { class: "muted", "No pages at this level." } }
                if first.truncated { p { class: "warning", "Some child scopes could not be fully counted." } }
                ul { class: "knowledge-tree",
                    for page in first.pages.iter().chain(extra.pages.iter()) {
                        TreeRow { key: "{page.id}", page: page.clone(), on_browse: EventHandler::new(browse), selected }
                    }
                }
                if let Some(error) = &extra.error { ErrorNotice { message: error.clone() } }
                if let Some(cursor) = next {
                    button { r#type: "button", disabled: extra.pending.is_some(),
                        onclick: move |_| {
                            let Some(ticket) = more.write().begin(loaded_for, initial_cursor.as_deref(), &cursor) else { return; };
                            let project_id = project_id.clone();
                            let parent = parent.clone();
                            let cursor = cursor.clone();
                            spawn(async move {
                                let result = load_tree(&project_id, parent.as_deref(), Some(&cursor))
                                    .await.map_err(|error| error.to_string());
                                more.write().complete(ticket, result);
                            });
                        },
                        "Load more"
                    }
                }
            }
        }
        _ => rsx! { p { role: "status", "Loading knowledge tree…" } },
    };

    rsx! {
        nav { class: "knowledge-browse", aria_label: "Knowledge pages",
            div { class: "knowledge-breadcrumb",
                button { r#type: "button", disabled: depth == 0,
                    aria_current: if depth == 0 { "location" } else { "false" },
                    onclick: move |_| { path.write().clear(); more.write().reset(); },
                    "Root"
                }
                for (index, page) in trail.iter().enumerate() {
                    button { key: "{page.id}", r#type: "button", disabled: index + 1 == depth,
                        aria_current: if index + 1 == depth { "location" } else { "false" },
                        onclick: move |_| { path.write().truncate(index + 1); more.write().reset(); },
                        "{page.title()}"
                    }
                }
                if depth > 0 {
                    button { r#type: "button",
                        onclick: move |_| { path.write().pop(); more.write().reset(); },
                        "Up"
                    }
                }
                button { r#type: "button", onclick: move |_| more.write().reset(), "Refresh" }
            }
            {body}
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct TreeMore {
    pages: Vec<Page>,
    cursor: TreeCursor,
    error: Option<String>,
    generation: u64,
    last_ticket: u64,
    pending: Option<TreeTicket>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TreeTicket {
    generation: u64,
    serial: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
enum TreeCursor {
    #[default]
    Initial,
    Next(String),
    Exhausted,
}

impl TreeMore {
    fn reset(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    fn begin(
        &mut self,
        generation: u64,
        initial: Option<&str>,
        cursor: &str,
    ) -> Option<TreeTicket> {
        if generation != self.generation
            || self.pending.is_some()
            || self.next_cursor(initial) != Some(cursor)
        {
            return None;
        }
        self.last_ticket = self.last_ticket.wrapping_add(1);
        let ticket = TreeTicket {
            generation,
            serial: self.last_ticket,
        };
        self.pending = Some(ticket);
        self.error = None;
        Some(ticket)
    }

    fn complete(&mut self, ticket: TreeTicket, result: Result<TreeLevel, String>) {
        if self.pending != Some(ticket) {
            return;
        }
        self.pending = None;
        match result {
            Ok(level) => self.extend(level),
            Err(error) => self.error = Some(error),
        }
    }

    fn next_cursor<'a>(&'a self, initial: Option<&'a str>) -> Option<&'a str> {
        match &self.cursor {
            TreeCursor::Initial => initial,
            TreeCursor::Next(cursor) => Some(cursor),
            TreeCursor::Exhausted => None,
        }
    }

    fn extend(&mut self, level: TreeLevel) {
        self.pages.extend(level.pages);
        self.cursor = level
            .next_cursor
            .map_or(TreeCursor::Exhausted, TreeCursor::Next);
        self.error = None;
    }
}

#[cfg(test)]
mod tree_pagination_tests {
    use super::{Page, TreeLevel, TreeMore};

    fn level(next_cursor: Option<&str>) -> TreeLevel {
        TreeLevel {
            pages: vec![Page {
                id: "child".into(),
                is_scope: false,
                address: None,
                display_label: None,
                name: "Child".into(),
                description: None,
                body: None,
                child_count: None,
                child_count_capped: None,
            }],
            next_cursor: next_cursor.map(str::to_owned),
            truncated: false,
        }
    }

    #[test]
    fn refresh_clears_exhaustion_and_invalidates_stale_first_page() {
        let mut more = TreeMore::default();
        let old = more.begin(0, Some("old"), "old").unwrap();
        more.complete(old, Ok(level(None)));
        assert_eq!(more.next_cursor(Some("old")), None);
        assert_eq!(more.pages.len(), 1);
        assert_eq!(more.pages[0].id, "child");

        more.reset();
        assert!(more.pages.is_empty());
        assert_eq!(more.next_cursor(Some("fresh")), Some("fresh"));
        assert!(more.begin(0, Some("old"), "old").is_none());
        assert!(more.begin(1, Some("fresh"), "fresh").is_some());
    }

    #[test]
    fn overlapping_clicks_and_stale_json_do_not_replace_current_request() {
        let mut more = TreeMore::default();
        let old = more.begin(0, Some("same"), "same").unwrap();
        assert!(more.begin(0, Some("same"), "same").is_none());
        more.reset();
        assert!(more.pages.is_empty());
        let current = more.begin(1, Some("same"), "same").unwrap();
        more.complete(old, Ok(level(Some("stale"))));
        more.complete(old, Err("old error".into()));
        assert_eq!(more.pending, Some(current));
        assert_eq!(more.error, None);
        more.complete(current, Err("current error".into()));
        assert_eq!(more.pending, None);
        assert_eq!(more.error.as_deref(), Some("current error"));
        let retry = more.begin(1, Some("same"), "same").unwrap();
        more.complete(current, Err("previous ticket".into()));
        assert_eq!(more.pending, Some(retry));
        assert_eq!(more.error, None);
        more.complete(retry, Ok(level(Some("new"))));
        assert_eq!(more.next_cursor(Some("same")), Some("new"));
        assert_eq!(more.pages.len(), 1);
        assert!(more.begin(1, Some("same"), "same").is_none());
    }

    #[test]
    fn terminal_page_does_not_reuse_first_cursor() {
        let mut more = TreeMore::default();
        let initial = Some("page-2");
        assert_eq!(more.next_cursor(initial), initial);
        more.extend(TreeLevel {
            pages: Vec::new(),
            next_cursor: Some("page-3".into()),
            truncated: false,
        });
        assert_eq!(more.next_cursor(initial), Some("page-3"));
        more.extend(TreeLevel {
            pages: Vec::new(),
            next_cursor: None,
            truncated: false,
        });
        assert_eq!(more.next_cursor(initial), None);
        assert_eq!(TreeMore::default().next_cursor(initial), initial);
    }
}

#[component]
fn TreeRow(
    page: Page,
    on_browse: EventHandler<Page>,
    mut selected: Signal<Option<String>>,
) -> Element {
    let open_id = page.id.clone();
    let browse = page.clone();
    let open_label = format!("Open {}", page.title());
    let browse_label = format!("Browse {}", page.title());
    let kind = if page.is_scope { "Scope" } else { "Page" };
    rsx! {
        li { class: "knowledge-row",
            span { class: "knowledge-kind", "{kind}" }
            span { class: "knowledge-title", "{page.title()}" }
            if let Some(children) = page.children_label() {
                span { class: "muted", "{children}" }
            }
            button { r#type: "button", aria_label: "{open_label}", onclick: move |_| selected.set(Some(open_id.clone())), "Open" }
            if page.can_browse() {
                button { r#type: "button", aria_label: "{browse_label}", onclick: move |_| on_browse.call(browse.clone()), "Browse" }
            }
        }
    }
}

#[component]
fn PagePane(project_id: String, selected: Signal<Option<String>>) -> Element {
    let view = use_resource(use_reactive!(|project_id| {
        let id = selected();
        async move {
            match id {
                Some(id) => load_page(&project_id, &id).await.map(Some),
                None => Ok(None),
            }
        }
    }));
    let guard = view.read();
    rsx! {
        section { class: "knowledge-page",
            match &*guard {
                None => rsx! { p { role: "status", "Loading page…" } },
                Some(Err(error)) => crate::ui::problem_notice(error),
                Some(Ok(None)) => rsx! { p { class: "muted", "Select a page to read it." } },
                Some(Ok(Some(view))) => rsx! { PageDetail { view: view.clone(), selected } },
            }
        }
    }
}

#[component]
fn PageDetail(view: PageView, mut selected: Signal<Option<String>>) -> Element {
    let page = &view.page;
    rsx! {
        article {
            nav { class: "knowledge-ancestors", aria_label: "Ancestors",
                for ancestor in view.ancestors.iter() {
                    button { key: "{ancestor.id}", r#type: "button",
                        onclick: { let id = ancestor.id.clone(); move |_| selected.set(Some(id.clone())) },
                        "{ancestor.title()}"
                    }
                }
            }
            h2 { "{page.title()}" }
            if let Some(address) = &page.address { p { class: "muted", code { "{address}" } } }
            if let Some(description) = &page.description { p { class: "knowledge-description", "{description}" } }
            if let Some(pin) = &view.pin {
                p { class: "muted",
                    "Pinned as {pin.kind}"
                    if let Some(depth) = pin.depth { " (depth {depth})" }
                }
            }
            if let Some(body) = &page.body {
                pre { class: "knowledge-body", "{body}" }
            }
            section { class: "knowledge-notes",
                h3 { "Notes" }
                if view.notes.is_empty() { p { class: "muted", "No notes." } }
                for note in view.notes.iter() {
                    div { key: "{note.id}", class: "knowledge-note",
                        p { "{note.text}" }
                        p { class: "muted", "{note.provenance.author()} · {note.updated_at}" }
                    }
                }
                if view.notes_next_cursor.is_some() {
                    p { class: "warning", "Older notes are not shown." }
                }
            }
            if !view.related.is_empty() {
                section { class: "knowledge-related",
                    h3 { "Related pages" }
                    ul {
                        for related in view.related.iter() {
                            li { key: "{related.id}",
                                button { r#type: "button",
                                    onclick: { let id = related.id.clone(); move |_| selected.set(Some(id.clone())) },
                                    "{related.title()}"
                                }
                            }
                        }
                    }
                }
            }
            if !view.mentioned_by.is_empty() {
                p { class: "muted", "Mentioned by {view.mentioned_by.len()} note(s) on other pages." }
            }
        }
    }
}

#[component]
fn ActivityPane(project_id: String, mut selected: Signal<Option<String>>) -> Element {
    let mut refresh = use_signal(|| 0u64);
    let activity = use_resource(use_reactive!(|project_id| {
        let _ = refresh();
        async move { load_activity(&project_id).await }
    }));
    rsx! {
        section { class: "knowledge-activity",
            header {
                h2 { "Activity" }
                button { r#type: "button", onclick: move |_| refresh += 1, "Refresh" }
            }
            match &*activity.read() {
                None => rsx! { p { role: "status", "Loading activity…" } },
                Some(Err(error)) => crate::ui::problem_notice(error),
                Some(Ok(feed)) => rsx! {
                    if feed.events.is_empty() { p { class: "muted", "No activity yet." } }
                    ul {
                        for event in feed.events.iter() {
                            li { key: "{event.id}",
                                span { "{event.action}" }
                                span { class: "muted", " · {event.provenance.author()} · {event.created_at}" }
                                button { r#type: "button",
                                    onclick: { let id = event.page_id.clone(); move |_| selected.set(Some(id.clone())) },
                                    "Open page"
                                }
                            }
                        }
                    }
                    if feed.next_cursor.is_some() { p { class: "warning", "Older activity is not shown." } }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Page;

    fn page_with_children(count: Option<usize>, capped: Option<bool>) -> Page {
        Page {
            id: String::new(),
            is_scope: false,
            address: None,
            display_label: None,
            name: String::new(),
            description: None,
            body: None,
            child_count: count,
            child_count_capped: capped,
        }
    }

    #[test]
    fn exact_one_without_capped_flag_is_singular() {
        assert_eq!(
            page_with_children(Some(1), None)
                .children_label()
                .as_deref(),
            Some("1 child")
        );
    }

    #[test]
    fn exact_one_with_false_capped_flag_is_singular() {
        assert_eq!(
            page_with_children(Some(1), Some(false))
                .children_label()
                .as_deref(),
            Some("1 child")
        );
    }

    #[test]
    fn other_child_count_labels_preserve_existing_semantics() {
        for capped in [None, Some(false), Some(true)] {
            assert_eq!(page_with_children(Some(0), capped).children_label(), None);
            assert_eq!(
                page_with_children(None, capped).children_label().as_deref(),
                Some("children")
            );
        }
        assert_eq!(
            page_with_children(Some(1), Some(true))
                .children_label()
                .as_deref(),
            Some("1+ children")
        );
        for count in [2, usize::MAX] {
            let exact = format!("{count} children");
            let lower = format!("{count}+ children");
            for capped in [None, Some(false)] {
                assert_eq!(
                    page_with_children(Some(count), capped).children_label(),
                    Some(exact.clone())
                );
            }
            assert_eq!(
                page_with_children(Some(count), Some(true)).children_label(),
                Some(lower)
            );
        }
    }
}
