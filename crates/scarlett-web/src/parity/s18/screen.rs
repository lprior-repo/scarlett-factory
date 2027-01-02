use std::rc::Rc;

use dioxus::html::input_data::keyboard_types::Key;
use dioxus::prelude::*;
use futures::channel::oneshot;
use gloo_net::http::Request;
use js_sys::{Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortController, ReadableStreamDefaultReader};

use super::client::{ClientError, HttpKnowledgeClient, execute, push_sse_text, status_error};
use super::controller::{
    Controller, LiveState, TicketedWork, Work, WorkKind, apply_filters, clear_focus,
    ensure_timeline, focus_item, initial_work, link_counts_work, linked_page_work, live_error, live_message,
    more_notes, more_sequence, more_timeline, more_tree, navigation_work, page_work, polling,
    refresh_work, retry_sequence_page, set_search_query, timeline_links_work, toggle_tree,
    valid_datetime_filters,
};
use super::graph::{self, visible_links};
use super::refs::{BodySegment, KnowledgeRefIndex, render_body};
use super::types::*;
use super::url::{ExplorerUrl, ExplorerView};

const POLL_INTERVAL_MS: i32 = 5_000;
const LIVE_POLL_INTERVAL_MS: i32 = 60_000;
const STREAM_RETRY_MS: i32 = 5_000;
const SEARCH_DEBOUNCE_MS: i32 = 350;

fn sleep(milliseconds: i32) -> impl std::future::Future<Output = ()> {
    let (sender, receiver) = oneshot::channel();
    let callback = Closure::once_into_js(move || {
        let _ = sender.send(());
    });
    if let Some(window) = web_sys::window() {
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
            callback.unchecked_ref(),
            milliseconds,
        );
    }
    async move {
        let _ = receiver.await;
    }
}

fn is_visible() -> bool {
    web_sys::window()
        .and_then(|window| window.document())
        .map(|document| document.visibility_state() == web_sys::VisibilityState::Visible)
        .unwrap_or(true)
}

#[derive(Clone, Copy)]
struct Dispatch {
    state: Signal<Controller>,
    client: Signal<Rc<HttpKnowledgeClient>>,
    revision: Signal<u64>,
    search_input: Signal<String>,
    search_generation: Signal<u64>,
    stream_generation: Signal<u64>,
    poll_generation: Signal<u64>,
    visible: Signal<bool>,
}

impl Dispatch {
    fn changed(mut self) {
        { let next = self.revision.peek().wrapping_add(1); self.revision.set(next); }
    }

    fn send_ticketed(self, ticketed: TicketedWork) {
        let dispatch = self.clone();
        spawn(async move {
            dispatch.deliver(ticketed).await;
        });
    }

    async fn deliver(mut self, ticketed: TicketedWork) {
        if !self.state.read().is_current(&ticketed) {
            return;
        }
        let client = self.client.peek().clone();
        let result = execute(&client, &ticketed.work).await;
        let (applied, follow_ups) = {
            let mut controller = self.state.write();
            let applied = controller.apply(&ticketed, result);
            let follow_ups = if applied {
                Self::follow_ups(&mut controller, ticketed.work.kind())
            } else {
                Vec::new()
            };
            (applied, follow_ups)
        };
        if !applied {
            return;
        }
        { let next = self.revision.peek().wrapping_add(1); self.revision.set(next); }
        for follow_up in follow_ups {
            if !self.state.read().is_current(&follow_up) {
                continue;
            }
            Box::pin(self.deliver(follow_up)).await;
        }
    }

    fn follow_ups(controller: &mut Controller, kind: WorkKind) -> Vec<TicketedWork> {
        match kind {
            WorkKind::Instances => navigation_work(controller)
                .into_iter()
                .filter_map(|work| controller.enqueue(work))
                .collect(),
            WorkKind::Graph => {
                let mut work = Vec::new();
                if controller.show_link_counts {
                    work.extend(link_counts_work(controller));
                }
                work
            }
            WorkKind::Page => page_work(controller),
            WorkKind::Sequence | WorkKind::FocusedItem => {
                let mut work = linked_page_work(controller);
                work.extend(super::controller::focused_item_work(controller));
                work
            }
            WorkKind::TimelineItems => {
                let mut work = timeline_links_work(controller)
                    .into_iter()
                    .collect::<Vec<_>>();
                work.extend(super::controller::linked_page_work(controller));
                work
            }
            _ => Vec::new(),
        }
    }

    fn send(mut self, work: Work) {
        let ticketed = {
            let mut controller = self.state.write();
            controller.enqueue(work)
        };
        if let Some(ticketed) = ticketed {
            self.send_ticketed(ticketed);
        }
    }

    fn send_all(mut self, work: Vec<Work>) {
        for item in work {
            self.send(item);
        }
    }

    fn request(self, work: Option<TicketedWork>) {
        if let Some(work) = work {
            self.send_ticketed(work);
        }
    }

    fn select_instance(mut self, key: String) {
        { let next = self.stream_generation.peek().wrapping_add(1); self.stream_generation.set(next); }
        self.state.write().select_instance(&key);
        self.search_input.set(String::new());
        self.navigate();
    }

    fn open_page(mut self, page_id: String, item_id: Option<String>) {
        self.state.write().select_page(&page_id, item_id.as_deref());
        self.search_input.set(String::new());
        self.navigate();
    }

    fn change_view(mut self, view: ExplorerView) {
        self.state.write().select_view(view);
        self.navigate();
    }

    fn clear_page(mut self) {
        self.state.write().clear_page();
        self.navigate();
    }

    fn back(mut self) {
        if self.state.write().back() {
            self.navigate();
        }
    }

    fn navigate(mut self) {
        let work = {
            let mut controller = self.state.write();
            controller.advance_generation();
            navigation_work(&controller)
        };
        self.changed();
        self.send_all(work);
    }

    fn connect(mut self, project: String, organization: String) {
        {
            let mut state = self.state.write();
            state.project = project.clone();
            state.organization = organization.clone();
        }
        self.client.set(Rc::new(HttpKnowledgeClient::new(
            "/api/knowledge",
            project,
            organization,
        )));
        { let next = self.stream_generation.peek().wrapping_add(1); self.stream_generation.set(next); }
        { let next = self.poll_generation.peek().wrapping_add(1); self.poll_generation.set(next); }
        self.changed();
        self.send(Work::Instances);
    }
}

