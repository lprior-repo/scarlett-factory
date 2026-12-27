use std::collections::{HashMap, VecDeque};

use dioxus::prelude::*;

use crate::{
    ErrorNotice, FactoryShellData, api, board_route, board_run_queue,
    card_metadata::CardMetadataEditor,
    card_review::CardReview,
    feed, form_text,
    ui::{Button, Icon, LiveStatus},
};

const PAGE: usize = 50;
const MAX_WINDOW: usize = 999_999;

#[path = "board_start.rs"]
pub(crate) mod board_start;
mod drag;

#[derive(Clone, Debug, PartialEq)]
struct Options {
    query: String,
    sort: String,
    windows: Vec<(String, usize)>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            query: String::new(),
            sort: "recent".into(),
            windows: Vec::new(),
        }
    }
}

impl Options {
    fn show_more(&mut self, phase: &str) {
        if let Some((_, count)) = self.windows.iter_mut().find(|(key, _)| key == phase) {
            *count = count.saturating_add(PAGE).min(MAX_WINDOW);
        } else {
            self.windows.push((phase.into(), PAGE * 2));
        }
    }
}

const LAYOUT_KEY: &str = "scarlett.board.layout";

fn layout_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

fn initial_columns() -> bool {
    layout_storage()
        .and_then(|storage| storage.get_item(LAYOUT_KEY).ok().flatten())
        .as_deref()
        == Some("columns")
}

#[component]
fn BoardLayout(mut columns: Signal<bool>) -> Element {
    rsx! {
        div { class: "segments", role: "group", aria_label: "Work layout",
            for (value, icon, label) in [(false, Icon::List, "List"), (true, Icon::Work, "Board")] {
                button {
                    key: "{label}", r#type: "button", aria_pressed: columns() == value,
                    onclick: move |_| {
                        columns.set(value);
                        if let Some(storage) = layout_storage()
                            && storage.set_item(LAYOUT_KEY, if value { "columns" } else { "list" }).is_err()
                        {
                            tracing::warn!("Could not save board layout");
                        }
                    },
                    {icon.draw()} "{label}"
                }
            }
        }
    }
}

#[component]
pub(super) fn BoardScreen(project_id: String, board_id: String, item: Option<String>) -> Element {
    let mut options = use_signal(Options::default);
    let columns = use_signal(initial_columns);
    let mut create_open = use_signal(|| false);
    let feed::ProjectFeed {
        connected,
        moves: settlements,
        revision: card_refresh,
    } = use_context();
    let mut definition = use_resource(use_reactive!(|project_id, board_id| async move {
        api::board(&project_id, &board_id).await
    }));
    let mut view = use_resource(use_reactive!(|project_id, board_id, item| {
        let options = options();
        async move {
            api::board_view(
                &project_id,
                &board_id,
                &options.query,
                &options.sort,
                item.as_deref(),
                &options.windows,
            )
            .await
        }
    }));
    let mut queue = use_resource(use_reactive!(|project_id| async move {
        board_run_queue::load(&project_id).await
    }));
    use_effect(move || {
        if card_refresh() != 0 {
            view.restart();
            queue.restart();
        }
    });
    let mut queue_expanded = use_signal(|| false);
    use_effect(move || {
        if !matches!(&*queue.read(), Some(Ok(queue)) if queue.has_content())
            && *queue_expanded.peek()
        {
            queue_expanded.set(false);
        }
    });
    let shell = use_context::<FactoryShellData>();
    let refresh = move |_| {
        view.restart();
        queue.restart();
    };
    let drag = drag::use_drag(&project_id, &board_id, settlements, refresh);
    let loaded = definition.read();
    let board = match &*loaded {
        Some(Ok(board)) => board,
        Some(Err(error)) => {
            return rsx! {
                ErrorNotice { message: error.to_string() }
                button { "data-testid": "retry-board", onclick: move |_| definition.restart(), "Retry board" }
            };
        }
        None => return rsx! { p { role: "status", "Loading board…" } },
    };
    let shell = shell.read();
    let catalog = shell
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|(_, catalog)| catalog);
    let queue_result = queue.read();
    let positions = match &*queue_result {
        Some(Ok(queue)) => queue.positions(),
        _ => HashMap::new(),
    };
    rsx! {
        main { class: "board", "data-testid": "factory-board", "data-layout": if columns() { "columns" } else { "list" },
            header { class: "board-header",
                h1 { "{board.name}" }
                LiveStatus { connected: connected() }
                match &*queue_result {
                    Some(Ok(queue)) => board_run_queue::render(&project_id, catalog, queue, queue_expanded),
                    Some(Err(_)) => rsx! {
                        RunQueueFailure {
                            state: queue.state()(),
                            on_retry: move |_| queue.restart(),
                        }
                    },
                    None => rsx! { span { role: "status", "Loading run queue…" } },
                }
                Button { primary: true, icon: Icon::Add, expanded: create_open(), onclick: move |_| create_open.toggle(), "New work item" }
            }
            if let Some(description) = &board.description { p { class: "muted", "{description}" } }
            for problem in &board.problems { p { class: "warning", "{problem}" } }
            CreateCardForm { project_id: project_id.clone(), board_id: board_id.clone(), open: create_open(), current_item: item.clone(),
                on_done: move |_| { create_open.set(false); view.restart(); } }
            BoardToolbar { options, columns }
            match &*view.read() {
                Some(Ok(data)) => render_view(board, data, &project_id, &board_id, item.as_deref(), &positions,
                    ViewActions {
                        show_more: EventHandler::new(move |phase: String| options.write().show_more(&phase)),
                        settlements,
                        card_refresh,
                        refresh: EventHandler::new(refresh),
                        drag,
                    }),
                Some(Err(error)) => rsx! {
                    ErrorNotice { message: error.to_string() }
                    button { "data-testid": "retry-board-view", onclick: move |_| view.restart(), "Retry board view" }
                },
                None => rsx! { p { role: "status", "Loading work items…" } },
            }
        }
    }
}

