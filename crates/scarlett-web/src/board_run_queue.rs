use std::collections::HashMap;

use dioxus::prelude::*;
use js_sys::Date;
use serde::Deserialize;
use wasm_bindgen::JsCast;

use crate::{api, routes::board_route};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunQueue {
    slots: Option<Slots>,
    claimed: Vec<QueuedRun>,
    queued_count: QueueCount,
    queued_by_lane: QueuedByLane,
    queued: Vec<QueuedRun>,
}

const MAX_SAFE_QUEUE_COUNT: u64 = if usize::BITS < 53 {
    usize::MAX as u64
} else {
    9_007_199_254_740_991
};
const MAX_LISTED_RUNS: u64 = 50;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(try_from = "u64")]
struct QueueCount(usize);

impl TryFrom<u64> for QueueCount {
    type Error = &'static str;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        if value > MAX_SAFE_QUEUE_COUNT {
            return Err("queue count exceeds the safe display limit");
        }
        usize::try_from(value)
            .map(Self)
            .map_err(|_| "queue count exceeds the platform limit")
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "u64")]
struct SlotCount(usize);

impl TryFrom<u64> for SlotCount {
    type Error = &'static str;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        if value > MAX_SAFE_QUEUE_COUNT {
            return Err("slot count exceeds the safe display limit");
        }
        usize::try_from(value)
            .map(Self)
            .map_err(|_| "slot count exceeds the platform limit")
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(try_from = "u64")]
struct QueuePosition(u64);