#[component]
pub fn KnowledgeScreen(initial_query: String) -> Element {
    let mut state = use_signal(|| {
        let mut controller = Controller::default();
        controller.url = ExplorerUrl::parse(&initial_query);
        controller
    });
    let mut client = use_signal(|| Rc::new(HttpKnowledgeClient::default()));
    let mut revision = use_signal(|| 0_u64);
    let mut search_input = use_signal(String::new);
    let mut search_generation = use_signal(|| 0_u64);
    let mut stream_generation = use_signal(|| 0_u64);
    let mut poll_generation = use_signal(|| 0_u64);
    let mut visible = use_signal(is_visible);
    let mut project_input = use_signal(String::new);
    let mut organization_input = use_signal(String::new);
    let dispatch = Dispatch {
        state,
        client,
        revision,
        search_input,
        search_generation,
        stream_generation,
        poll_generation,
        visible,
    };

    use_effect(move || {
        revision.read();
        let query = state.with_peek(|controller| controller.url.query());
        if let Some(window) = web_sys::window() {
            if let Ok(history) = window.history() {
                let url = if query.is_empty() {
                    "?".to_owned()
                } else {
                    format!("?{query}")
                };
                let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&url));
            }
        }
    });

    let mut effect_dispatch = dispatch.clone();
    use_effect(move || {
        if client.peek().project().is_empty() {
            return;
        }
        effect_dispatch.send_all(initial_work(&state.peek().url));
    });

    let mut effect_dispatch = dispatch.clone();
    use_effect(move || {
        let query = search_input.read().clone();
        let generation = search_generation.peek().wrapping_add(1);
        search_generation.set(generation);
        let mut dispatch = effect_dispatch.clone();
        spawn(async move {
            sleep(SEARCH_DEBOUNCE_MS).await;
            if *search_generation.peek() != generation {
                return;
            }
            let work = set_search_query(&mut dispatch.state.write(), &query);
            dispatch.request(work);
            dispatch.changed();
        });
    });

    let selected_key = use_memo(move || {
        state.with(|controller| controller.selected_instance().map(str::to_owned))
    });
    let configured_for_stream = !state.read().project.is_empty();
    let mut effect_dispatch = dispatch.clone();
    use_effect(move || {
        stream_generation.read();
        let currently_visible = *visible.read();
        let Some(key) = selected_key
            .read()
            .clone()
            .filter(|_| configured_for_stream && currently_visible)
        else {
            return;
        };
        let generation = *stream_generation.peek();
        let mut dispatch = effect_dispatch.clone();
        spawn(async move {
            run_events(dispatch, key, generation).await;
        });
    });

    let mut effect_dispatch = dispatch.clone();
    use_effect(move || {
        let generation = *poll_generation.read();
        let currently_visible = *visible.read();
        let configured = !client.read().project().is_empty();
        if !configured || !currently_visible {
            return;
        }
        let mut dispatch = effect_dispatch.clone();
        spawn(async move {
            loop {
                let live = dispatch.state.with_peek(|controller| controller.live);
                let interval = if live == LiveState::Live {
                    LIVE_POLL_INTERVAL_MS
                } else {
                    POLL_INTERVAL_MS
                };
                sleep(interval).await;
                if *poll_generation.peek() != generation || !is_visible() {
                    return;
                }
                let work = dispatch
                    .state
                    .with_peek(|controller| refresh_work(controller));
                dispatch.send_all(work);
            }
        });
    });

    let mut effect_dispatch = dispatch.clone();
    use_effect(move || {
        revision.read();
        let should_load = state.with_peek(|controller| {
            controller.show_link_counts
                && controller.graph.data.is_some()
                && controller.link_counts.data.is_none()
                && !controller.link_counts.loading
                && controller.link_counts.error.is_none()
        });
        if should_load {
            let work = {
                let mut controller = effect_dispatch.state.write();
                link_counts_work(&mut controller)
            };
            effect_dispatch.request(work);
        }
    });

    let mut effect_dispatch = dispatch.clone();
    use_effect(move || {
        revision.read();
        let should_load = state.with_peek(|controller| {
            controller.url.effective_view() == ExplorerView::Graph && controller.url.page.is_some()
        });
        if should_load {
            let work = {
                let mut controller = effect_dispatch.state.write();
                ensure_timeline(&mut controller)
            };
            effect_dispatch.request(work);
        }
    });

    let visibility_listener = use_hook(|| {
        let document = web_sys::window().and_then(|window| window.document())?;
        let callback = Rc::new(Closure::<dyn FnMut()>::new(move || {
            let now_visible = is_visible();
            let was_visible = *visible.peek();
            visible.set(now_visible);
            { let next = stream_generation.peek().wrapping_add(1); stream_generation.set(next); }
            { let next = poll_generation.peek().wrapping_add(1); poll_generation.set(next); }
            if now_visible && !was_visible {
                { let next = revision.peek().wrapping_add(1); revision.set(next); }
            }
        }));
        document
            .add_event_listener_with_callback(
                "visibilitychange",
                callback.as_ref().as_ref().unchecked_ref(),
            )
            .ok()?;
        Some((document, callback))
    });
    use_drop({
        let listener = visibility_listener.clone();
        move || {
            if let Some((document, callback)) = listener {
                let _ = document.remove_event_listener_with_callback(
                    "visibilitychange",
                    callback.as_ref().as_ref().unchecked_ref(),
                );
            }
        }
    });

    let configured = !state.read().project.is_empty() && !state.read().organization.is_empty();
    if !configured {
        return rsx! {
            section { class: "knowledge-screen",
                h1 { "Knowledge" }
                form {
                    onsubmit: move |event| {
                        event.prevent_default();
                        dispatch.connect(project_input.peek().clone(), organization_input.peek().clone());
                    },
                    label { "Project"
                        input { r#type: "text", required: true, value: "{project_input}", oninput: move |event| project_input.set(event.value()) }
                    }
                    label { "Organization"
                        input { r#type: "text", required: true, value: "{organization_input}", oninput: move |event| organization_input.set(event.value()) }
                    }
                    button { r#type: "submit", "Connect" }
                }
            }
        };
    }

    let snapshot = state.with(|controller| controller.clone());
    knowledge_body(&snapshot, dispatch)
}

fn knowledge_body(snapshot: &Controller, dispatch: Dispatch) -> Element {
    let instances = snapshot.instances.data.as_ref();
    rsx! {
        section { class: "knowledge-screen",
            h1 { "Knowledge" }
            if instances.is_some_and(|data| data.instances.len() > 1) {
                select {
                    aria_label: "Knowledge instance",
                    value: snapshot.selected_instance().unwrap_or_default(),
                    onchange: {
                        let mut dispatch = dispatch.clone();
                        move |event| dispatch.select_instance(event.value())
                    },
                    for instance in instances.into_iter().flat_map(|data| data.instances.iter()) {
                        option { key: "{instance.key}", value: "{instance.key}", "{instance.key}" }
                    }
                }
            }
            if snapshot.instances.loading && instances.is_none() {
                p { role: "status", "Loading knowledge" }
            }
            if let Some(error) = snapshot.instances.error.as_ref() {
                if instances.is_none() {
                    {instance_failure(snapshot, dispatch, error)}
                } else {
                    p { role: "alert", "Failed to load Knowledge: {error}" }
                }
            }
            if instances.is_some_and(|data| data.instances.is_empty()) {
                h2 { "No Knowledge instances" }
                p { "None are registered on this server, or you don't have access to any." }
            }
            if instances.is_some() && snapshot.selected_instance().is_none() && snapshot.instances.error.is_none() {
                {knowledge_setup()}
            }
            if snapshot.selected_instance().is_some() {
                {explorer(snapshot, dispatch.clone())}
            }
        }
    }
}

fn instance_failure(snapshot: &Controller, dispatch: Dispatch, error: &ClientError) -> Element {
    match error {
        ClientError::Unauthorized => rsx! {
            div { role: "alert",
                h2 { "Session expired" }
                p { "{error}" }
            }
        },
        ClientError::Forbidden => rsx! {
            div { role: "alert",
                h2 { "Permission Denied" }
                p { "{error}" }
            }
        },
        ClientError::NotFound => {knowledge_setup()},
        _ => rsx! {
            div { role: "alert",
                h2 { "Failed to load Knowledge" }
                p { "{error}" }
                button { onclick: {
                    let mut dispatch = dispatch.clone();
                    move |_| dispatch.send(Work::Instances)
                }, "Retry" }
            }
        },
    }
}

fn knowledge_setup() -> Element {
    rsx! {
        div {
            h2 { "Set up Knowledge" }
            p { "Let your agent save and search notes across chats." }
            a { href: "https://mastra.ai/docs/knowledge/overview", "Knowledge documentation" }
        }
    }
}

fn explorer(snapshot: &Controller, dispatch: Dispatch) -> Element {
    let view = snapshot.url.effective_view();
    rsx! {
        div { role: "tablist", aria_label: "Knowledge views",
            for tab in [ExplorerView::Tree, ExplorerView::Graph, ExplorerView::Page] {
                button {
                    key: "{tab:?}",
                    role: "tab",
                    aria_selected: view == tab,
                    tabindex: if view == tab { "0" } else { "-1" },
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| dispatch.change_view(tab)
                    },
                    onkeydown: {
                        let mut dispatch = dispatch.clone();
                        move |event| {
                            let key = event.key();
                            if key == Key::ArrowRight {
                                dispatch.change_view(view.next());
                            } else if key == Key::ArrowLeft {
                                dispatch.change_view(view.previous());
                            }
                        }
                    },
                    "{tab.label()}"
                }
            }
        }
        label { "Search knowledge"
            input {
                r#type: "search",
                placeholder: "Search pages and notes",
                value: "{dispatch.search_input}",
                oninput: {
                    let mut dispatch = dispatch.clone();
                    move |event| dispatch.search_input.set(event.value())
                },
            }
        }
        {search_results(snapshot, dispatch.clone())}
        if snapshot.graph.loading && snapshot.graph.data.is_none() {
            p { role: "status", "Loading knowledge" }
        }
        if let Some(error) = snapshot.graph.error.as_ref() {
            if snapshot.graph.data.is_none() {
                div { role: "alert",
                    h2 { "Failed to load Knowledge" }
                    p { "{error}" }
                }
            } else {
                p { role: "alert", "Failed to load Knowledge: {error}" }
            }
        }
        if snapshot.graph.data.as_ref().is_some_and(|graph| graph.pages.is_empty()) {
            h2 { "No pages yet" }
            p { "Agents add pages and notes to Knowledge as they run. They will appear here." }
        }
        match view {
            ExplorerView::Tree => {tree_pane(snapshot, dispatch.clone())},
            ExplorerView::Graph => {graph_pane(snapshot, dispatch.clone())},
            ExplorerView::Page => {page_pane(snapshot, dispatch.clone())},
        }
        p { role: "status", "{live_label(snapshot.live)}" }
        if let Some(error) = snapshot.live_error.as_ref() {
            p { role: "alert", "Live updates unavailable: {error}" }
        }
    }
}

fn live_label(live: LiveState) -> &'static str {
    match live {
        LiveState::Connecting => "Connecting to live updates",
        LiveState::Live => "Live updates connected",
        LiveState::Polling => "Live updates unavailable; polling",
        LiveState::Reconnecting => "Reconnecting to live updates",
    }
}