#[component]
fn BoardToolbar(mut options: Signal<Options>, columns: Signal<bool>) -> Element {
    let sort = options.read().sort.clone();
    let mut search = use_signal(|| options.peek().query.clone());
    rsx! {
        div { class: "board-toolbar",
            form { class: "search-field", role: "search",
                onsubmit: move |event| {
                    event.prevent_default();
                    let mut state = options.write();
                    state.query = search.read().trim().to_owned();
                    state.windows.clear();
                },
                label { class: "visually-hidden", r#for: "board-search", "Search work items" }
                input { id: "board-search", name: "query", r#type: "search", placeholder: "Search work items", maxlength: 200,
                    value: "{search}", oninput: move |event| search.set(event.value())
                }
                button { r#type: "submit", aria_label: "Search", title: "Search", {Icon::Search.draw()} }
                if !options.read().query.is_empty() {
                    button { r#type: "button", aria_label: "Clear search", title: "Clear search",
                        onclick: move |_| {
                            search.write().clear();
                            let mut state = options.write();
                            state.query.clear();
                            state.windows.clear();
                        },
                        {Icon::Cancel.draw()}
                    }
                }
            }
            BoardLayout { columns }
            label { class: "visually-hidden", r#for: "board-sort", "Sort by" }
            select { id: "board-sort", value: "{sort}", onchange: move |event| {
                let mut state = options.write();
                state.sort = event.value();
                state.windows.clear();
            },
                option { value: "recent", "Recent moves" }
                option { value: "recent-mine", "Your recent moves" }
                option { value: "created-newest", "Newest created" }
                option { value: "created-oldest", "Oldest created" }
            }
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Props)]
struct QueueStatusProps {
    state: UseResourceState,
}

#[cfg(test)]
#[component]
fn QueueStatusFixture(props: QueueStatusProps) -> Element {
    rsx! { RunQueueFailure { state: props.state, on_retry: EventHandler::new(|_| {}) } }
}

#[component]
fn RunQueueFailure(state: UseResourceState, on_retry: EventHandler<()>) -> Element {
    let (message, retrying) = match state {
        UseResourceState::Pending => ("Loading run queue…", true),
        UseResourceState::Paused => ("Run queue updates paused", false),
        UseResourceState::Stopped => ("Run queue stopped", false),
        UseResourceState::Ready => ("Run queue unavailable", false),
    };
    rsx! {
        span { role: "status", "{message}" }
        button { r#type: "button", "data-testid": "retry-run-queue", disabled: retrying,
            onclick: move |_| on_retry.call(()), "Retry run queue"
        }
    }
}

#[derive(Clone, Copy)]
struct ViewActions {
    show_more: EventHandler<String>,
    settlements: Signal<VecDeque<feed::Settlement>>,
    card_refresh: Signal<u64>,
    refresh: EventHandler<()>,
    drag: drag::Drag,
}

fn render_view(
    board: &api::Board,
    data: &api::BoardView,
    project: &str,
    board_id: &str,
    item: Option<&str>,
    positions: &HashMap<&str, u64>,
    actions: ViewActions,
) -> Element {
    let cards: HashMap<_, _> = data
        .work_items
        .iter()
        .map(|card| (card.id.as_str(), card))
        .collect();
    match item.and_then(|id| cards.get(id)) {
        Some(card) => {
            let targets = move_targets(board_id, board, &card.stages);
            let reenter = reenter_target(board_id, board, &card.stages);
            rsx! {
                CardDetails { key: "{card.id}", project_id: project.to_string(), board_id: board_id.to_string(),
            card: (**card).clone(), targets, reenter, phases: board.phases.clone(), settlements: actions.settlements,
            card_refresh: (actions.card_refresh)(), on_refresh: actions.refresh } }
        }
        None => rsx! {
            if item.is_some() {
                ErrorNotice { message: "This card is not on the board.".to_string() }
                Link { to: board_route(project, board_id, None), "Back to board" }
            }
            p { class: "board-result-count muted", "{data.matching_total} of {data.board_total} work items" }
            { drag::phases(board, data, &cards, project, board_id, positions, actions) }
        },
    }
}

fn stage_names(stages: &[String], phases: &[api::Phase]) -> String {
    stages
        .iter()
        .map(|stage| {
            phases
                .iter()
                .find(|phase| phase.key == *stage)
                .map_or(stage.as_str(), |phase| phase.name.as_str())
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn phase_kind_label(kind: api::PhaseKind) -> &'static str {
    match kind {
        api::PhaseKind::Resting => "resting",
        api::PhaseKind::Working => "working",
        api::PhaseKind::Terminal => "terminal",
    }
}

pub(super) fn render_queue_badge(position: u64) -> Element {
    rsx! { span { class: "run-queue-badge", "Queued (#{position})" } }
}

fn reenter_target(board_id: &str, board: &api::Board, stages: &[String]) -> Option<api::Phase> {
    if board_id == "review" && board.source == api::BoardSource::Builtin {
        return None;
    }
    let [stage] = stages else {
        return None;
    };
    board
        .phases
        .iter()
        .find(|phase| {
            phase.key == *stage
                && phase.kind == api::PhaseKind::Working
                && phase.runner.as_ref().is_some_and(|runner| {
                    runner
                        .context
                        .as_deref()
                        .is_some_and(|context| matches!(context, "work" | "review"))
                        && runner
                            .skill
                            .as_deref()
                            .is_some_and(|skill| !skill.trim().is_empty())
                })
        })
        .cloned()
}

fn move_targets(board_id: &str, board: &api::Board, stages: &[String]) -> Vec<api::Phase> {
    if board_id == "review" && board.source == api::BoardSource::Builtin {
        return Vec::new();
    }
    let [stage] = stages else {
        return Vec::new();
    };
    let Some(from) = board.phases.iter().find(|phase| phase.key == *stage) else {
        return Vec::new();
    };
    // Mirrors `allowed` in the server's factory-work-item-transition.rs: declared edges are
    // offered, and a working phase with no resting or terminal exit opens those exits too.
    let parks = |phase: &api::Phase| phase.kind != api::PhaseKind::Working;
    let declared: Vec<_> = board
        .phases
        .iter()
        .filter(|target| {
            target.key != *stage
                && from
                    .next_phases
                    .as_ref()
                    .map_or(from.kind != api::PhaseKind::Terminal, |next| {
                        next.contains(&target.key)
                    })
        })
        .cloned()
        .collect();
    if from.kind == api::PhaseKind::Working && !declared.iter().any(parks) {
        return board
            .phases
            .iter()
            .filter(|target| {
                target.key != *stage
                    && (parks(target) || declared.iter().any(|item| item.key == target.key))
            })
            .cloned()
            .collect();
    }
    declared
}

#[component]
fn CreateCardForm(
    project_id: String,
    board_id: String,
    open: bool,
    current_item: Option<String>,
    on_done: EventHandler<()>,
) -> Element {
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let mut title = use_signal(String::new);
    let mut description = use_signal(String::new);
    let mut created = use_signal(|| None::<String>);
    use_effect(use_reactive!(|current_item| {
        if current_item.is_some() && current_item == *created.peek() {
            created.set(None);
        }
    }));
    if !open {
        return rsx! {
            if let Some(id) = created() {
                p { class: "actions board-move-status", role: "status", "Work item created. "
                    Link { to: board_route(&project_id, &board_id, Some(id)), "Open new work item" }
                    button { onclick: move |_| created.set(None), "Dismiss" }
                }
            }
        };
    }
    rsx! {
        form { class: "card-editor",
            oninput: move |_| {
                created.set(None);
                error.set(None);
            },
            onsubmit: move |event| {
                event.prevent_default();
                let project_id = project_id.clone();
                let board_id = board_id.clone();
                async move {
                    if busy() { return; }
                    if let Err(message) = crate::card_metadata::validate(&title.peek(), &description.peek()) { error.set(Some(message)); return; }
                    busy.set(true);
                    error.set(None);
                    let result = api::create_card(&project_id, &board_id, &title(), &description()).await;
                    busy.set(false);
                    match result {
                        Ok(card) => {
                            created.set(Some(card.id));
                            title.write().clear();
                            description.write().clear();
                            on_done.call(());
                        }
                        Err(failure) => error.set(Some(failure.to_string())),
                    }
                }
            },
            label { r#for: "new-card-title", "Title" }
            input { id: "new-card-title", name: "title", required: true, disabled: busy(),
                value: "{title}", oninput: move |event| title.set(event.value()) }
            label { r#for: "new-card-description", "Description" }
            textarea { id: "new-card-description", name: "description", disabled: busy(),
                value: "{description}", oninput: move |event| description.set(event.value()) }
            Button { primary: true, submit: true, disabled: busy(), "Create work item" }
            if let Some(message) = error() { ErrorNotice { message } }
        }
    }
}

#[derive(Clone, PartialEq)]
enum MoveStatus {
    Ready,
    Sending,
    Waiting(String),
    Moved,
    Failed(String),
}

async fn submit_move(
    project: &str,
    board: &str,
    item: &(String, u64),
    stage: &str,
    reenter: bool,
) -> MoveStatus {
    match api::move_card(project, board, &item.0, item.1, stage, reenter).await {
        Ok(api::MoveResponse::Settled { result }) => move_status(&result),
        Ok(api::MoveResponse::Pending { input_id }) => MoveStatus::Waiting(input_id),
        Err(error) => MoveStatus::Failed(error.to_string()),
    }
}

fn move_status(result: &api::MoveResult) -> MoveStatus {
    if result.status == "accepted" {
        MoveStatus::Moved
    } else {
        MoveStatus::Failed(
            result
                .reason
                .as_ref()
                .or(result.code.as_ref())
                .cloned()
                .unwrap_or_else(|| "The move was rejected".into()),
        )
    }
}

#[component]
fn CardDetails(
    project_id: String,
    board_id: String,
    card: ReadSignal<api::Card>,
    targets: ReadSignal<Vec<api::Phase>>,
    reenter: Option<api::Phase>,
    phases: Vec<api::Phase>,
    settlements: Signal<VecDeque<feed::Settlement>>,
    card_refresh: u64,
    on_refresh: EventHandler<()>,
) -> Element {
    let mut status = use_signal(|| MoveStatus::Ready);
    let mut deleted = use_signal(|| false);
    let navigator = use_navigator();
    let project = project_id.clone();
    let board = board_id.clone();
    let on_deleted = move |_| {
        deleted.set(true);
        navigator.replace(board_route(&project, &board, None));
        on_refresh.call(());
    };
    use_effect(move || {
        if let MoveStatus::Waiting(id) = status() {
            let next = settlements
                .read()
                .iter()
                .find(|event| event.input_id == id)
                .map(|event| move_status(&event.result));
            if let Some(next) = next {
                status.set(next);
            }
        }
    });
    if deleted() {
        return rsx! {};
    }
    let submitting = matches!(status(), MoveStatus::Sending | MoveStatus::Waiting(_));
    let stage = stage_names(&card.read().stages, &phases);
    rsx! {
        article { class: "card-detail", "data-testid": "card-detail",
            Link { to: board_route(&project_id, &board_id, None), "Back to board" }
            h2 { "{card.read().title}" }
            p { class: "muted", "Stage: {stage}" }
            CardReview { card }
            if let Some(description) = &card.read().description { p { class: "description", "{description}" } }
            board_start::StartWork {
                project_id: project_id.clone(), card: card.read().clone(), phases: phases.clone(),
                refresh: card_refresh,
            }
            CardMetadataEditor {
                project_id: project_id.clone(), work_item_id: card.read().id.clone(),
                refresh: card_refresh, on_saved: move |_| on_refresh.call(()), on_item: move |_| {},
                on_deleted,
            }
            if card.read().stages.len() != 1 {
                p { class: "muted", "Moving a work item requires a single active stage." }
            } else if !targets.read().is_empty() || reenter.is_some() {
                MoveForm { project_id, board_id, card, targets, reenter, status, on_refresh, submitting }
            }
            match status() {
                MoveStatus::Failed(message) => rsx! { ErrorNotice { message } },
                MoveStatus::Sending => rsx! { p { role: "status", "Sending move…" } },
                MoveStatus::Waiting(_) => rsx! { p { role: "status", "Waiting for Factory to settle the move…" } },
                MoveStatus::Moved => rsx! { p { role: "status", "Work item moved" } },
                MoveStatus::Ready => rsx! {},
            }
        }
    }
}

#[component]
fn MoveForm(
    project_id: String,
    board_id: String,
    card: ReadSignal<api::Card>,
    targets: ReadSignal<Vec<api::Phase>>,
    reenter: ReadSignal<Option<api::Phase>>,
    mut status: Signal<MoveStatus>,
    on_refresh: EventHandler<()>,
    submitting: bool,
) -> Element {
    rsx! {
        form { class: "move-form",
            onsubmit: move |event| {
                event.prevent_default();
                let project_id = project_id.clone();
                let board_id = board_id.clone();
                async move {
                    if matches!(status(), MoveStatus::Sending | MoveStatus::Waiting(_)) { return; }
                    let Some(stage) = form_text(&event, "phase").filter(|value| !value.is_empty()) else { return; };
                    let reenter = reenter.read().as_ref().is_some_and(|phase| phase.key == stage);
                    status.set(MoveStatus::Sending);
                    let item = card.with(|c| (c.id.clone(), c.revision));
                    status.set(submit_move(&project_id, &board_id, &item, &stage, reenter).await);
                    on_refresh.call(());
                }
            },
            label { r#for: "move-phase", "Move to" }
            select { id: "move-phase", name: "phase", required: true, disabled: submitting,
                option { value: "", selected: true, disabled: true, "Select a stage" }
                for target in targets.read().iter() { option { key: "{target.key}", value: "{target.key}", "{target.name}" } }
                if let Some(target) = reenter.read().as_ref() { option { key: "reenter-{target.key}", value: "{target.key}", "Re-enter {target.name}" } }
            }
            Button { primary: true, submit: true, disabled: submitting, "Move work item" }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};

    use dioxus::{
        core::{DynamicNode, NoOpMutations, TemplateNode},
        prelude::*,
    };
    use serde_json::{from_value, json};

    use super::{QueueStatusFixture, QueueStatusProps, ViewActions, render_view};
    use crate::card_metadata::Drafts;

    #[derive(Clone, Debug, PartialEq, Routable)]
    enum TestRoute {
        #[route("/")]
        FixtureCard {},
    }

    #[component]
    fn FixtureCard() -> Element {
        let (board_id, source) = use_context::<(&'static str, &'static str)>();
        use_context_provider(|| Signal::new(Drafts::new()));
        let (stage, kind, target, target_name) = if board_id == "review" {
            ("review", "working", "intake", "Intake")
        } else {
            ("intake", "resting", "planning", "Planning")
        };
        let board = from_value(json!({
            "source": source, "name": "Fixture board", "problems": [],
            "phases": [
                { "key": stage, "name": stage, "kind": kind, "nextPhases": [target] },
                { "key": target, "name": target_name, "kind": "resting" }
            ]
        }))
        .unwrap();
        let view = from_value(json!({
            "phases": [], "boardTotal": 1, "matchingTotal": 1,
            "workItems": [{ "id": "card", "title": "Fixture card", "stages": [stage], "revision": 1 }]
        }))
        .unwrap();
        render_view(
            &board,
            &view,
            "project",
            board_id,
            Some("card"),
            &HashMap::new(),
            ViewActions {
                show_more: EventHandler::new(|_| {}),
                settlements: use_signal(VecDeque::new),
                card_refresh: use_signal(|| 0),
                refresh: EventHandler::new(|_| {}),
                drag: super::drag::use_drag("project", board_id, use_signal(VecDeque::new), |_| {}),
            },
        )
    }

    fn renders_text(dom: &VirtualDom, expected: &str) -> bool {
        let root = dom.base_scope().root_node();
        let mut nodes: Vec<_> = root
            .template
            .roots
            .iter()
            .map(|node| (root, node))
            .collect();
        while let Some((vnode, node)) = nodes.pop() {
            match node {
                TemplateNode::Text { text } if *text == expected => return true,
                TemplateNode::Text { .. } => {}
                TemplateNode::Element { children, .. } => {
                    nodes.extend(children.iter().map(|node| (vnode, node)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(text) if text.value == expected => return true,
                    DynamicNode::Text(_) | DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().flat_map(|child| {
                            child.template.roots.iter().map(move |node| (child, node))
                        }))
                    }
                    DynamicNode::Component(component) => {
                        let child = component
                            .mounted_scope(*id, vnode, dom)
                            .unwrap()
                            .root_node();
                        nodes.extend(child.template.roots.iter().map(|node| (child, node)));
                    }
                },
            }
        }
        false
    }

    fn rendered_fixture(state: UseResourceState) -> VirtualDom {
        let mut dom = VirtualDom::new_with_props(QueueStatusFixture, QueueStatusProps { state });
        dom.rebuild(&mut NoOpMutations);
        dom
    }

    #[derive(Clone, Copy, Debug, PartialEq, Props)]
    struct QueueBadgesProps {
        positions: [u64; 2],
    }

    #[component]
    fn QueueBadgesFixture(props: QueueBadgesProps) -> Element {
        let [first, second] = props.positions;
        rsx! {
            div {
                { super::render_queue_badge(first) }
                { super::render_queue_badge(second) }
            }
        }
    }

    #[test]
    fn queue_badges_render_matching_positions() {
        let mut dom =
            VirtualDom::new_with_props(QueueBadgesFixture, QueueBadgesProps { positions: [1, 2] });
        dom.rebuild(&mut NoOpMutations);
        let text = rendered_strings(&dom);
        assert!(text.iter().any(|value| value == "Queued (#1)"));
        assert!(text.iter().any(|value| value == "Queued (#2)"));
        assert_eq!(
            find_element(&dom, "span", Some("run-queue-badge"), None),
            Some((None, None))
        );
    }

    fn find_element(
        dom: &VirtualDom,
        tag: &str,
        class: Option<&str>,
        role: Option<&str>,
    ) -> Option<(Option<String>, Option<bool>)> {
        let root = dom.base_scope().root_node();
        let mut nodes = root
            .template
            .roots
            .iter()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        while let Some((vnode, template)) = nodes.pop() {
            match template {
                TemplateNode::Element {
                    tag: element_tag,
                    attrs,
                    children,
                    ..
                } => {
                    let static_value = |name: &str| {
                        attrs.iter().find_map(|attribute| match attribute {
                            dioxus::core::TemplateAttribute::Static {
                                name: attr_name,
                                value,
                                ..
                            } if *attr_name == name => Some((*value).to_owned()),
                            _ => None,
                        })
                    };
                    let dynamic_value = |name: &str| {
                        vnode.dynamic_attrs.iter().flatten().find_map(|attribute| {
                            (attribute.name == name)
                                .then(|| match &attribute.value {
                                    dioxus::core::AttributeValue::Text(value) => {
                                        Some(value.clone())
                                    }
                                    _ => None,
                                })
                                .flatten()
                        })
                    };
                    let actual_class = static_value("class").or_else(|| dynamic_value("class"));
                    let actual_role = static_value("role").or_else(|| dynamic_value("role"));
                    let class_matches =
                        class.is_none_or(|expected| actual_class.as_deref() == Some(expected));
                    let role_matches =
                        role.is_none_or(|expected| actual_role.as_deref() == Some(expected));
                    if *element_tag == tag && class_matches && role_matches {
                        let label =
                            static_value("aria-label").or_else(|| dynamic_value("aria-label"));
                        let disabled = vnode.dynamic_attrs.iter().flatten().find_map(|attribute| {
                            (attribute.name == "disabled")
                                .then(|| match attribute.value {
                                    dioxus::core::AttributeValue::Bool(value) => Some(value),
                                    _ => None,
                                })
                                .flatten()
                        });
                        return Some((label, disabled));
                    }
                    nodes.extend(children.iter().map(|child| (vnode, child)));
                }
                TemplateNode::Text { .. } => {}
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(_) | DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().flat_map(|child| {
                            child
                                .template
                                .roots
                                .iter()
                                .map(move |template| (child, template))
                        }))
                    }
                    DynamicNode::Component(component) => {
                        if let Some(child) = component.mounted_scope(*id, vnode, dom) {
                            let child = child.root_node();
                            nodes.extend(
                                child
                                    .template
                                    .roots
                                    .iter()
                                    .map(|template| (child, template)),
                            );
                        }
                    }
                },
            }
        }
        None
    }

    fn rendered_strings(dom: &VirtualDom) -> Vec<String> {
        let root = dom.base_scope().root_node();
        let mut nodes = root
            .template
            .roots
            .iter()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        let mut strings = Vec::new();
        while let Some((vnode, node)) = nodes.pop() {
            match node {
                TemplateNode::Text { text } => strings.push((*text).to_owned()),
                TemplateNode::Element { children, .. } => {
                    nodes.extend(children.iter().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(text) => strings.push(text.value.clone()),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().flat_map(|child| {
                            child.template.roots.iter().map(move |node| (child, node))
                        }))
                    }
                    DynamicNode::Component(component) => {
                        if let Some(child) = component.mounted_scope(*id, vnode, dom) {
                            let child = child.root_node();
                            nodes.extend(child.template.roots.iter().map(|node| (child, node)));
                        }
                    }
                },
            }
        }
        strings
    }

    #[test]
    fn queue_status_distinguishes_pending_paused_stopped_and_failed_states() {
        let cases = [
            (UseResourceState::Pending, "Loading run queue…", true),
            (UseResourceState::Paused, "Run queue updates paused", false),
            (UseResourceState::Stopped, "Run queue stopped", false),
            (UseResourceState::Ready, "Run queue unavailable", false),
        ];
        for (state, expected, disabled) in cases {
            let dom = rendered_fixture(state);
            let strings = rendered_strings(&dom);
            assert!(strings.iter().any(|value| value == expected));
            assert!(find_element(&dom, "button", Some("run-queue-trigger"), None).is_none());
            assert!(find_element(&dom, "span", None, Some("status")).is_some());
            let retry = find_element(&dom, "button", None, None);
            assert_eq!(
                retry.and_then(|(_, is_disabled)| is_disabled),
                Some(disabled)
            );
        }
    }

    #[test]
    fn move_targets_offer_only_the_moves_the_server_accepts() {
        let targets = |kind: &str, next: serde_json::Value| {
            let board: crate::api::Board = from_value(json!({
                "name": "Work", "problems": [], "source": "builtin", "phases": [
                    { "key": "from", "name": "From", "kind": kind, "nextPhases": next },
                    { "key": "intake", "name": "Intake", "kind": "resting" },
                    { "key": "execute", "name": "Building", "kind": "working" },
                    { "key": "done", "name": "Done", "kind": "terminal" }
                ]
            }))
            .unwrap();
            super::move_targets("work", &board, &["from".to_owned()])
                .into_iter()
                .map(|phase| phase.key)
                .collect::<Vec<_>>()
        };
        for (kind, next, expected) in [
            (
                "resting",
                json!(["execute", "done"]),
                vec!["execute", "done"],
            ),
            ("resting", json!([]), vec![]),
            (
                "working",
                json!(["execute", "done"]),
                vec!["execute", "done"],
            ),
            (
                "working",
                json!(["execute"]),
                vec!["intake", "execute", "done"],
            ),
            ("working", json!([]), vec!["intake", "done"]),
            ("working", json!(null), vec!["intake", "execute", "done"]),
            (
                "terminal",
                json!(["intake", "execute"]),
                vec!["intake", "execute"],
            ),
            ("terminal", json!(null), vec![]),
        ] {
            assert_eq!(targets(kind, next.clone()), expected, "{kind} {next}");
        }
    }

    #[test]
    fn reenter_target_offers_only_a_runnable_current_working_stage() {
        let board = |source: &str, kind: &str, runner: serde_json::Value| {
            from_value::<crate::api::Board>(json!({
                "name": "Work", "problems": [], "source": source, "phases": [
                    { "key": "review", "name": "Review", "kind": kind, "runner": runner }
                ]
            }))
            .unwrap()
        };
        let runnable = json!({ "context": "review", "skill": "factory-review" });
        for (board_id, source, kind, runner, expected) in [
            (
                "work",
                "builtin",
                "working",
                runnable.clone(),
                Some("review"),
            ),
            ("work", "stored", "resting", runnable.clone(), None),
            ("work", "stored", "working", json!(null), None),
            (
                "work",
                "stored",
                "working",
                json!({ "context": "review", "skill": "  " }),
                None,
            ),
            (
                "work",
                "stored",
                "working",
                json!({ "context": "", "skill": "factory-review" }),
                None,
            ),
            (
                "work",
                "stored",
                "working",
                json!({ "context": "plan", "skill": "factory-plan" }),
                None,
            ),
            ("review", "builtin", "working", runnable, None),
        ] {
            let board = board(source, kind, runner.clone());
            let target = super::reenter_target(board_id, &board, &["review".to_owned()]);
            assert_eq!(
                target.as_ref().map(|phase| phase.key.as_str()),
                expected,
                "{board_id} {source} {kind} {runner}"
            );
        }
        let board = board(
            "stored",
            "working",
            json!({ "context": "review", "skill": "factory-review" }),
        );
        assert!(super::reenter_target("work", &board, &[]).is_none());
        assert!(
            super::reenter_target("work", &board, &["review".to_owned(), "done".to_owned()])
                .is_none()
        );
    }

    #[test]
    fn card_move_form_is_hidden_only_on_synthesized_review() {
        for (board_id, source, destination) in [
            ("review", "builtin", None),
            ("review", "stored", Some("Intake")),
            ("work", "builtin", Some("Planning")),
        ] {
            let mut dom = VirtualDom::new(|| rsx! { Router::<TestRoute> {} })
                .with_root_context((board_id, source));
            dom.rebuild(&mut NoOpMutations);

            let case = format!("{board_id} ({source})");
            assert!(
                renders_text(&dom, "Fixture card"),
                "{case}: card did not render"
            );
            for label in ["Move to", "Move work item"] {
                assert_eq!(
                    renders_text(&dom, label),
                    destination.is_some(),
                    "{case}: {label}"
                );
            }
            if let Some(destination) = destination {
                assert!(
                    renders_text(&dom, destination),
                    "{case}: destination did not render"
                );
            }
        }
    }
}
