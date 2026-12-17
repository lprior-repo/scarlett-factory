use std::collections::HashMap;

use dioxus::prelude::*;
use js_sys::Date;
use serde::Deserialize;
use wasm_bindgen::JsCast;

use crate::{api, board_route, dates};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunQueue {
    slots: Option<Slots>,
    running: u64,
    claimed: Vec<QueuedRun>,
    queued_count: u64,
    queued_by_lane: QueuedByLane,
    queued: Vec<QueuedRun>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueuedByLane {
    automated: u64,
    interactive: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Slots {
    in_use: u64,
    cap: u64,
    interactive: LaneSlots,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LaneSlots {
    in_use: u64,
    cap: u64,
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
    position: Option<u64>,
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
        self.queued_count > 0 || !self.claimed.is_empty()
    }

    pub(super) fn positions(&self) -> HashMap<&str, u64> {
        let mut positions = HashMap::new();
        for run in &self.queued {
            if let (Some(position), Some(card)) = (run.position, run.work_item.as_ref()) {
                positions.entry(card.id.as_str()).or_insert(position);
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
        } else if let Some(name) = self.skill_name.as_deref().filter(|name| !name.is_empty()) {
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
    mut expanded: Signal<bool>,
) -> Element {
    if !queue.has_content() {
        return rsx! {};
    }
    let running_suffix = queue.slots.as_ref().map_or_else(String::new, |slots| {
        format!(
            ", {} running on this server",
            slots.in_use + slots.interactive.in_use
        )
    });
    let lane_detail = if queue.queued_count > 0 {
        format!(
            " ({} automated, {} replies)",
            queue.queued_by_lane.automated, queue.queued_by_lane.interactive
        )
    } else {
        String::new()
    };
    let claimed_detail = if queue.running > 0 {
        format!(", {} claimed running", queue.running)
    } else {
        String::new()
    };
    let trigger_label = if queue.queued_count > 0 {
        format!("{} queued", queue.queued_count)
    } else {
        format!("{} running", queue.running)
    };
    let aria_label = format!(
        "{} queued{lane_detail}{running_suffix}{claimed_detail}",
        queue.queued_count
    );
    let slot_line = queue.slots.as_ref().map(|slots| {
        format!(
            "{} of {} run slots in use on this server",
            slots.in_use, slots.cap
        )
    });
    let menu_title = slot_line.clone().unwrap_or_else(|| {
        if queue.queued_count > 0 {
            "Runs waiting for a run slot".to_owned()
        } else {
            format!("{} claimed runs are active", queue.running)
        }
    });
    let unlisted = queue.queued_count.saturating_sub(queue.queued.len() as u64);
    let now = expanded().then(Date::new_0);
    rsx! {
        div {
            button {
                r#type: "button",
                class: "run-queue-trigger",
                aria_label: "{aria_label}",
                popovertarget: MENU_ID,
                title: "{menu_title}",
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
                if let Some(now) = &now {
                    if queue.queued.iter().any(QueuedRun::is_reply) {
                        h2 { "Replies waiting" }
                        ul {
                            for run in queue.queued.iter().filter(|run| run.is_reply()) {
                                { render_run(project, catalog, run, now, run.position) }
                            }
                        }
                    }
                    if queue.queued.iter().any(|run| !run.is_reply()) {
                        h2 { "Waiting for a run slot, oldest first" }
                        ul {
                            for run in queue.queued.iter().filter(|run| !run.is_reply()) {
                                { render_run(project, catalog, run, now, run.position) }
                            }
                        }
                    }
                    if unlisted > 0 { p { "And {unlisted} more" } }
                    if !queue.claimed.is_empty() {
                        h2 { "Running now" }
                        ul {
                            for run in queue.claimed.iter() {
                                { render_run(project, catalog, run, now, None) }
                            }
                        }
                    }
                    if let (Some(slots), Some(slot_line)) = (&queue.slots, &slot_line) {
                        hr {}
                        p { "{slot_line}" }
                        p { "{slots.interactive.in_use} of {slots.interactive.cap} reply slots in use on this server" }
                    }
                }
            }
        }
    }
}

fn render_run(
    project: &str,
    catalog: Option<&api::BoardCatalog>,
    run: &QueuedRun,
    now: &Date,
    position: Option<u64>,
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
            span { class: "run-queue-position", "#{position}" }
        }
        span { class: "run-queue-menu-run",
            "{title}"
            span { class: "run-queue-details",
                for detail in details.into_iter().flatten().filter(|detail| !detail.is_empty()) {
                    span { "{detail}" }
                }
                time { datetime: "{run.queued_since}", "{dates::queue_time(&run.queued_since, now)}" }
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