fn search_results(snapshot: &Controller, dispatch: Dispatch) -> Element {
    if snapshot.search_query.trim().chars().count() < super::controller::MIN_SEARCH_LENGTH {
        return rsx! {};
    }
    rsx! {
        section {
            if snapshot.search.loading {
                p { role: "status", "Searching…" }
            }
            if let Some(error) = snapshot.search.error.as_ref() {
                p { role: "alert", "Search failed: {error}" }
            }
            ul { role: "listbox", aria_label: "Search results",
                for hit in snapshot.search.data.iter().flat_map(|results| results.results.iter()) {
                    li {
                        key: "{hit.page().id}",
                        role: "option",
                        aria_selected: "false",
                        button {
                            onclick: {
                                let mut dispatch = dispatch.clone();
                                let id = hit.page().id.clone();
                                move |_| dispatch.open_page(id.clone(), None)
                            },
                            "{hit.page().name}"
                            if let Some(note) = hit.note() {
                                span { "{note.text}" }
                            }
                        }
                    }
                }
            }
            if snapshot.search.data.as_ref().is_some_and(|results| results.results.is_empty()) && !snapshot.search.loading {
                p { "No pages match" }
            }
        }
    }
}

fn tree_pane(snapshot: &Controller, dispatch: Dispatch) -> Element {
    let Some(level) = snapshot.tree.levels.get(&None) else {
        return rsx! { div { role: "status", aria_label: "Loading pages", "Loading pages" } };
    };
    rsx! {
        div { role: "tabpanel", aria_label: "Tree",
            section { aria_label: "Pages",
                h2 { "Pages" }
                if level.loading && level.pages.is_empty() {
                    p { role: "status", aria_label: "Loading pages", "Loading pages" }
                }
                if let Some(error) = level.error.as_ref() {
                    if level.pages.is_empty() {
                        p { role: "alert", "Failed to load Knowledge: {error}" }
                    } else {
                        p { role: "alert", "Some child scopes could not be fully counted: {error}" }
                    }
                }
                if !level.loading && level.pages.is_empty() && level.error.is_none() {
                    p { "No pages yet" }
                }
                {tree_levels(snapshot, dispatch, None, 0)}
                if level.next_cursor.is_some() {
                    button {
                        onclick: {
                            let mut dispatch = dispatch.clone();
                            move |_| {
                                let work = {
                                    let mut controller = dispatch.state.write();
                                    more_tree(&mut controller, None)
                                };
                                dispatch.request(work);
                                dispatch.changed();
                            }
                        },
                        "Load more"
                    }
                }
                if level.truncated {
                    p { "Some child scopes could not be fully counted." }
                }
            }
        }
    }
}

