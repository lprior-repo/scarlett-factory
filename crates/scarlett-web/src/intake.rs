use std::rc::Rc;

use crate::api::{PROJECTS, encode};
use dioxus::prelude::*;
use gloo_net::http::{Request, RequestBuilder, Response};
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, IgnoredAny},
};

use crate::{
    ErrorNotice,
    api::{self, ApiError},
    form_text, intake_focus, intake_history, intake_test,
};

#[path = "intake_retest.rs"]
mod retest;

const NAME_MAX: usize = 120;
const LEGACY_EVENT: &str = "work_item.created";
pub(super) const STATUS_EVENTS: [&str; 11] = [
    "work_item.opened",
    "work_item.reopened",
    "work_item.updated",
    "work_item.closed",
    "pull_request.opened",
    "pull_request.reopened",
    "pull_request.updated",
    "pull_request.synchronized",
    "pull_request.review_requested",
    "pull_request.merged",
    "pull_request.closed",
];

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct RouteList {
    intake_routes: Vec<IntakeRoute>,
    can_edit: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct IntakeOrder {
    boards: Vec<BoardName>,
    origin: String,
    evaluator: String,
    comparison: OrderComparison,
    can_edit: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct OrderComparison {
    compared: u32,
    differing: u32,
    not_routed: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct BoardName {
    board_key: String,
    name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct IntakeRoute {
    id: String,
    name: String,
    enabled: bool,
    position: i64,
    revision: i64,
    when: Option<serde_json::Value>,
    target: Target,
    on: Vec<String>,
    problems: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Target {
    board_key: String,
    phase_key: Option<String>,
    move_to_board_key: Option<String>,
    #[serde(default)]
    join_closed_issue: bool,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NewRoute<'a> {
    name: &'a str,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<&'a serde_json::Value>,
    target: NewTarget<'a>,
    on: &'a [&'a str],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NewTarget<'a> {
    board_key: &'a str,
    phase_key: Option<&'a str>,
    move_to_board_key: Option<&'a str>,
    join_closed_issue: bool,
    #[serde(flatten)]
    extra: &'a serde_json::Map<String, serde_json::Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RoutePatch<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<&'a serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<NewTarget<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    on: Option<&'a [&'a str]>,
    expected_revision: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReorderBody<'a> {
    board_key: &'a str,
    ids: &'a [String],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BoardOrderBody<'a> {
    board_keys: &'a [String],
}

fn takes_event(route: &IntakeRoute, event: &str) -> bool {
    route.on.iter().any(|on| on == event)
        || (matches!(event, "work_item.opened" | "pull_request.opened")
            && route.on.iter().any(|on| on == LEGACY_EVENT))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    event: &'static str,
    place: usize,
    count: usize,
}

fn placements(ordered: &[&IntakeRoute], route: &IntakeRoute) -> Vec<Placement> {
    STATUS_EVENTS
        .iter()
        .copied()
        .filter(|&event| takes_event(route, event))
        .filter_map(|event| {
            let group: Vec<&str> = ordered
                .iter()
                .copied()
                .filter(|other| takes_event(other, event))
                .map(|other| other.id.as_str())
                .collect();
            let place = group.iter().position(|id| *id == route.id)?;
            (group.len() > 1).then_some(Placement {
                event,
                place,
                count: group.len(),
            })
        })
        .collect()
}

fn reorder_ids(ordered: &[&IntakeRoute], event: &str, from: usize, to: usize) -> Vec<String> {
    let slots: Vec<usize> = ordered
        .iter()
        .enumerate()
        .filter(|(_, route)| takes_event(route, event))
        .map(|(slot, _)| slot)
        .collect();
    let mut group: Vec<String> = slots.iter().map(|&slot| ordered[slot].id.clone()).collect();
    let moved = group.remove(from);
    group.insert(to, moved);
    let mut ids: Vec<String> = ordered.iter().map(|route| route.id.clone()).collect();
    for (slot, id) in slots.into_iter().zip(group) {
        ids[slot] = id;
    }
    ids
}

fn in_order(routes: &[IntakeRoute]) -> Vec<&IntakeRoute> {
    let mut ordered: Vec<&IntakeRoute> = routes.iter().collect();
    ordered.sort_by_key(|route| route.position);
    ordered
}


fn target_label(target: &Target) -> String {
    let phase = target
        .phase_key
        .as_deref()
        .map_or(String::new(), |phase| format!(" / {phase}"));
    let moved = target
        .move_to_board_key
        .as_deref()
        .map_or(String::new(), |board| format!(", then moves to {board}"));
    format!("{}{phase}{moved}", target.board_key)
}

fn routes_url(project: &str) -> String {
    format!("{PROJECTS}/{}/intake-routes", encode(project))
}

fn route_url(project: &str, id: &str) -> String {
    format!("{}/{}", routes_url(project), encode(id))
}

#[path = "intake/conditions.rs"]
mod conditions;
#[path = "intake/rule_editor.rs"]
mod rule_editor;
use conditions::{condition_group_editable, condition_group_operator, condition_drafts, conditions_match};
use rule_editor::RuleForm;


#[derive(Deserialize)]
struct Failure {
    message: Option<String>,
    error: Option<String>,
}

async fn checked(request: Result<Request, gloo_net::Error>) -> Result<Response, ApiError> {
    let response = request?.send().await?;
    if response.ok() {
        return Ok(response);
    }
    let status = response.status();
    let message = response
        .json::<Failure>()
        .await
        .ok()
        .and_then(|failure| failure.message.or(failure.error));
    Err(ApiError::Http { status, message })
}

async fn send<T: DeserializeOwned>(
    request: Result<Request, gloo_net::Error>,
) -> Result<T, ApiError> {
    Ok(checked(request).await?.json().await?)
}

fn json_request(builder: RequestBuilder) -> RequestBuilder {
    builder.header("accept", "application/json")
}

async fn load_boards(project: String) -> Result<IntakeOrder, ApiError> {
    let url = format!("{PROJECTS}/{}/intake-order", encode(&project));
    api::get(&url).await
}

async fn load_routes(project: String, board: String) -> Result<Rc<RouteList>, ApiError> {
    let url = format!("{}?boardKey={}", routes_url(&project), encode(&board));
    api::get(&url).await.map(Rc::new)
}

async fn create_route(project: &str, body: &NewRoute<'_>) -> Result<(), ApiError> {
    let request = json_request(Request::post(&routes_url(project))).json(body);
    send::<IgnoredAny>(request).await.map(drop)
}

async fn update_route(project: &str, id: &str, patch: &RoutePatch<'_>) -> Result<(), ApiError> {
    let request = json_request(Request::patch(&route_url(project, id))).json(patch);
    send::<IgnoredAny>(request).await.map(drop)
}

async fn delete_route(project: &str, id: &str, revision: i64) -> Result<(), ApiError> {
    let url = format!("{}?expectedRevision={revision}", route_url(project, id));
    checked(json_request(Request::delete(&url)).build())
        .await
        .map(drop)
}

async fn reorder_routes(project: &str, board: &str, ids: &[String]) -> Result<(), ApiError> {
    let url = format!("{}/reorder", routes_url(project));
    let request = json_request(Request::post(&url)).json(&ReorderBody {
        board_key: board,
        ids,
    });
    send::<IgnoredAny>(request).await.map(drop)
}

async fn save_board_order(project: &str, board_keys: &[String]) -> Result<(), ApiError> {
    let url = format!("{PROJECTS}/{}/intake-order", encode(project));
    let request = json_request(Request::put(&url)).json(&BoardOrderBody { board_keys });
    send::<IgnoredAny>(request).await.map(drop)
}

#[component]
pub(super) fn IntakePage(
    project_id: String,
    board_id: String,
    test: Option<String>,
    rule: Option<String>,
    fragment: String,
) -> Element {
    let navigator = use_navigator();
    let show_not_routed = fragment == intake_history::NOT_ROUTED_ANCHOR;
    let navigate = {
        let (project, board, fragment) = (project_id.clone(), board_id.clone(), fragment.clone());
        EventHandler::new(move |input: Option<String>| {
            navigator.push(intake_focus(
                &project,
                &board,
                input,
                None,
                fragment.clone(),
            ));
        })
    };
    let on_edit = {
        let project = project_id.clone();
        let test = test.clone();
        let fragment = fragment.clone();
        EventHandler::new(move |(board, rule): (String, String)| {
            navigator.push(intake_focus(
                &project,
                &board,
                test.clone(),
                Some(rule),
                fragment.clone(),
            ));
        })
    };
    let on_board_change = {
        let project = project_id.clone();
        let test = test.clone();
        let fragment = fragment.clone();
        EventHandler::new(move |board: String| {
            navigator.push(intake_focus(
                &project,
                &board,
                test.clone(),
                None,
                fragment.clone(),
            ));
        })
    };
    rsx! {
        main { class: "intake", "data-testid": "intake-page",
            IntakeRules {
                key: "{project_id}/{board_id}", project_id: project_id.clone(), board_id,
                test, rule, navigate, on_edit, on_board_change,
            }
            intake_history::IntakeHistory {
                key: "{project_id}", project_id, show_not_routed,
                on_test: move |id| navigate.call(Some(id)),
            }
        }
    }
}

type Routes = Resource<Result<(String, Rc<RouteList>), ApiError>>;

#[component]
fn IntakeRules(
    project_id: String,
    board_id: String,
    test: Option<String>,
    rule: Option<String>,
    navigate: EventHandler<Option<String>>,
    on_edit: EventHandler<(String, String)>,
    on_board_change: EventHandler<String>,
) -> Element {
    let mut drafting = use_signal(|| false);
    let mut notice = use_signal(|| None::<String>);
    let mut deleted = use_signal(|| None::<String>);
    let mut reordering = use_signal(|| false);
    let order_saved = use_signal(|| false);
    let mut boards = use_resource(use_reactive!(|project_id| load_boards(project_id)));
    let routed_project = project_id.clone();
    let routed_board = board_id.clone();
    let mut routes = use_resource(use_reactive!(|(routed_project, routed_board)| {
        let requested_board = routed_board.clone();
        async move {
            load_routes(routed_project, requested_board.clone())
                .await
                .map(|list| (requested_board, list))
        }
    }));
    let refresh = EventHandler::new(move |()| routes.restart());
    let refresh_boards = EventHandler::new(move |()| boards.restart());

    let current = board_id.clone();
    let (order, list) = match (&*boards.read(), &*routes.read()) {
        (Some(Ok(order)), Some(Ok((board, list)))) if *board == current => {
            (order.clone(), list.clone())
        }
        (Some(Err(error)), _) | (_, Some(Err(error))) => {
            return rsx! { ErrorNotice { message: error.to_string() } };
        }
        _ => return rsx! { p { role: "status", "Loading intake rules…" } },
    };
    let board_known = order.boards.iter().any(|board| board.board_key == current);
    let rules = in_order(&list.intake_routes);
    let routes_to_move = Rc::clone(&list);
    let on_move = {
        let (project, board) = (project_id.clone(), current.clone());
        EventHandler::new(move |(event, from, to): (&'static str, usize, usize)| {
            let ordered_routes = in_order(&routes_to_move.intake_routes);
            let ids = reorder_ids(&ordered_routes, event, from, to);
            reordering.set(true);
            let (project, board) = (project.clone(), board.clone());
            spawn(async move {
                let outcome = reorder_routes(&project, &board, &ids).await;
                reordering.set(false);
                match outcome {
                    Ok(()) => {
                        notice.set(None);
                        refresh.call(());
                    }
                    Err(error) => notice.set(Some(error.to_string())),
                }
            });
        })
    };
    let placed: Vec<Vec<Placement>> = rules
        .iter()
        .map(|route| {
            if list.can_edit {
                placements(&rules, route)
            } else {
                Vec::new()
            }
        })
        .collect();
    let retest = rule.as_ref().and_then(|id| {
        test.as_ref().map(|subject| retest::Subject {
            rule_id: id.clone(),
            board_key: current.clone(),
            subject: subject.clone(),
            saved: Rc::clone(&list),
            on_back: navigate,
        })
    });
    rsx! {
        section { aria_label: "Intake rules",
            header { class: "intake-header",
                h1 { "Intake routing" }
                if list.can_edit {
                    crate::ui::Button { primary: true, icon: crate::ui::Icon::Add, test_id: "intake-new-rule",
                        onclick: move |_| drafting.toggle(), "New rule" }
                }
            }
            intake_test::Tester {
                project_id: project_id.clone(), subject: test, can_edit: list.can_edit,
                on_test: move |value| navigate.call(Some(value)), on_edit,
                on_close: move |()| navigate.call(None),
            }
            label { r#for: "intake-board", "Board" }
            select { id: "intake-board", "data-testid": "intake-board-filter",
                value: current.clone(),
                onchange: move |event: Event<FormData>| on_board_change.call(event.value()),
                for board in &order.boards {
                    option { key: "{board.board_key}", value: "{board.board_key}",
                        selected: current == board.board_key, "{board.name}" }
                }
            }
            if !board_known {
                p { class: "warning", role: "alert",
                    "The selected board is not in this project's intake order." }
            }
            BoardOrder { project_id: project_id.clone(), order, notice,
                saved: order_saved, refresh: refresh_boards }
            if drafting() {
                RuleForm { project_id: project_id.clone(), board_key: current.clone(), refresh,
                    notice, on_done: move |()| drafting.set(false) }
            }
            if let Some(message) = notice() { ErrorNotice { message } }
            if let Some(name) = deleted() { p { role: "status", "Deleted “{name}”" } }
            if order_saved() { p { role: "status", "Intake order saved." } }
            h2 { "Routing rules" }
            if rules.is_empty() { p { class: "muted", "No intake rules route to this board." } }
            ol { class: "intake-routes", "data-testid": "intake-routes",
                for (route, places) in rules.into_iter().zip(placed) {
                    RouteRow {
                        key: "{route.id}-{rule:?}",
                        project_id: project_id.clone(),
                        route: route.clone(),
                        can_edit: list.can_edit,
                        focused: rule.as_deref() == Some(route.id.as_str()),
                        retest: retest.as_ref().filter(|test| test.rule_id == route.id).cloned(),
                        placements: places,
                        moving: reordering(),
                        on_move,
                        notice,
                        on_deleted: move |name| deleted.set(Some(name)),
                        routes,
                    }
                }
            }
        }
    }
}

#[component]
fn BoardOrder(
    project_id: String,
    order: IntakeOrder,
    mut notice: Signal<Option<String>>,
    mut saved: Signal<bool>,
    refresh: EventHandler<()>,
) -> Element {
    let IntakeOrder {
        boards,
        can_edit,
        origin,
        evaluator,
        comparison,
    } = order;
    let mut draft = use_signal(|| boards.clone());
    use_effect(use_reactive!(|boards| draft.set(boards)));
    let mut saving = use_signal(|| false);
    let items = draft();
    let board_count = items.len();
    let sortable = can_edit && board_count > 1;
    let changed = items
        .iter()
        .map(|board| &board.board_key)
        .ne(boards.iter().map(|board| &board.board_key));
    let mut move_board = move |from: usize, to: usize| {
        let mut order = draft.write();
        let moved = order.remove(from);
        order.insert(to, moved);
    };
    let mut save_order = {
        let project = project_id.clone();
        move || {
            let board_keys: Vec<String> = draft
                .read()
                .iter()
                .map(|board| board.board_key.clone())
                .collect();
            saving.set(true);
            saved.set(false);
            let project = project.clone();
            spawn(async move {
                let outcome = save_board_order(&project, &board_keys).await;
                saving.set(false);
                match outcome {
                    Ok(()) => {
                        notice.set(None);
                        saved.set(true);
                        refresh.call(());
                    }
                    Err(error) => notice.set(Some(error.to_string())),
                }
            });
        }
    };
    let mut discard = {
        let original = boards.clone();
        move || draft.set(original.clone())
    };
    rsx! {
        section { class: "intake-board-order", "data-testid": "intake-board-order",
            h2 { "Board order" }
            OrderStatus {
                derived: origin == "derived",
                uses_route_list: evaluator == "route-list",
                comparison,
                changed,
            }
            ol { class: "intake-boards", "data-testid": "intake-board-order-list",
                for (index, board) in items.into_iter().enumerate() {
                    li { key: "{board.board_key}", class: "intake-board", "data-testid": "intake-board-row",
                        span { class: "intake-order", "{index + 1}." }
                        strong { "{board.name}" }
                        if sortable {
                            button { r#type: "button", disabled: saving() || index == 0,
                                onclick: move |_| move_board(index, index - 1), "Check earlier" }
                            button { r#type: "button", disabled: saving() || index + 1 == board_count,
                                onclick: move |_| move_board(index, index + 1), "Check later" }
                        }
                    }
                }
            }
            if can_edit && changed {
                div { class: "intake-order-bar", "data-testid": "intake-order-bar",
                    button { r#type: "button", disabled: saving(), onclick: move |_| save_order(), "Save order" }
                    button { r#type: "button", disabled: saving(), onclick: move |_| discard(), "Discard" }
                }
            }
        }
    }
}

#[component]
fn OrderStatus(
    derived: bool,
    uses_route_list: bool,
    comparison: OrderComparison,
    changed: bool,
) -> Element {
    let OrderComparison {
        compared,
        differing,
        not_routed,
    } = comparison;
    if !derived && !uses_route_list && compared == 0 && !changed {
        return rsx! {};
    }
    rsx! {
        div { class: "intake-order-status", role: "status", aria_label: "Intake order status",
            if derived {
                p { "Worked out from the old route list until someone saves an order." }
            }
            if compared > 0 {
                if differing == 0 {
                    p { "The last {compared} cards land on the same boards as with the old route list." }
                } else {
                    p {
                        "Of the last {compared} cards, {differing} would land on another board than with the old route list"
                        if not_routed > 0 {
                            ", {not_routed} of them Not routed"
                        }
                        "."
                    }
                }
            }
            if uses_route_list {
                p { "Intake still files cards by the old route list." }
            }
            if changed {
                p { "Not saved yet. The comparison is for the saved order." }
            }
        }
    }
}

#[component]
fn RouteRow(
    project_id: String,
    route: IntakeRoute,
    can_edit: bool,
    focused: bool,
    retest: Option<retest::Subject>,
    placements: Vec<Placement>,
    moving: bool,
    on_move: EventHandler<(&'static str, usize, usize)>,
    notice: Signal<Option<String>>,
    on_deleted: EventHandler<String>,
    mut routes: Routes,
) -> Element {
    let mut busy = use_signal(|| false);
    let mut editing = use_signal(|| focused);
    let state = if route.enabled { "Enabled" } else { "Disabled" };
    let order = route.position + 1;
    let target = target_label(&route.target);
    let events = route.on.join(", ");
    let single_event = route.on.len() == 1;
    let toggle = {
        let (project, id, revision) = (project_id.clone(), route.id.clone(), route.revision);
        move |event: Event<FormData>| {
            let enabled = event.checked();
            busy.set(true);
            let (project, id) = (project.clone(), id.clone());
            spawn(async move {
            let patch = RoutePatch {
                name: None,
                enabled: Some(enabled),
                when: None,
                target: None,
                on: None,
                expected_revision: revision,
            };
                let outcome = update_route(&project, &id, &patch).await;
                busy.set(false);
                notice.set(outcome.err().map(|failure| failure.to_string()));
                routes.restart();
            });
        }
    };
    rsx! {
        li { class: "intake-route", "data-testid": "intake-route", "data-enabled": "{route.enabled}",
            span { class: "intake-order", "{order}" }
            strong { "{route.name}" }
            label { class: "intake-state", "data-testid": "intake-route-state",
                if can_edit {
                    input { r#type: "checkbox", "data-testid": "intake-route-enabled",
                        aria_label: "Enable {route.name}",
                        checked: route.enabled, disabled: busy() || editing() || moving, onchange: toggle }
                }
                "{state}"
            }
            if can_edit && !editing() {
                button { class: "intake-edit", r#type: "button", disabled: busy() || moving,
                    onclick: move |_| editing.set(true), "Edit" }
            }
            div { class: "intake-flow",
                code { class: "intake-events", "{events}" }
                span { aria_hidden: "true", "→" }
                span { class: "intake-target", span { class: "visually-hidden", "Routes to " } "{target}" }
            }
            for problem in &route.problems { p { class: "warning", "{problem}" } }
            if can_edit {
                for placement in placements {
                    span { class: "intake-placement", "data-testid": "intake-route-placement",
                        if !single_event { "{placement.event} · " }
                        "Priority {placement.place + 1} of {placement.count}"
                    }
                    button { r#type: "button", disabled: busy() || editing() || moving || placement.place == 0,
                        onclick: move |_| on_move.call((placement.event, placement.place, placement.place - 1)),
                        "Check earlier" }
                    button { r#type: "button", disabled: busy() || editing() || moving || placement.place + 1 == placement.count,
                        onclick: move |_| on_move.call((placement.event, placement.place, placement.place + 1)),
                        "Check later" }
                }
            }
            if editing() {
                RouteEditor { project_id: project_id.clone(), route: route.clone(), routes, busy,
                    notice, on_deleted, retest, on_done: move |()| editing.set(false) }
            }
        }
    }
}

    project_id: String,
    route: IntakeRoute,
    retest: Option<retest::Subject>,
    mut routes: Routes,
    mut busy: Signal<bool>,
    mut notice: Signal<Option<String>>,
    on_deleted: EventHandler<String>,
    on_done: EventHandler<()>,
) -> Element {
    let mut error = use_signal(|| None::<String>);
    let mut conflict = use_signal(|| false);
    let baseline_revision = use_signal(|| route.revision);
    let events: Vec<&'static str> = STATUS_EVENTS
        .into_iter()
        .chain(
            route
                .on
                .iter()
                .any(|on| on == LEGACY_EVENT)
                .then_some(LEGACY_EVENT),
        )
        .collect();
    let saved_events: Vec<_> = events
        .iter()
        .copied()
        .filter(|ev| route.on.iter().any(|on| on == ev))
        .collect();
    let mut edited_name = use_signal(|| route.name.clone());
    let mut edited_events = use_signal(|| saved_events.clone());
    let mut enabled = use_signal(|| route.enabled);
    let saved_target = route.target.clone();
    let saved_when = route.when.clone();
    let mut edited_target_board = use_signal(|| saved_target.board_key.clone());
    let saved_phase_selection = saved_target.phase_key.as_deref()
        .map(|phase| format!("{}::{phase}", saved_target.board_key)).unwrap_or_default();
    let mut edited_target_phase = use_signal(|| saved_phase_selection.clone());
    let mut edited_target_move = use_signal(|| saved_target.move_to_board_key.clone().unwrap_or_default());
    let mut edited_target_join_closed = use_signal(|| saved_target.join_closed_issue);
    let condition_editable = condition_group_editable(route.when.as_ref());
    let catalog = use_context::<crate::FactoryShellData>().read().as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|(_, catalog)| catalog.clone());
    let condition_rows = use_signal(|| condition_drafts(route.when.as_ref()));
    let condition_operator = use_signal(|| condition_group_operator(route.when.as_ref()));
    let mut conditions_edited = use_signal(|| false);
    let mut clear_conditions = use_signal(|| false);
    let reset_conditions = {
        let when = saved_when.clone();
        let mut condition_rows = condition_rows;
        let mut condition_operator = condition_operator;
        let mut conditions_edited = conditions_edited;
        let mut clear_conditions = clear_conditions;
        move || {
            condition_rows.set(condition_drafts(when.as_ref()));
            condition_operator.set(condition_group_operator(when.as_ref()));
            conditions_edited.set(false);
            clear_conditions.set(false);
        }
    };
    let rows = condition_rows();
    let condition_op = condition_operator();
    let name = edited_name();
    let checked = edited_events();
    let enabled_value = enabled();
    let triggers_changed = checked != saved_events;
    let when_changed = conditions_edited();
    let condition_rows_changed = condition_editable
        && !conditions_match(&rows, condition_op, route.when.as_ref());
    let target_changed = edited_target_board() != saved_target.board_key
        || edited_target_phase() != saved_phase_selection
        || edited_target_move() != saved_target.move_to_board_key.clone().unwrap_or_default()
        || edited_target_join_closed() != saved_target.join_closed_issue;
    let changed = name != route.name || triggers_changed || enabled_value != route.enabled || when_changed || condition_rows_changed || target_changed || clear_conditions();
    let preview = triggers_changed && rule_problem(name.trim(), &checked).is_none();
    let back_to_test = retest
        .as_ref()
        .map(|test| (test.on_back, test.subject.clone()));
    let save_project = project_id.clone();
    let reload = {
        let project = project_id.clone();
        move |_| {
            let board = match &*routes.peek() {
                Some(Ok((board, _))) => board.clone(),
                _ => return,
            };
            let project = project.clone();
            busy.set(true);
            error.set(None);
            spawn(async move {
                let outcome = load_routes(project, board.clone()).await;
                busy.set(false);
                match outcome {
                    Ok(list) => {
                        routes.set(Some(Ok((board, list))));
                        on_done.call(());
                    }
                    Err(failure) => error.set(Some(failure.to_string())),
                }
            });
        }
    };
    let discard = {
        let name = route.name.clone();
        move |_| {
            edited_name.set(name.clone());
            enabled.set(route.enabled);
            edited_events.set(saved_events.clone());
            edited_target_board.set(saved_target.board_key.clone());
            edited_target_phase.set(saved_phase_selection.clone());
            edited_target_move.set(saved_target.move_to_board_key.clone().unwrap_or_default());
            edited_target_join_closed.set(saved_target.join_closed_issue);
            condition_rows.set(condition_drafts(route.when.as_ref()));
            condition_operator.set(condition_group_operator(route.when.as_ref()));
            conditions_edited.set(false);
            clear_conditions.set(false);
            error.set(None);
        }
    };
    let (route_id, revision) = (route.id.clone(), baseline_revision());
    let delete = {
        let (project, id, name) = (project_id.clone(), route_id.clone(), route.name.clone());
        move |_| {
            if busy() || conflict() {
                return;
            }
            busy.set(true);
            notice.set(None);
            let (project, id, name) = (project.clone(), id.clone(), name.clone());
            spawn(async move {
                let outcome = delete_route(&project, &id, revision).await;
                busy.set(false);
                match outcome {
                    Ok(()) => {
                        on_deleted.call(name);
                        on_done.call(());
                        routes.restart();
                    }
                    Err(ApiError::Http { status: 404, .. }) => {
                        notice.set(Some("This rule no longer exists.".to_owned()));
                        on_done.call(());
                        routes.restart();
                    }
                    Err(failure) => {
                        if matches!(&failure, ApiError::Http { status: 409, .. }) {
                            conflict.set(true);
                        } else {
                            notice.set(Some(failure.to_string()));
                        }
                    }
                }
            });
        }
    };
    rsx! {
        form { class: "intake-editor", "data-testid": "intake-route-editor",
            onsubmit: move |event: Event<FormData>| {
                event.prevent_default();
                if busy() || conflict() {
                    return;
                }
                let conditions_edited = conditions_edited();
                let clear_conditions = clear_conditions();
                let fields = match RuleFields::read(&event, &events, &saved_target) {
                    Ok(fields) => fields,
                    Err(problem) => {
                        error.set(Some(problem));
                        return;
                    }
                };
                if fields.target_changed(&saved_target) {
                    let Some(catalog) = &catalog else {
                        error.set(Some("Board catalog is unavailable.".to_owned()));
                        return;
                    };
                    let board_exists = catalog.boards.iter().any(|board| board.id == fields.target_board);
                    let phase_exists = fields.phase.as_ref().is_none_or(|phase|
                        catalog.boards.iter().any(|board| board.id == fields.target_board
                            && board.phases.iter().any(|candidate| candidate.id == *phase)));
                    let move_exists = fields.move_to_board.as_ref().is_none_or(|target|
                        catalog.boards.iter().any(|board| board.id == *target));
                    if !board_exists || !phase_exists || !move_exists {
                        error.set(Some("Choose a valid target board, phase, and move destination.".to_owned()));
                        return;
                    }
                }
                busy.set(true);
                error.set(None);
                let (project, id) = (save_project.clone(), route_id.clone());
                spawn(async move {
                    let fields = RuleFields { join_closed_issue: saved_target.join_closed_issue, ..fields };
                    let patch = route_patch(
                        &fields, &route.name, route.enabled, &route.target, &saved_events,
                        conditions_edited, revision,
                    );
                    let outcome = update_route(&project, &id, &patch).await;
                    busy.set(false);
                    match outcome {
                        Ok(()) => {
                            routes.restart();
                            on_done.call(());
                        }
                        Err(failure) => {
                            if matches!(&failure, ApiError::Http { status: 409, .. }) {
                                conflict.set(true);
                            } else {
                                error.set(Some(failure.to_string()));
                            }
                        }
                    }
                });
            },
            label { r#for: "edit-name-{route.id}", "Name" }
            input { id: "edit-name-{route.id}", name: "name", value: "{name}", disabled: busy(),
                required: true,
                oninput: move |event| edited_name.set(event.value()) }
            label { input { r#type: "checkbox", name: "enabled", checked: enabled_value, disabled: busy(),
                onchange: move |event| enabled.set(event.checked()) }
                "Enabled" }
            label { r#for: "edit-target-board-{route.id}", "Board" }
            select { id: "edit-target-board-{route.id}", name: "target-board", value: "{edited_target_board}", disabled: busy(),
            if let Some(Ok((_, catalog))) = use_context::<crate::FactoryShellData>().read().as_ref() {
                if !catalog.boards.iter().any(|board| board.id == route.target.board_key) {
                        option { value: "{route.target.board_key}", "Unavailable board: {route.target.board_key}" }
                    }
                    for board in &catalog.boards {
                        option { key: "{board.id}", value: "{board.id}", "{board.title}" }
                    }
                } else {
                    option { value: "{route.target.board_key}", "{route.target.board_key}" }
                }
                oninput: move |event| {
                    edited_target_board.set(event.value());
                    edited_target_phase.set(String::new());
                }
            }
            label { r#for: "edit-target-phase-{route.id}", "Phase" }
            select { id: "edit-target-phase-{route.id}", name: "target-phase", value: "{edited_target_phase}", disabled: busy(),
                option { value: "", "No phase" }
                if let Some(phase_key) = route.target.phase_key.as_deref()
                    && edited_target_board() == saved_target.board_key {
                    let available = use_context::<crate::FactoryShellData>().read().as_ref()
                        .and_then(|result| result.as_ref().ok())
                        .is_some_and(|(_, catalog)| catalog.boards.iter().any(|board| board.id == route.target.board_key && board.phases.iter().any(|phase| phase.id == phase_key)));
                    if !available {
                        option { value: "{route.target.board_key}::{phase_key}", selected: true, "Unavailable phase: {phase_key}" }
                    }
                }
                if let Some(Ok((_, catalog))) = use_context::<crate::FactoryShellData>().read().as_ref() {
                    for board in &catalog.boards {
                        if board.id == edited_target_board() {
                            for phase in &board.phases {
                                option { key: "{board.id}::{phase.id}", value: "{board.id}::{phase.id}",
                                    "{board.title} · {phase.title}" }
                            }
                        }
                    }
                }
                oninput: move |event| edited_target_phase.set(event.value())
            }
            label { r#for: "edit-target-move-{route.id}", "Move existing card to board" }
            select { id: "edit-target-move-{route.id}", name: "target-move-board", value: "{edited_target_move}", disabled: busy(),
                option { value: "", "Do not move" }
                if let Some(move_to) = route.target.move_to_board_key.as_deref() {
                    let available = use_context::<crate::FactoryShellData>().read().as_ref()
                        .and_then(|result| result.as_ref().ok())
                        .is_some_and(|(_, catalog)| catalog.boards.iter().any(|board| board.id == move_to));
                    if !available {
                        option { value: "{move_to}", selected: true, "Unavailable board: {move_to}" }
                    }
                }
                if let Some(Ok((_, catalog))) = use_context::<crate::FactoryShellData>().read().as_ref() {
                    for board in &catalog.boards {
                        option { key: "{board.id}", value: "{board.id}", "{board.title}" }
                    }
                }
            }
            input { r#type: "hidden", name: "target-join-closed-present", value: "true" }
            if edited_target_join_closed() {
                label { input { r#type: "checkbox", name: "target-join-closed", checked: true, disabled: busy(),
                    onchange: move |event| edited_target_join_closed.set(event.checked()) }
                    "Join pull requests to their closed issue" }
            } else {
                label { input { r#type: "checkbox", name: "target-join-closed", disabled: true,
                    onchange: move |event| edited_target_join_closed.set(event.checked()) }
                    "Join pull requests to their closed issue" }
            }
            if condition_editable {
                label { input { r#type: "checkbox", name: "replace-conditions", checked: when_changed || conditions_edited(), disabled: busy(),
                    onchange: move |event| {
                        conditions_edited.set(event.checked());
                        if event.checked() { clear_conditions.set(false); }
                    } }
                    "Replace saved conditions" }
                label { input { r#type: "checkbox", name: "clear-conditions", checked: clear_conditions(), disabled: busy(),
                    onchange: move |event| {
                    clear_conditions.set(event.checked());
                    if event.checked() {
                        conditions_edited.set(true);
                        condition_rows.set(Vec::new());
                    } else {
                        reset_conditions();
                    }
                } }
                "Remove saved conditions" }
                fieldset {
                    legend { "Conditions (AND or OR)" }
                select { name: "conditions-operator", disabled: busy(), value: "{condition_op}",
                    option { value: "AND", "AND" }
                    option { value: "OR", "OR" }
                    oninput: move |event| {
                        condition_operator.set(if event.value() == "OR" { "OR" } else { "AND" });
                        conditions_edited.set(true);
                    },
                }
                input { r#type: "hidden", name: "condition-count", value: "{rows.len()}" }
                for (index, row) in rows.iter().enumerate() {
                    fieldset { key: "condition-{index}",
                        input { r#type: "hidden", name: "condition-{index}-original-field", value: "{row.field}" }
                        input { r#type: "hidden", name: "condition-{index}-original-operator", value: "{row.operator}" }
                        select { name: "condition-{index}-field", disabled: busy(), value: "{row.field}",
                            for field in CONDITION_FIELDS { option { value: "{field}", "{field}" } }
                            oninput: move |event| {
                                condition_rows.with_mut(|rows| rows[index].field = event.value());
                                conditions_edited.set(true);
                            },
                        }
                        select { name: "condition-{index}-operator", disabled: busy(), value: "{row.operator}",
                            for operator in CONDITION_OPERATORS { option { value: "{operator}", "{operator}" } }
                            oninput: move |event| {
                                condition_rows.with_mut(|rows| rows[index].operator = event.value());
                                conditions_edited.set(true);
                            },
                        }
                        if !matches!(row.operator.as_str(), "exists" | "not_exists") {
                            select { name: "condition-{index}-value-type", disabled: busy(), value: "{row.value_type}",
                                option { value: "string", "Text" }
                                option { value: "number", "Number" }
                                option { value: "boolean", "True / false" }
                                if matches!(row.operator.as_str(), "in" | "not_in") {
                                    option { value: "mixed", "Mixed scalar list" }
                                }
                                oninput: move |event| {
                                    condition_rows.with_mut(|rows| rows[index].value_type = match event.value().as_str() { "number" => "number", "boolean" => "boolean", "mixed" => "mixed", _ => "string" });
                                    conditions_edited.set(true);
                                },
                            }
                            label { "Value (lists: one value per line)"
                                textarea { name: "condition-{index}-value", disabled: busy(), value: "{row.value}",
                                    oninput: move |event| {
                                        condition_rows.with_mut(|rows| rows[index].value = event.value());
                                        conditions_edited.set(true);
                                    } }
                            }
                        }
                    }
                }
                button { r#type: "button", disabled: busy() || rows.len() >= 20,
                    onclick: move |_| {
                        condition_rows.with_mut(|rows| rows.push(empty_condition_draft()));
                        conditions_edited.set(true);
                    }, "Add condition" }
                if rows.len() > 1 {
                    button { r#type: "button", disabled: busy(), onclick: move |_| {
                        condition_rows.with_mut(|rows| { rows.pop(); });
                        conditions_edited.set(true);
                    }, "Remove last condition" }
                }
                }
            } else if route.when.is_some() {
                p { class: "muted", role: "status", "Saved conditions use a nested or unsupported expression. They are preserved unchanged; edit other rule fields without replacing them." }
            }
            fieldset {
                legend { "Events" }
                for event in events.iter().copied() {
                    label {
                        input { r#type: "checkbox", name: "{event}", disabled: busy(),
                            checked: checked.contains(&event),
                            onchange: move |change| {
                                edited_events.with_mut(|events| {
                                    events.retain(|current| *current != event);
                                    if change.checked() {
                                        events.push(event);
                                        events.sort_unstable_by_key(|ev| STATUS_EVENTS.iter().position(|known| known == ev).unwrap_or(STATUS_EVENTS.len()));
                                    }
                                });
                            }
                        }
                        "{event}"
                    }
                }
            }
            if let Some((on_back, subject)) = back_to_test {
                button { r#type: "button", disabled: busy(), onclick: move |_| on_back.call(Some(subject.clone())), "Back to test" }
            }
            if preview {
                if let Some(test) = retest {
                    retest::Comparison { project_id, subject: test, on: checked }
                }
            }
            crate::ui::Actions {
                crate::ui::Button { primary: true, submit: true, disabled: busy() || conflict(), "Save rule" }
                if changed {
                    button { r#type: "button", disabled: busy(), onclick: discard, "Discard changes" }
                } else if !conflict() {
                    button { r#type: "button", disabled: busy(), onclick: move |_| on_done.call(()), "Close editor" }
                }
                button { class: "danger", r#type: "button", disabled: busy() || conflict(), onclick: delete, "Delete rule" }
            }
            if conflict() {
                p { class: "error", role: "alert", "data-testid": "intake-route-conflict",
                    "This rule changed elsewhere. Your draft is preserved. Reload the latest version to continue." }
                button { r#type: "button", disabled: busy(), "data-testid": "intake-route-conflict-reload",
                    onclick: reload, "Reload latest version" }
            }
            if let Some(message) = error() { ErrorNotice { message } }
        }
    }
}

    project_id: String,
    board_key: String,
    notice: Signal<Option<String>>,
    refresh: EventHandler<()>,
    on_done: EventHandler<()>,
) -> Element {
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let shell = use_context::<crate::FactoryShellData>();
    let catalog = shell.read().as_ref().and_then(|result| result.as_ref().ok()).map(|(_, catalog)| catalog.clone());
    let mut draft_board = use_signal(|| board_key.clone());
    let mut draft_phase = use_signal(String::new);
    let mut draft_condition_rows = use_signal(|| vec![empty_condition_draft()]);
    let mut draft_condition_operator = use_signal(|| "AND".to_owned());
    let mut draft_conditions_enabled = use_signal(|| false);
    rsx! {
        form { class: "intake-editor", "data-testid": "intake-draft-form",
            onsubmit: move |event: Event<FormData>| {
                event.prevent_default();
                let initial_target = Target {
                    board_key: draft_board(),
                    phase_key: draft_phase().split_once("::").filter(|(board, _)| *board == draft_board()).map(|(_, phase)| phase.to_owned()),
                    move_to_board_key: form_text(&event, "target-move-board").filter(|value| !value.is_empty()),
                    join_closed_issue: false,
                    extra: serde_json::Map::new(),
                };
                let fields = match RuleFields::read(&event, &STATUS_EVENTS, &initial_target) {
                    Ok(fields) => fields,
                    Err(problem) => {
                        error.set(Some(problem));
                        return;
                    }
                };
                let Some(catalog) = &catalog else {
                    error.set(Some("Board catalog is unavailable.".to_owned()));
                    return;
                };
                let board_exists = catalog.boards.iter().any(|board| board.id == fields.target_board);
                let phase_exists = fields.phase.as_ref().is_none_or(|phase|
                    catalog.boards.iter().any(|board| board.id == fields.target_board && board.phases.iter().any(|candidate| candidate.id == *phase)));
                let move_exists = fields.move_to_board.as_ref().is_none_or(|target|
                    catalog.boards.iter().any(|board| board.id == *target));
                if !board_exists || !phase_exists || !move_exists {
                    error.set(Some("Choose a valid target board, phase, and move destination.".to_owned()));
                    return;
                }
                busy.set(true);
                error.set(None);
                let project = project_id.clone();
                spawn(async move {
                    let extra = serde_json::Map::new();
                    let body = NewRoute {
                        name: &fields.name,
                        enabled: fields.enabled,
                        when: fields.when.as_ref(),
                        target: fields.target(fields.join_closed_issue, &extra),
                        on: &fields.on,
                    };
                    let outcome = create_route(&project, &body).await;
                    busy.set(false);
                    match outcome {
                        Ok(()) => {
                            notice.set(None);
                            refresh.call(());
                            on_done.call(());
                        }
                        Err(failure) => error.set(Some(failure.to_string())),
                    }
                });
            },
            label { r#for: "draft-name", "Name" }
            input { id: "draft-name", name: "name", required: true }
            label { r#for: "draft-target-board", "Target board" }
            select { id: "draft-target-board", name: "target-board", required: true,
                value: "{draft_board}", disabled: busy(),
                if let Some(catalog) = &catalog {
                    for board in &catalog.boards {
                        option { key: "{board.id}", value: "{board.id}", "{board.title}" }
                    }
                }
                oninput: move |event| {
                    draft_board.set(event.value());
                    draft_phase.set(String::new());
                }
            }
            label { r#for: "draft-target-phase", "Target phase" }
            select { id: "draft-target-phase", name: "target-phase", disabled: busy(), value: "{draft_phase}",
                option { value: "", "No phase" }
                if let Some(catalog) = &catalog {
                    for board in &catalog.boards {
                        if board.id == draft_board() {
                            for phase in &board.phases {
                                option { key: "{board.id}::{phase.id}", value: "{board.id}::{phase.id}", "{phase.title}" }
                            }
                        }
                    }
                }
                let selected_phase_exists = draft_phase().split_once("::").is_some_and(|(board_id, phase_key)|
                    catalog.as_ref().is_some_and(|catalog| catalog.boards.iter().any(|board| board.id == board_id && board.phases.iter().any(|phase| phase.id == phase_key))));
                if let Some((phase_board, phase_key)) = draft_phase().split_once("::") {
                    if !selected_phase_exists && phase_board == draft_board() {
                        option { value: "{draft_phase}", "Unavailable phase: {phase_key}" }
                    }
                }
                oninput: move |event| draft_phase.set(event.value())
            }
            label { r#for: "draft-target-move", "Move existing card to board" }
            select { id: "draft-target-move", name: "target-move-board", disabled: busy(),
                option { value: "", "Do not move" }
                if let Some(catalog) = &catalog {
                    for board in &catalog.boards {
                        option { value: "{board.id}", "{board.title}" }
                    }
                }
            }
            label { input { r#type: "checkbox", name: "enabled", checked: true } "Enabled" }
            label { input { r#type: "checkbox", name: "conditions-enabled", checked: draft_conditions_enabled(), disabled: busy(),
                onchange: move |event| draft_conditions_enabled.set(event.checked()) }
                "Add condition" }
            if draft_conditions_enabled() {
                fieldset {
                    legend { "Condition (AND or OR)" }
                select { name: "conditions-operator", disabled: busy(), value: "{draft_condition_operator}",
                    option { value: "AND", "AND" }
                    option { value: "OR", "OR" }
                    oninput: move |event| draft_condition_operator.set(event.value())
                }
                input { r#type: "hidden", name: "condition-count", value: "{draft_condition_rows.read().len()}" }
                for (index, row) in draft_condition_rows().iter().enumerate() {
                    fieldset { key: "draft-condition-{index}",
                        select { name: "condition-{index}-field", disabled: busy(), value: "{row.field}",
                            for field in CONDITION_FIELDS { option { value: "{field}", "{field}" } }
                            oninput: move |event| draft_condition_rows.with_mut(|rows| rows[index].field = event.value())
                        }
                        select { name: "condition-{index}-operator", disabled: busy(), value: "{row.operator}",
                            for operator in CONDITION_OPERATORS { option { value: "{operator}", "{operator}" } }
                            oninput: move |event| draft_condition_rows.with_mut(|rows| rows[index].operator = event.value())
                        }
                        if !matches!(row.operator.as_str(), "exists" | "not_exists") {
                            select { name: "condition-{index}-value-type", disabled: busy(), value: "{row.value_type}",
                                option { value: "string", "Text" }
                                option { value: "number", "Number" }
                                option { value: "boolean", "True / false" }
                                if matches!(row.operator.as_str(), "in" | "not_in") {
                                    option { value: "mixed", "Mixed scalar list" }
                                }
                                oninput: move |event| draft_condition_rows.with_mut(|rows| rows[index].value_type = match event.value().as_str() { "number" => "number", "boolean" => "boolean", "mixed" => "mixed", _ => "string" })
                            }
                            label { "Value (lists: one value per line)"
                                textarea { name: "condition-{index}-value", disabled: busy(), value: "{row.value}",
                                    oninput: move |event| draft_condition_rows.with_mut(|rows| rows[index].value = event.value()) }
                            }
                        }
                        button { r#type: "button", disabled: busy() || draft_condition_rows.read().len() <= 1,
                            onclick: move |_| draft_condition_rows.with_mut(|rows| { if rows.len() > 1 { rows.remove(index); } }),
                            "Remove condition" }
                    }
                }
                    button { r#type: "button", disabled: busy() || draft_condition_rows.read().len() >= 20,
                    onclick: move |_| draft_condition_rows.with_mut(|rows| { if rows.len() < 20 { rows.push(empty_condition_draft()); } }),
                    "Add condition" }
                }
            }
            fieldset {
                legend { "Events" }
                for event in STATUS_EVENTS {
                    label { input { r#type: "checkbox", name: "{event}" } "{event}" }
                }
            }
            crate::ui::Button { primary: true, submit: true, disabled: busy(), "Create rule" }
            if let Some(message) = error() { ErrorNotice { message } }
        }
    }
}