impl TryFrom<u64> for QueuePosition {
    type Error = &'static str;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        if (1..=MAX_LISTED_RUNS).contains(&value) {
            Ok(Self(value))
        } else {
            Err("listed run position exceeds the response limit")
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueuedByLane {
    automated: QueueCount,
    interactive: QueueCount,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Slots {
    in_use: SlotCount,
    cap: SlotCount,
    interactive: LaneSlots,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LaneSlots {
    in_use: SlotCount,
    cap: SlotCount,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueuedRun {
    decision_id: String,
    #[serde(rename = "type")]
    kind: String,
    lane: String,
    skill_name: Option<String>,
    queued_since: String,
    #[serde(default)]
    position: Option<QueuePosition>,
    work_item: Option<QueuedCard>,
}

#[derive(Deserialize)]
struct QueuedCard {
    id: String,
    key: Option<String>,
    title: String,
    board: Option<String>,
    phase: Option<String>,
}

impl RunQueue {
    pub(super) fn has_content(&self) -> bool {
        self.queued_count.0 > 0 || !self.claimed.is_empty()
    }

    fn labels(&self) -> (String, String) {
        let claimed = self.claimed.len();
        let queued = self.queued_count.0;
        if queued == 0 {
            let label = format!("{claimed} claimed");
            return (label.clone(), label);
        }
        let QueuedByLane {
            automated,
            interactive,
        } = self.queued_by_lane;
        let replies = if interactive.0 == 1 {
            "reply"
        } else {
            "replies"
        };
        let detail = format!(
            "{queued} queued ({} automated, {} {replies})",
            automated.0, interactive.0
        );
        let accessible = if claimed == 0 {
            detail
        } else {
            format!("{detail}, {claimed} claimed")
        };
        (format!("{queued} queued"), accessible)
    }

    pub(super) fn positions(&self) -> HashMap<&str, u64> {
        let mut positions = HashMap::new();
        for run in &self.queued {
            if let (Some(position), Some(card)) = (run.position, run.work_item.as_ref()) {
                positions.entry(card.id.as_str()).or_insert(position.0);
            }
        }
        positions
    }
}

impl QueuedRun {
    fn is_reply(&self) -> bool {
        self.lane == "interactive"
    }

    fn label(&self) -> &str {
        if self.is_reply() {
            "Reply from a person"
        } else if let Some(name) = self
            .skill_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            name
        } else {
            match self.kind.as_str() {
                "sendMessage" => "Message to the session",
                "signalActivity" => "Pull request activity",
                _ => "Prompt run",
            }
        }
    }
}

pub(super) async fn load(project: &str) -> Result<RunQueue, api::ApiError> {
    api::get(&format!("{}/run-queue", api::project_path(project))).await
}

fn phase_name<'a>(card: &'a QueuedCard, catalog: Option<&'a api::BoardCatalog>) -> Option<&'a str> {
    let phase_id = card.phase.as_deref()?;
    let definition = catalog
        .and_then(|catalog| {
            catalog
                .boards
                .iter()
                .find(|board| Some(board.id.as_str()) == card.board.as_deref())
        })
        .and_then(|board| board.phases.iter().find(|phase| phase.id == phase_id));
    Some(definition.map_or(phase_id, |phase| {
        phase.name.as_deref().unwrap_or(&phase.title)
    }))
}

const MENU_ID: &str = "board-run-queue-menu";

fn close_menu() {
    let menu = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(MENU_ID))
        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok());
    if let Some(menu) = menu {
        let _ = menu.hide_popover();
    }
}

pub(super) fn render(
    project: &str,
    catalog: Option<&api::BoardCatalog>,
    queue: &RunQueue,
    expanded: Signal<bool>,
) -> Element {
    let now = expanded().then(Date::new_0);
    render_with_now(project, catalog, queue, expanded, now)
}

fn render_with_now(
    project: &str,
    catalog: Option<&api::BoardCatalog>,
    queue: &RunQueue,
    mut expanded: Signal<bool>,
    now: Option<Date>,
) -> Element {
    if !queue.has_content() {
        return rsx! {};
    }
    let (trigger_label, aria_label) = queue.labels();
    let listed = queue.queued.len().min(MAX_LISTED_RUNS as usize);
    let unlisted = queue.queued_count.0.saturating_sub(listed);
    rsx! {
        div {
            button {
                r#type: "button",
                class: "run-queue-trigger",
                aria_label: "{aria_label}",
                popovertarget: MENU_ID,
                span { aria_hidden: "true", "⌛ " }
                "{trigger_label}"
            }
            div { id: MENU_ID, popover: "auto", class: "run-queue-menu", "data-ready": "{expanded()}",
                ontoggle: move |event| {
                    if let Some(target) = event.downcast::<web_sys::Event>()
                        .and_then(web_sys::Event::target)
                        .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                    {
                        expanded.set(target.matches(":popover-open").unwrap_or(false));
                    }
                },
                if expanded() {
                    if queue.queued.iter().any(QueuedRun::is_reply) {
                        h2 { "Replies waiting" }
                        ul {
                            for run in queue.queued.iter().filter(|run| run.is_reply()) {
                                { render_run(project, catalog, run, now.as_ref(), run.position) }
                            }
                        }
                    }
                    if queue.queued.iter().any(|run| !run.is_reply()) {
                        h2 { "Waiting for a run slot, oldest first" }
                        ul {
                            for run in queue.queued.iter().filter(|run| !run.is_reply()) {
                                { render_run(project, catalog, run, now.as_ref(), run.position) }
                            }
                        }
                    }
                    if unlisted > 0 { p { "And {unlisted} more" } }
                    if !queue.claimed.is_empty() {
                        h2 { "Claimed by a worker" }
                        ul {
                            for run in queue.claimed.iter() {
                                { render_run(project, catalog, run, now.as_ref(), None) }
                            }
                        }
                    }
                    if let Some(slots) = &queue.slots {
                        hr {}
                        h2 { "Server slot usage" }
                        p { "{slots.in_use.0} of {slots.cap.0} run slots in use" }
                        p { "{slots.interactive.in_use.0} of {slots.interactive.cap.0} reply slots in use" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use dioxus::{
        core::{DynamicNode, NoOpMutations, TemplateNode},
        prelude::*,
    };
    use serde_json::{Value, from_value, json};

    use super::{
        MAX_LISTED_RUNS, MAX_SAFE_QUEUE_COUNT, QueueCount, QueuePosition, RunQueue, SlotCount,
        render_with_now,
    };

    #[test]
    fn queue_display_label_uses_nonblank_name_or_kind_fallback() {
        let mut run = super::QueuedRun {
            decision_id: "fixture".into(),
            kind: "sendMessage".into(),
            lane: "automated".into(),
            skill_name: Some("   ".into()),
            queued_since: "2027-01-01T00:00:00Z".into(),
            position: None,
            work_item: None,
        };
        assert_eq!(run.label(), "Message to the session");
        run.kind = "signalActivity".into();
        assert_eq!(run.label(), "Pull request activity");
        run.skill_name = Some("  Friendly name  ".into());
        assert_eq!(run.label(), "Friendly name");
        run.skill_name = None;
        run.kind = "other".into();
        assert_eq!(run.label(), "Prompt run");
        run.lane = "interactive".into();
        run.skill_name = Some("Friendly name".into());
        assert_eq!(run.label(), "Reply from a person");
    }

    #[derive(Clone, PartialEq, Props)]
    struct QueueFixtureProps {
        fixture: Value,
    }

    #[component]
    fn QueueFixture(props: QueueFixtureProps) -> Element {
        let queue: RunQueue = from_value(props.fixture).unwrap();
        render_with_now("project", None, &queue, Signal::new(true), None)
    }

    fn render_fixture(fixture: Value) -> (Vec<String>, Vec<HashMap<String, String>>) {
        let mut dom = VirtualDom::new_with_props(QueueFixture, QueueFixtureProps { fixture });
        dom.rebuild(&mut NoOpMutations);
        observe_dom(&dom)
    }

    #[derive(Clone, PartialEq, Props)]
    struct ElementFixtureProps {
        element: Element,
    }

    #[component]
    fn ElementFixture(props: ElementFixtureProps) -> Element {
        props.element
    }

    fn render_element(element: Element) -> (Vec<String>, Vec<HashMap<String, String>>) {
        let mut dom = VirtualDom::new_with_props(ElementFixture, ElementFixtureProps { element });
        dom.rebuild(&mut NoOpMutations);
        observe_dom(&dom)
    }

    fn observe_dom(dom: &VirtualDom) -> (Vec<String>, Vec<HashMap<String, String>>) {
        let root = dom.base_scope().root_node();
        let mut nodes = root
            .template
            .roots
            .iter()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        let mut text = Vec::new();
        let mut elements = Vec::new();
        while let Some((vnode, template)) = nodes.pop() {
            match template {
                TemplateNode::Text { text: value } => text.push((*value).to_owned()),
                TemplateNode::Element {
                    tag,
                    attrs,
                    children,
                    ..
                } => {
                    let mut attributes = HashMap::new();
                    for attribute in *attrs {
                        if let dioxus::core::TemplateAttribute::Static { name, value, .. } =
                            attribute
                        {
                            attributes.insert((*name).to_owned(), (*value).to_owned());
                        }
                    }
                    for attribute in vnode.dynamic_attrs.iter().flatten() {
                        let value = match &attribute.value {
                            dioxus::core::AttributeValue::Text(value) => Some(value.clone()),
                            dioxus::core::AttributeValue::Bool(value) => Some(value.to_string()),
                            _ => None,
                        };
                        if let Some(value) = value {
                            attributes.insert(attribute.name.to_owned(), value);
                        }
                    }
                    elements.push(((*tag).to_owned(), attributes));
                    nodes.extend(children.iter().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(value) => text.push(value.value.clone()),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().flat_map(|child| {
                            child.template.roots.iter().map(move |node| (child, node))
                        }))
                    }
                    DynamicNode::Component(component) => {
                        if let Some(child) = component.mounted_scope(*id, vnode, &dom) {
                            let child = child.root_node();
                            nodes.extend(child.template.roots.iter().map(|node| (child, node)));
                        }
                    }
                },
            }
        }
        (text, elements.into_iter().map(|(_, attrs)| attrs).collect())
    }

    fn fixture(
        queued: Vec<Value>,
        queued_count: u64,
        interactive: u64,
        claimed: Vec<Value>,
    ) -> Value {
        json!({
            "slots": {"inUse": 3, "cap": 8, "interactive": {"inUse": 1, "cap": 2}},
            "claimed": claimed,
            "queuedCount": queued_count,
            "queuedByLane": {"automated": queued_count.saturating_sub(interactive), "interactive": interactive},
            "queued": queued
        })
    }

    fn card_run(decision_id: &str, position: u64) -> Value {
        let mut value = run(decision_id, "automated", Some(position));
        value["workItem"] = json!({
            "id": format!("card-{decision_id}"),
            "key": decision_id,
            "title": format!("Card {decision_id}"),
            "board": "work",
            "phase": "planning"
        });
        value
    }

    fn run(decision_id: &str, lane: &str, position: Option<u64>) -> Value {
        let mut value = json!({
            "decisionId": decision_id,
            "type": "invokeSkill",
            "lane": lane,
            "queuedSince": "2026-12-16T12:00:00Z",
            "workItem": null
        });
        if let Some(position) = position {
            value["position"] = json!(position);
        }
        value
    }

    #[test]
    fn claimed_only_queue_keeps_accessible_trigger_and_reports_actual_slots() {
        let (text, elements) = render_fixture(fixture(
            Vec::new(),
            0,
            0,
            vec![json!({
                "decisionId": "claimed-1",
                "type": "signalActivity",
                "lane": "automated",
                "queuedSince": "2026-12-16T12:00:00Z",
                "workItem": null
            })],
        ));
        let trigger = elements
            .iter()
            .find(|attrs| attrs.get("class").map(String::as_str) == Some("run-queue-trigger"));
        assert_eq!(
            trigger.and_then(|attrs| attrs.get("aria-label").map(String::as_str)),
            Some("1 claimed")
        );
        assert!(text.iter().any(|value| value == "1 claimed"));
        assert!(text.iter().any(|value| value == "Claimed by a worker"));
        assert!(text.iter().any(|value| value == "Pull request activity"));
        assert!(text.iter().any(|value| value == "3 of 8 run slots in use"));
        assert!(
            text.iter()
                .any(|value| value == "1 of 2 reply slots in use")
        );
        assert!(!text.iter().any(|value| value == "0 queued"));
    }

    #[test]
    fn queue_and_slot_wire_numbers_reject_values_outside_display_bounds() {
        assert!(QueueCount::try_from(MAX_SAFE_QUEUE_COUNT).is_ok());
        assert!(QueueCount::try_from(MAX_SAFE_QUEUE_COUNT + 1).is_err());
        assert!(SlotCount::try_from(MAX_SAFE_QUEUE_COUNT + 1).is_err());
        let oversized = json!({
            "slots": {"inUse": 0, "cap": 0, "interactive": {"inUse": 0, "cap": 0}},
            "claimed": [],
            "queuedCount": MAX_SAFE_QUEUE_COUNT + 1,
            "queuedByLane": {"automated": MAX_SAFE_QUEUE_COUNT + 1, "interactive": 0},
            "queued": []
        });
        assert!(from_value::<RunQueue>(oversized).is_err());
        let mut oversized_slots = fixture(Vec::new(), 0, 0, Vec::new());
        oversized_slots["slots"]["cap"] = json!(MAX_SAFE_QUEUE_COUNT + 1);
        assert!(from_value::<RunQueue>(oversized_slots).is_err());
        let mut oversized_position = fixture(
            vec![run("too-far", "automated", Some(MAX_LISTED_RUNS + 1))],
            1,
            0,
            Vec::new(),
        );
        oversized_position["queuedByLane"]["automated"] = json!(1);
        assert!(from_value::<RunQueue>(oversized_position).is_err());
        assert_eq!(
            QueuePosition::try_from(50).map(|position| position.0),
            Ok(50)
        );
        assert!(QueuePosition::try_from(0).is_err());
        assert!(QueuePosition::try_from(51).is_err());
    }

    #[test]
    fn badge_positions_are_derived_from_bounded_queue_positions() {
        let queued = vec![card_run("first", 1), card_run("second", 2)];
        let queue: RunQueue = from_value(fixture(queued, 2, 0, Vec::new())).unwrap();
        let positions = queue.positions();
        let first = crate::board::render_queue_badge(*positions.get("card-first").unwrap());
        let second = crate::board::render_queue_badge(*positions.get("card-second").unwrap());
        let (first_text, first_elements) = render_element(first);
        let (second_text, second_elements) = render_element(second);
        assert!(first_text.iter().any(|value| value == "Queued (#1)"));
        assert!(second_text.iter().any(|value| value == "Queued (#2)"));
        assert!(
            first_elements
                .iter()
                .any(|attrs| attrs.get("class").map(String::as_str) == Some("run-queue-badge"))
        );
        assert!(
            second_elements
                .iter()
                .any(|attrs| attrs.get("class").map(String::as_str) == Some("run-queue-badge"))
        );
    }

    #[test]
    fn truncated_queue_renders_exact_unlisted_count_and_bounded_positions() {
        let queued = (1..=2)
            .map(|position| run(&format!("reply-{position}"), "interactive", Some(position)))
            .chain(
                (1..=48)
                    .map(|position| run(&format!("run-{position}"), "automated", Some(position))),
            )
            .collect();
        let (text, elements) = render_fixture(fixture(queued, 55, 2, Vec::new()));
        let trigger = elements
            .iter()
            .find(|attrs| attrs.get("class").map(String::as_str) == Some("run-queue-trigger"));
        assert_eq!(
            trigger.and_then(|attrs| attrs.get("aria-label").map(String::as_str)),
            Some("55 queued (53 automated, 2 replies)")
        );
        assert!(text.iter().any(|value| value == "And 5 more"));
        assert!(text.iter().any(|value| value == "55 queued"));
        assert!(text.iter().any(|value| value == "3 of 8 run slots in use"));
        assert!(
            text.iter()
                .any(|value| value == "1 of 2 reply slots in use")
        );
        let listed_positions = text
            .iter()
            .filter(|value| value.starts_with('#'))
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(listed_positions.len(), 50);
        assert_eq!(
            listed_positions
                .iter()
                .filter(|value| *value == "#1")
                .count(),
            2
        );
        assert_eq!(
            listed_positions
                .iter()
                .filter(|value| *value == "#2")
                .count(),
            2
        );
        assert!(!text.iter().any(|value| value == "And 4 more"));
    }
}

fn render_run(
    project: &str,
    catalog: Option<&api::BoardCatalog>,
    run: &QueuedRun,
    now: Option<&Date>,
    position: Option<QueuePosition>,
) -> Element {
    let card = run.work_item.as_ref();
    let title = card.map_or("Card no longer on the board", |card| card.title.as_str());
    let route = card.and_then(|card| {
        card.board
            .as_deref()
            .map(|board| board_route(project, board, Some(card.id.clone())))
    });
    let details = [
        card.and_then(|card| card.key.as_deref()),
        Some(run.label()),
        card.and_then(|card| phase_name(card, catalog)),
    ];
    let content = rsx! {
        if let Some(position) = position {
            span { class: "run-queue-position", "#{position.0}" }
        }
        span { class: "run-queue-menu-run",
            "{title}"
            span { class: "run-queue-details",
                for detail in details.into_iter().flatten().filter(|detail| !detail.is_empty()) {
                    span { "{detail}" }
                }
                if let Some(now) = now {
                    time { datetime: "{run.queued_since}", "{crate::dates::queue_time(&run.queued_since, now)}" }
                }
            }
        }
    };
    rsx! {
        li { key: "{run.decision_id}",
            if let Some(route) = route {
                Link { to: route, class: "run-queue-menu-item", onclick: move |_| close_menu(), {content} }
            } else {
                div { class: "run-queue-menu-item", {content} }
            }
        }
    }
}