fn tree_levels(
    snapshot: &Controller,
    dispatch: Dispatch,
    parent: Option<String>,
    depth: usize,
) -> Element {
    let Some(level) = snapshot.tree.levels.get(&parent) else {
        return rsx! {};
    };
    let pages = level.pages.clone();
    rsx! {
        ul { aria_label: if parent.is_none() { "Pages" } else { "Child pages" },
            for page in pages {
                li { key: "{page.id}",
                    button {
                        onclick: {
                            let mut dispatch = dispatch.clone();
                            let id = page.id.clone();
                            move |_| dispatch.open_page(id.clone(), None)
                        },
                        "{page.name}"
                    }
                    if let Some(count) = page.child_count {
                        span { aria_label: "{count} children below", "{count}" }
                    }
                    if page.sequence.is_some() {
                        span { "sequence" }
                    }
                    if page.is_scope {
                        button {
                            aria_label: "{expand_label(snapshot, &page)}",
                            aria_expanded: snapshot.tree.expanded.contains(&page.id),
                            onclick: {
                                let mut dispatch = dispatch.clone();
                                let id = page.id.clone();
                                move |_| {
                                    let work = {
                                        let mut controller = dispatch.state.write();
                                        toggle_tree(&mut controller, &id)
                                    };
                                    dispatch.request(work);
                                    dispatch.changed();
                                }
                            },
                            if snapshot.tree.expanded.contains(&page.id) { "−" } else { "+" }
                        }
                    }
                    if snapshot.tree.expanded.contains(&page.id) {
                        {tree_levels(snapshot, dispatch, Some(page.id.clone()), depth + 1)}
                        if let Some(child_level) = snapshot.tree.levels.get(&Some(page.id.clone())) {
                            if child_level.loading && child_level.pages.is_empty() {
                                p { role: "status", aria_label: "Loading pages", "Loading pages" }
                            }
                            if !child_level.loading && child_level.pages.is_empty() && child_level.error.is_none() {
                                p { "No pages under this one." }
                            }
                            if let Some(error) = child_level.error.as_ref() {
                                p { role: "alert", "Failed to load Knowledge: {error}" }
                            }
                            if child_level.next_cursor.is_some() {
                                button {
                                    onclick: {
                                        let mut dispatch = dispatch.clone();
                                        let id = page.id.clone();
                                        move |_| {
                                            let work = {
                                                let mut controller = dispatch.state.write();
                                                more_tree(&mut controller, Some(&id))
                                            };
                                            dispatch.request(work);
                                            dispatch.changed();
                                        }
                                    },
                                    "Load more"
                                }
                            }
                            if child_level.truncated {
                                p { "Some child scopes could not be fully counted." }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn expand_label(snapshot: &Controller, page: &KnowledgePage) -> String {
    if snapshot.tree.expanded.contains(&page.id) {
        format!("Collapse {}", page.name)
    } else {
        format!("Expand {}", page.name)
    }
}

fn graph_pane(snapshot: &Controller, dispatch: Dispatch) -> Element {
    let graph = snapshot.graph.data.as_ref().cloned().unwrap_or_default();
    let selected = snapshot.url.page.clone();
    let ids = graph
        .pages
        .iter()
        .map(|page| page.id.clone())
        .collect::<Vec<_>>();
    let visibility = visible_links(&graph.edges, &ids, selected.as_deref(), snapshot.all_links);
    rsx! {
        div { role: "tabpanel", aria_label: "Graph",
            div { role: "group", aria_label: "Graph options",
                button {
                    aria_label: "Back",
                    disabled: snapshot.focus_history.is_empty(),
                    title: if snapshot.focus_history.is_empty() { "Nothing to go back to yet" } else { "Back to the previous page" },
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| dispatch.back()
                    },
                    "Back"
                }
                button {
                    aria_label: "All links",
                    aria_pressed: snapshot.all_links,
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| {
                            let mut controller = dispatch.state.write();
                            controller.all_links = !controller.all_links;
                            drop(controller);
                            dispatch.changed();
                        }
                    },
                    "All links"
                }
                button {
                    aria_label: "Link counts",
                    aria_pressed: snapshot.show_link_counts,
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| {
                            let work = {
                                let mut controller = dispatch.state.write();
                                controller.show_link_counts = !controller.show_link_counts;
                                if controller.show_link_counts { link_counts_work(&mut controller) } else { None }
                            };
                            dispatch.request(work);
                            dispatch.changed();
                        }
                    },
                    "Link counts"
                }
                if selected.is_some() {
                    button {
                        onclick: {
                            let mut dispatch = dispatch.clone();
                            move |_| dispatch.clear_page()
                        },
                        "Clear selection"
                    }
                }
            }
            div { role: "group", aria_label: "Zoom",
                button { aria_label: "Zoom out", title: "Zoom out", onclick: {
                    let mut dispatch = dispatch.clone();
                    move |_| zoom(dispatch.clone(), -1)
                }, "Zoom out" }
                button { aria_label: "Zoom in", title: "Zoom in", onclick: {
                    let mut dispatch = dispatch.clone();
                    move |_| zoom(dispatch.clone(), 1)
                }, "Zoom in" }
                button { aria_label: "Fit view", title: "Fit view", onclick: {
                    let mut dispatch = dispatch.clone();
                    move |_| zoom(dispatch.clone(), 0)
                }, "Fit view" }
            }
            div { "data-testid": "knowledge-graph-container", style: format!("transform: scale({}); transform-origin: center;", snapshot.graph_zoom),
                ul {
                    for page in graph.pages.iter() {
                        li { key: "{page.id}",
                            button {
                                aria_label: "Open {page.name}",
                                onclick: {
                                    let mut dispatch = dispatch.clone();
                                    let id = page.id.clone();
                                    move |_| dispatch.open_page(id.clone(), None)
                                },
                                "{page.name}"
                            }
                            if graph.pinned_ids.contains(&page.id) {
                                span { aria_label: "Pinned", title: "Pinned", "Pinned" }
                            }
                            if let Some(denial) = graph.denials.iter().find(|denial| denial.target == page.scope_id) {
                                span { title: "No access", "No access: {denial.declared_on}" }
                            }
                            for grant in graph.grants.iter().filter(|grant| grant.target == page.scope_id) {
                                span { title: "Grants {grant.role}", "Grants {grant.role}" }
                            }
                            if let Some(counts) = snapshot.link_counts.data.as_ref().and_then(|counts| counts.counts.get(&page.id)) {
                                span { "{counts.incoming} in, {counts.outgoing} out" }
                            }
                            if let Some(hidden) = visibility.hidden.get(&page.id) {
                                span {
                                    title: "{graph::link_counts_hidden_text(*hidden)}",
                                    aria_label: "{graph::link_counts_hidden_text(*hidden)}",
                                    if hidden.incoming > 0 { "→{hidden.incoming}" }
                                    if hidden.outgoing > 0 { "{hidden.outgoing}→" }
                                }
                            }
                            if page.id == selected.clone().unwrap_or_default() {
                                span { "Selected page" }
                            }
                        }
                    }
                }
                ul { aria_label: "Links",
                    for edge in visibility.edges.iter() {
                        li { key: "{edge.source}:{edge.target}:{edge.kind}", "{edge.source} → {edge.target} ({edge.kind})" }
                    }
                }
                if visibility.more.incoming + visibility.more.outgoing > 0 {
                    p { "{visibility.more.incoming + visibility.more.outgoing} more links not drawn" }
                }
            }
            div { aria_label: "Legend",
                h2 { "Legend" }
                ul {
                    li { "Body link" }
                    li { "Mention" }
                    li { "No access" }
                }
                if !graph.denials.is_empty() {
                    p { "No access: {graph.denials.len()}" }
                }
            }
            if selected.is_some() {
                {timeline_card(snapshot, dispatch.clone())}
            }
        }
    }
}

fn zoom(mut dispatch: Dispatch, direction: i32) {
    let mut controller = dispatch.state.write();
    controller.graph_zoom = if direction == 0 {
        1.0
    } else {
        (controller.graph_zoom + direction as f64 * 0.1).clamp(0.4, 2.5)
    };
    drop(controller);
    dispatch.changed();
}

fn timeline_card(snapshot: &Controller, dispatch: Dispatch) -> Element {
    let items = snapshot
        .timeline
        .items
        .data
        .as_ref()
        .map(|data| data.items.clone())
        .unwrap_or_default();
    let (rows, more) = snapshot
        .timeline
        .links
        .data
        .as_ref()
        .map(graph::timeline_links)
        .unwrap_or_default();
    rsx! {
        section { aria_label: "Items",
            h2 { "Items" }
            if snapshot.timeline.items.loading && items.is_empty() {
                p { role: "status", aria_label: "Loading items", "Loading items" }
            }
            if let Some(error) = snapshot.timeline.items.error.as_ref() {
                p { role: "alert", "Failed to load the items: {error}" }
            }
            if !snapshot.timeline.items.loading && items.is_empty() && snapshot.timeline.items.data.is_some() && snapshot.timeline.items.error.is_none() {
                p { "No items here yet." }
            }
            ol { aria_label: "Sequence items",
                for item in items.iter() {
                    li { key: "{item.id}",
                        button {
                            onclick: {
                                let mut dispatch = dispatch.clone();
                                let id = item.id.clone();
                                move |_| {
                                    let work = {
                                        let mut controller = dispatch.state.write();
                                        focus_item(&mut controller, &id)
                                    };
                                    dispatch.request(work);
                                    dispatch.changed();
                                }
                            },
                            "{super::client::sequence_item_text(item)}"
                        }
                        if let Some(kind) = item.item_type.as_ref() {
                            span { "{kind}" }
                        }
                        if let Some(occurred) = item.occurred_at.as_ref() {
                            time { "{occurred}" }
                        }
                        {render_item_body(&item.body, snapshot, dispatch)}
                        {item_link_rows(&rows, &more, &item.id, snapshot, dispatch)}
                    }
                }
            }
            if let Some(error) = snapshot.timeline.links.error.as_ref() {
                p { role: "alert", "Links could not load: {error}" }
            }
            if snapshot.timeline.items.data.as_ref().and_then(|data| data.next_cursor.as_ref()).is_some() {
                button {
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| {
                            let work = {
                                let mut controller = dispatch.state.write();
                                more_timeline(&mut controller)
                            };
                            dispatch.request(work);
                            dispatch.changed();
                        }
                    },
                    "Load more"
                }
            }
        }
    }
}

fn item_link_rows(
    rows: &[graph::TimelineLink],
    more: &[(String, bool)],
    item_id: &str,
    snapshot: &Controller,
    dispatch: Dispatch,
) -> Element {
    let incoming = rows
        .iter()
        .filter(|row| row.item_id == item_id && row.incoming)
        .count();
    let outgoing = rows
        .iter()
        .filter(|row| row.item_id == item_id && !row.incoming)
        .count();
    rsx! {
        div {
            span { "{incoming} incoming" }
            span { "{outgoing} outgoing" }
            ul { aria_label: "Links",
                for row in rows.iter().filter(|row| row.item_id == item_id) {
                    li {
                        key: "{row.page_id}:{row.end_item_id:?}:{row.incoming}",
                        button {
                            onclick: {
                                let mut dispatch = dispatch.clone();
                                let page_id = row.page_id.clone();
                                let item_id = row.end_item_id.clone();
                                move |_| dispatch.open_page(page_id.clone(), item_id.clone())
                            },
                            if row.incoming { "From " } else { "To " }
                            "{row.end_title.clone().unwrap_or_else(|| row.page_id.clone())}"
                            if row.count > 1 { " ×{row.count}" }
                        }
                    }
                }
                for (id, incoming) in more.iter().filter(|(id, _)| id == item_id) {
                    li { key: "more:{id}:{incoming}",
                        span { title: "more links to pages not shown", "more links to pages not shown" }
                    }
                }
            }
            {render_linked_pages_for(item_id, snapshot, dispatch)}
        }
    }
}

fn render_linked_pages_for(item_id: &str, snapshot: &Controller, dispatch: Dispatch) -> Element {
    let Some(links) = snapshot.timeline.links.data.as_ref() else {
        return rsx! {};
    };
    let window = links.items.iter().find(|item| item.item_id == item_id);
    let Some(window) = window else {
        return rsx! {};
    };
    let page_ids = window
        .incoming
        .edges
        .iter()
        .map(|edge| edge.from.page_id.clone())
        .chain(
            window
                .outgoing
                .edges
                .iter()
                .map(|edge| edge.to.page_id.clone()),
        )
        .collect::<std::collections::BTreeSet<_>>();
    let pages = links
        .pages
        .iter()
        .filter(|page| page_ids.contains(&page.id))
        .collect::<Vec<_>>();
    if pages.is_empty() {
        return rsx! {};
    }
    rsx! {
        ul { aria_label: "Linked pages",
            for page in pages {
                li { key: "{page.id}",
                    button {
                        onclick: {
                            let mut dispatch = dispatch.clone();
                            let id = page.id.clone();
                            move |_| dispatch.open_page(id.clone(), None)
                        },
                        "{page.name}"
                    }
                }
            }
        }
    }
}

fn render_item_body(body: &Option<String>, snapshot: &Controller, dispatch: Dispatch) -> Element {
    let Some(body) = body.as_deref() else {
        return rsx! {};
    };
    let pages = super::controller::known_pages(snapshot);
    let fetched = super::controller::fetched_by_ref(snapshot);
    let index = KnowledgeRefIndex::new(pages.iter(), fetched);
    let segments = render_body(body);
    rsx! {
        div { "data-testid": "knowledge-page-body",
            for segment in segments {
                match segment {
                    BodySegment::Text(text) => rsx! { span { "{text}" } },
                    BodySegment::Link(link) => {
                        let target = index.resolve(&link.ref_);
                        let item_target = index.resolve_item(&link.ref_);
                        let label = link.label.clone().or_else(|| target.map(|page| page.name.clone())).unwrap_or_else(|| link.ref_.clone());
                        if let Some((page, item_id)) = item_target {
                            rsx! {
                                button {
                                    "data-testid": "knowledge-body-link",
                                    title: "{link.ref_}",
                                    onclick: {
                                        let mut dispatch = dispatch.clone();
                                        let id = page.id.clone();
                                        move |_| dispatch.open_page(id.clone(), Some(item_id.clone()))
                                    },
                                    "{label}"
                                }
                            }
                        } else if let Some(page) = target {
                            rsx! {
                                button {
                                    "data-testid": "knowledge-body-link",
                                    title: "{link.ref_}",
                                    onclick: {
                                        let mut dispatch = dispatch.clone();
                                        let id = page.id.clone();
                                        move |_| dispatch.open_page(id.clone(), None)
                                    },
                                    "{label}"
                                }
                            }
                        } else {
                            rsx! {
                                span {
                                    "data-testid": "knowledge-body-link-unresolved",
                                    title: "No loaded page has this address",
                                    "{label}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn sequence_view(snapshot: &Controller, dispatch: Dispatch, position: bool) -> Element {
    let info = snapshot
        .page
        .data
        .as_ref()
        .and_then(|view| view.sequence.as_ref());
    let items = snapshot.sequence.items().collect::<Vec<_>>();
    let focused = snapshot.sequence.focused.data.as_ref();
    let focused_id = snapshot.url.item.as_deref();
    rsx! {
        section { aria_label: "Items",
            h3 { "Items" }
            div { role: "group", aria_label: "Sequence filters",
                label { "Search items"
                    input {
                        r#type: "search",
                        value: "{snapshot.filters.query}",
                        oninput: {
                            let mut dispatch = dispatch.clone();
                            move |event| {
                                let value = event.value();
                                let work = {
                                    let mut controller = dispatch.state.write();
                                    controller.filters.query = value;
                                    apply_filters(&mut controller, position)
                                };
                                dispatch.request(work);
                                dispatch.changed();
                            }
                        },
                    }
                }
                if !position {
                    label { "From"
                        input {
                            r#type: "datetime-local",
                            value: "{snapshot.filters.from}",
                            oninput: {
                                let mut dispatch = dispatch.clone();
                            move |event| {
                                let value = event.value();
                                let work = {
                                    let mut controller = dispatch.state.write();
                                    controller.filters.from = value;
                                    apply_filters(&mut controller, position)
                                };
                                dispatch.request(work);
                                dispatch.changed();
                            }
                            },
                        }
                    }
                    label { "To"
                        input {
                            r#type: "datetime-local",
                            value: "{snapshot.filters.to}",
                            oninput: {
                                let mut dispatch = dispatch.clone();
                            move |event| {
                                let value = event.value();
                                let work = {
                                    let mut controller = dispatch.state.write();
                                    controller.filters.to = value;
                                    apply_filters(&mut controller, position)
                                };
                                dispatch.request(work);
                                dispatch.changed();
                            }
                            },
                        }
                    }
                }
                label { "Type"
                    select {
                        value: match &snapshot.filters.type_filter {
                            super::controller::TypeFilter::All => "all",
                            super::controller::TypeFilter::Untyped => "untyped",
                            super::controller::TypeFilter::Type(kind) => kind.as_str(),
                        },
                        onchange: {
                            let mut dispatch = dispatch.clone();
                            move |event| {
                                let value = event.value();
                                let work = {
                                    let mut controller = dispatch.state.write();
                                    controller.filters.type_filter = match value.as_str() {
                                        "all" => super::controller::TypeFilter::All,
                                        "untyped" => super::controller::TypeFilter::Untyped,
                                        kind => super::controller::TypeFilter::Type(kind.to_owned()),
                                    };
                                    apply_filters(&mut controller, position)
                                };
                                dispatch.request(work);
                                dispatch.changed();
                            }
                        },
                        option { value: "all", "All types" }
                        option { value: "untyped", "Untyped only" }
                        if let Some(info) = info {
                            if let Some(schema) = info.item_schema.as_ref().and_then(|s| s.resolved.as_ref()) {
                                for kind in schema.types.keys() {
                                    option { key: "{kind}", value: "{kind}", "{kind}" }
                                }
                            }
                        }
                    }
                }
                button {
                    aria_pressed: snapshot.filters.reversed,
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| {
                            let work = {
                                let mut controller = dispatch.state.write();
                                controller.filters.reversed = !controller.filters.reversed;
                                apply_filters(&mut controller, position)
                            };
                            dispatch.request(work);
                            dispatch.changed();
                        }
                    },
                    "Reverse order"
                }
            }
            if !position && !valid_datetime_filters(&snapshot.filters) {
                p { role: "alert", "Enter a valid local date and time." }
            }
            if snapshot.sequence.loading() {
                p { role: "status",
                    if items.is_empty() {
                        "Loading items…"
                    } else {
                        "Loading more items…"
                    }
                }
            }
            if let Some(error) = snapshot.sequence.load_error() {
                p { role: "alert",
                    if snapshot.sequence.failed_page_index() == Some(0) {
                        "Failed to load the items: {error}"
                    } else {
                        "Failed to load more items: {error}"
                    }
                }
                button {
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| {
                            let work = {
                                let mut controller = dispatch.state.write();
                                retry_sequence_page(&mut controller, position)
                            };
                            dispatch.request(work);
                            dispatch.changed();
                        }
                    },
                    "Retry"
                }
            }
            if !items.is_empty() || focused.is_some() {
                ol { aria_label: "Sequence items",
                    for item in items.iter() {
                        {sequence_item_row(item, snapshot, dispatch, focused_id == Some(item.id.as_str()))}
                    }
                    if let Some(focused_data) = focused {
                        if super::controller::focused_outside_list(snapshot) {
                            for item in focused_data.items.iter() {
                                {sequence_item_row(item, snapshot, dispatch, true)}
                            }
                        }
                    }
                }
            } else if !snapshot.sequence.loading() && snapshot.sequence.load_error().is_none() {
                p { "No items here yet." }
            }
            if snapshot.sequence.focused.loading {
                p { role: "status", "Loading focused item…" }
            }
            if let Some(error) = snapshot.sequence.focused.error.as_ref() {
                p { role: "alert", "Failed to load the focused item: {error}" }
            }
            if snapshot.sequence.next_cursor().is_some() {
                button {
                    // A page is already in flight: another click would enqueue
                    // the same index and invalidate its ticket.
                    disabled: snapshot.sequence.loading(),
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| {
                            let work = {
                                let mut controller = dispatch.state.write();
                                more_sequence(&mut controller, position)
                            };
                            dispatch.request(work);
                            dispatch.changed();
                        }
                    },
                    if position {
                        "Load more items"
                    } else if snapshot.filters.reversed {
                        "Load newer items"
                    } else {
                        "Load older items"
                    }
                }
            }
            if focused_id.is_some() {
                button {
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| {
                            clear_focus(&mut dispatch.state.write());
                            dispatch.changed();
                        }
                    },
                    "Clear focus"
                }
            }
        }
    }
}

fn sequence_item_row(
    item: &KnowledgeSequenceItem,
    snapshot: &Controller,
    dispatch: Dispatch,
    focused: bool,
) -> Element {
    let id = item.id.clone();
    rsx! {
        li {
            key: "{item.id}",
            aria_current: if focused { "true" } else { "false" },
            "data-item-id": "{item.id}",
            style: if focused { "border: 1px solid var(--chart-blue); border-radius: 4px; padding: 8px;" } else { "" },
            div {
                if let Some(kind) = item.item_type.as_ref() {
                    span { "{kind}" }
                }
                if let Some(occurred) = item.occurred_at.as_ref() {
                    time { "{occurred}" }
                }
                if item.edited_at.is_some() && item.deleted_at.is_none() {
                    span { "(edited)" }
                }
            }
            if item.deleted_at.is_some() {
                p { "Deleted" }
            } else {
                if let Some(title) = item.title.as_ref() {
                    if let Some(page_id) = item.page_id.as_ref() {
                        button {
                            onclick: {
                                let mut dispatch = dispatch.clone();
                                let id = page_id.clone();
                                move |_| dispatch.open_page(id.clone(), None)
                            },
                            "{title}"
                        }
                    } else {
                        strong { "{title}" }
                    }
                }
                {render_item_body(&item.body, snapshot, dispatch)}
                if !item.links.is_empty() {
                    ul { aria_label: "Links",
                        for link in item.links.iter() {
                            li { key: "{link.url}",
                                a { href: "{link.url}", target: "_blank", rel: "noreferrer",
                                    "{link.title.clone().unwrap_or_else(|| link.url.clone())}"
                                }
                            }
                        }
                    }
                }
                if let Some(properties) = item.properties.as_ref() {
                    if let Some(map) = properties.as_object() {
                        dl {
                            for (key, value) in map {
                                dt { "{key}" }
                                dd { "{property_text(value)}" }
                            }
                        }
                    }
                }
            }
            if !focused && snapshot.url.item.as_deref() != Some(id.as_str()) {
                button {
                    aria_label: "Focus item",
                    onclick: {
                        let mut dispatch = dispatch.clone();
                        move |_| {
                            let work = {
                                let mut controller = dispatch.state.write();
                                focus_item(&mut controller, &id)
                            };
                            dispatch.request(work);
                            dispatch.changed();
                        }
                    },
                    "Focus"
                }
            }
        }
    }
}

fn property_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts)
            if parts.iter().all(|part| !part.is_object() || part.is_null()) =>
        {
            parts
                .iter()
                .map(|part| match part {
                    serde_json::Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        }
        other => other.to_string(),
    }
}

async fn run_events(mut dispatch: Dispatch, key: String, generation: u64) {
    loop {
        if *dispatch.stream_generation.peek() != generation {
            return;
        }
        {
            let mut controller = dispatch.state.write();
            controller.live = LiveState::Connecting;
            controller.live_error = None;
        }
        dispatch.changed();
        let client = dispatch.client.peek().clone();
        let url = client.events_url(&key);
        let Ok(abort) = AbortController::new() else {
            live_error(
                &mut dispatch.state.write(),
                ClientError::Failed("Unable to start live updates".to_owned()),
            );
            polling(&mut dispatch.state.write());
            dispatch.changed();
            return;
        };
        let signal = abort.signal();
        let request = Request::get(&url)
            .header("accept", "text/event-stream")
            .header("X-Scarlett-Project", client.project())
            .header("X-Scarlett-Org", client.organization())
            .abort_signal(Some(&signal));
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                if *dispatch.stream_generation.peek() != generation {
                    return;
                }
                live_error(
                    &mut dispatch.state.write(),
                    ClientError::Failed(error.to_string()),
                );
                polling(&mut dispatch.state.write());
                dispatch.changed();
                sleep(STREAM_RETRY_MS).await;
                continue;
            }
        };
        if !response.ok() {
            let error = status_error(response.status());
            let final_error = error.is_final();
            if *dispatch.stream_generation.peek() != generation {
                return;
            }
            live_error(&mut dispatch.state.write(), error);
            polling(&mut dispatch.state.write());
            dispatch.changed();
            if final_error {
                return;
            }
            sleep(STREAM_RETRY_MS).await;
            continue;
        }
        let Some(body) = response.body() else {
            if *dispatch.stream_generation.peek() != generation {
                return;
            }
            live_error(
                &mut dispatch.state.write(),
                ClientError::Failed("Stream has no body".to_owned()),
            );
            polling(&mut dispatch.state.write());
            dispatch.changed();
            return;
        };
        {
            let mut controller = dispatch.state.write();
            controller.live = LiveState::Live;
            controller.live_error = None;
        }
        dispatch.changed();
        let reader: ReadableStreamDefaultReader = body.get_reader().unchecked_into();
        let mut buffer = String::new();
        loop {
            if *dispatch.stream_generation.peek() != generation {
                abort.abort();
                let _ = reader.cancel();
                return;
            }
            let promise = reader.read();
            let result = match JsFuture::from(promise).await {
                Ok(result) => result,
                Err(error) => {
                    if *dispatch.stream_generation.peek() != generation {
                        abort.abort();
                        let _ = reader.cancel();
                        return;
                    }
                    live_error(
                        &mut dispatch.state.write(),
                        ClientError::Failed(format!("{error:?}")),
                    );
                    dispatch.changed();
                    break;
                }
            };
            let done = Reflect::get(&result, &JsValue::from_str("done"))
                .ok()
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            if done {
                break;
            }
            let value =
                Reflect::get(&result, &JsValue::from_str("value")).unwrap_or(JsValue::UNDEFINED);
            let array = Uint8Array::new(&value);
            let mut bytes = vec![0_u8; array.length() as usize];
            array.copy_to(&mut bytes);
            let text = String::from_utf8_lossy(&bytes);
            let events = push_sse_text(&mut buffer, &text);
            if events.is_empty() {
                continue;
            }
            let follow_ups = {
                let mut controller = dispatch.state.write();
                let mut changed = false;
                for event in events {
                    let before = controller.generation;
                    live_message(&mut controller, &key, &event.name);
                    if controller.generation != before {
                        changed = true;
                    }
                }
                if changed {
                    controller.sequence.clear();
                    controller.timeline = super::controller::TimelineState::default();
                    controller.activity = super::controller::Remote::default();
                    controller.page_links = super::controller::Remote::default();
                    controller.link_counts = super::controller::Remote::default();
                    refresh_work(&controller)
                        .into_iter()
                        .filter_map(|work| controller.enqueue(work))
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                }
            };
            dispatch.changed();
            for follow_up in follow_ups {
                dispatch.send_ticketed(follow_up);
            }
        }
        let _ = reader.release_lock();
        if *dispatch.stream_generation.peek() != generation {
            return;
        }
        live_error(
            &mut dispatch.state.write(),
            ClientError::Failed("Live updates disconnected".to_owned()),
        );
        dispatch.changed();
        sleep(STREAM_RETRY_MS).await;
    }
}

fn page_pane(snapshot: &Controller, dispatch: Dispatch) -> Element {
    let Some(page_id) = snapshot.url.page.clone() else {
        return rsx! { div { role: "tabpanel", aria_label: "Page", p { "Select a page to read it." } } };
    };
    let view = snapshot.page.data.as_ref();
    if snapshot.page.loading && view.is_none() {
        return rsx! { div { role: "tabpanel", aria_label: "Page", p { role: "status", "Loading knowledge" } } };
    }
    let Some(view) = view else {
        return rsx! {
            div { role: "tabpanel", aria_label: "Page",
                if snapshot.page.error.as_ref().is_some_and(ClientError::is_final) {
                    h2 { "Page not found" }
                    p { "It may have been deleted or merged." }
                }
                if let Some(error) = snapshot.page.error.as_ref() {
                    div { role: "alert",
                        if !error.is_final() { h2 { "Failed to load the page" } }
                        p { "{error}" }
                        button { onclick: {
                            let mut dispatch = dispatch.clone();
                            let id = page_id.clone();
                            move |_| {
                                let key = dispatch.state.read().selected_instance().unwrap_or_default().to_owned();
                                dispatch.send(Work::Page { key, page_id: id.clone(), request: Default::default() });
                            }
                        }, "Retry" }
                    }
                }
            }
        };
    };
    let page = &view.page;
    let position = view
        .sequence
        .as_ref()
        .is_some_and(|sequence| sequence.order_by == SequenceOrder::Position);
    rsx! {
        div { role: "tabpanel", aria_label: "Page",
            article { aria_label: "{page.name}",
                nav { aria_label: "Breadcrumb",
                    for ancestor in view.ancestors.iter() {
                        button {
                            key: "{ancestor.id}",
                            onclick: {
                                let mut dispatch = dispatch.clone();
                                let id = ancestor.id.clone();
                                move |_| dispatch.open_page(id.clone(), None)
                            },
                            "{ancestor.name}"
                        }
                    }
                }
                h2 { "{page.name}" }
                if page.merged_into.is_some() {
                    p { "This page was merged into another page." }
                }
                {render_item_body(&page.body, snapshot, dispatch)}
                {page_links_section(snapshot, dispatch, page)}
                {notes_section(snapshot, dispatch, view)}
                {mentioned_section(view)}
                {stamped_section(view)}
                {related_section(view, dispatch)}
                {activity_section(snapshot)}
                if view.sequence.is_some() {
                    {sequence_view(snapshot, dispatch, position)}
                }
            }
        }
    }
}

fn page_links_section(snapshot: &Controller, dispatch: Dispatch, page: &KnowledgePage) -> Element {
    let links = snapshot.page_links.data.as_ref();
    let outgoing = links
        .map(|links| {
            links
                .edges
                .iter()
                .filter(|edge| edge.from_page_id == page.id)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let incoming = links
        .map(|links| {
            links
                .edges
                .iter()
                .filter(|edge| edge.to_page_id == page.id)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    rsx! {
        section { aria_label: "Links",
            h3 { "Links" }
            if snapshot.page_links.loading && links.is_none() {
                p { role: "status", "Loading knowledge" }
            }
            if let Some(error) = snapshot.page_links.error.as_ref() {
                p { role: "alert", "Failed to load the links: {error}" }
            }
            if !outgoing.is_empty() {
                h4 { "Links to" }
                ul {
                    for edge in outgoing.iter() {
                        li { key: "{edge.from_page_id}:{edge.to_page_id}:{edge.kind}",
                            button {
                                onclick: {
                                    let mut dispatch = dispatch.clone();
                                    let id = edge.to_page_id.clone();
                                    move |_| dispatch.open_page(id.clone(), None)
                                },
                                "{edge.to_page_id}"
                            }
                        }
                    }
                }
            }
            if !incoming.is_empty() {
                h4 { "Linked from" }
                ul {
                    for edge in incoming.iter() {
                        li { key: "{edge.from_page_id}:{edge.to_page_id}:{edge.kind}",
                            button {
                                onclick: {
                                    let mut dispatch = dispatch.clone();
                                    let id = edge.from_page_id.clone();
                                    move |_| dispatch.open_page(id.clone(), None)
                                },
                                "{edge.from_page_id}"
                            }
                        }
                    }
                }
            }
            if links.is_some() && outgoing.is_empty() && incoming.is_empty() {
                p { "No links yet." }
            }
        }
    }
}

fn notes_section(snapshot: &Controller, dispatch: Dispatch, view: &KnowledgePageView) -> Element {
    rsx! {
        section { aria_label: "Notes",
            h3 { "Notes" }
            if view.notes.is_empty() {
                p { "No notes yet." }
            }
            ul {
                for note in view.notes.iter() {
                    li { key: "{note.id}",
                        article { aria_label: "Note {note.id}",
                            p { "{note.text}" }
                            if let Some(occurred) = note.when.as_ref() {
                                time { "{occurred}" }
                            }
                        }
                    }
                }
            }
            if view.notes_next_cursor.is_some() {
                button {
                                    onclick: {
                                        let mut dispatch = dispatch.clone();
                                        move |_| {
                                            let work = {
                                                let mut controller = dispatch.state.write();
                                                more_notes(&mut controller)
                                            };
                                            dispatch.request(work);
                                            dispatch.changed();
                                        }
                                    },
                    "Load more notes"
                }
            }
        }
    }
}

fn mentioned_section(view: &KnowledgePageView) -> Element {
    rsx! {
        section { aria_label: "Mentioned in",
            h3 { "Mentioned in" }
            if view.mentioned_by.is_empty() {
                p { "No mentions yet." }
            }
            ul {
                for note in view.mentioned_by.iter() {
                    li { key: "{note.id}", "{note.text}" }
                }
            }
        }
    }
}

fn stamped_section(view: &KnowledgePageView) -> Element {
    let stamped = view
        .notes
        .iter()
        .filter(|note| !note.stamp_scope_ids.is_empty())
        .collect::<Vec<_>>();
    rsx! {
        section { aria_label: "Stamped to",
            h3 { "Stamped to" }
            if stamped.is_empty() {
                p { "No stamped notes yet." }
            }
            ul {
                for note in stamped.iter() {
                    li { key: "{note.id}",
                        "{note.text} ({note.stamp_scope_ids.len()} stamps)"
                    }
                }
            }
        }
    }
}

fn related_section(view: &KnowledgePageView, dispatch: Dispatch) -> Element {
    rsx! {
        section { aria_label: "Pages",
            h3 { "Related pages" }
            if view.related.is_empty() {
                p { "No related pages yet." }
            }
            ul {
                for page in view.related.iter() {
                    li { key: "{page.id}",
                        button {
                            onclick: {
                                let mut dispatch = dispatch.clone();
                                let id = page.id.clone();
                                move |_| dispatch.open_page(id.clone(), None)
                            },
                            "{page.name}"
                        }
                    }
                }
            }
        }
    }
}

fn activity_section(snapshot: &Controller) -> Element {
    rsx! {
        section { aria_label: "Activity",
            h3 { "Activity" }
            if snapshot.activity.loading && snapshot.activity.data.is_none() {
                p { role: "status", "Loading knowledge" }
            }
            if let Some(error) = snapshot.activity.error.as_ref() {
                p { role: "alert", "Failed to load the activity: {error}" }
            }
            ul {
                for event in snapshot.activity.data.iter().flat_map(|data| data.events.iter()) {
                    li { key: "{event.id}",
                        "{event.action} on {event.page_id} at {event.created_at}"
                    }
                }
            }
        }
    }
}
