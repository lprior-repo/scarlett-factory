use super::{
    Icon, MAX_WINDOW, MoveStatus, ViewActions, api, board_route, feed, move_status, move_targets,
    phase_kind_label, render_queue_badge,
};
use crate::card_review::{Review, ReviewBadge};
use dioxus::prelude::*;
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Copy)]
pub(super) struct Drag {
    source: Signal<Option<(String, u64)>>,
    hover: Signal<Option<String>>,
    status: Signal<MoveStatus>,
    generation: Signal<u64>,
}

pub(super) fn use_drag(
    project: &str,
    board: &str,
    settlements: Signal<VecDeque<feed::Settlement>>,
    mut refresh: impl FnMut(()) + 'static,
) -> Drag {
    let mut drag = Drag {
        source: use_signal(|| None),
        hover: use_signal(|| None),
        status: use_signal(|| MoveStatus::Ready),
        generation: use_signal(|| 0),
    };
    let scope = (project.to_owned(), board.to_owned());
    use_effect(use_reactive!(|scope| {
        let _ = scope;
        drag.generation += 1;
        drag.clear();
        drag.status.set(MoveStatus::Ready);
    }));
    use_effect(move || {
        if let MoveStatus::Waiting(id) = (drag.status)()
            && let Some(event) = settlements.read().iter().find(|event| event.input_id == id)
        {
            drag.status.set(move_status(&event.result));
            refresh(());
        }
    });
    drag
}

impl Drag {
    fn clear(mut self) {
        self.source.set(None);
        self.hover.set(None);
    }

    fn finish(mut self, project: String, board: String, stage: String, refresh: EventHandler<()>) {
        let Some(item) = self.source.write().take() else {
            return;
        };
        let generation = *self.generation.peek();
        self.hover.set(None);
        self.status.set(MoveStatus::Sending);
        spawn(async move {
            let reply = super::submit_move(&project, &board, &item, &stage, false).await;
            if *self.generation.peek() != generation {
                return;
            }
            self.status.set(reply);
            refresh.call(());
        });
    }
}

pub(super) fn phases(
    board: &api::Board,
    data: &api::BoardView,
    cards: &HashMap<&str, &api::Card>,
    project: &str,
    board_id: &str,
    positions: &HashMap<&str, u64>,
    actions: ViewActions,
) -> Element {
    let mut drag = actions.drag;
    let source = drag.source.read();
    let moving = source.as_ref().and_then(|(id, revision)| {
        cards
            .get(id.as_str())
            .copied()
            .filter(|c| c.revision == *revision)
    });
    let targets = moving
        .map(|card| move_targets(board_id, board, &card.stages))
        .unwrap_or_default();
    let busy = matches!(
        *drag.status.read(),
        MoveStatus::Sending | MoveStatus::Waiting(_)
    );
    rsx! {
        match &*drag.status.read() {
            MoveStatus::Ready => rsx! {},
            MoveStatus::Failed(message) => rsx! { p { class: "board-move-status error", role: "alert", "Move failed: {message}" } },
            state => rsx! { p { class: "board-move-status", role: "status",
                if matches!(state, MoveStatus::Sending) { "Moving work item…" }
                else if matches!(state, MoveStatus::Waiting(_)) { "Waiting for Factory to settle the move…" }
                else { "Work item moved" }
            } },
        }
        div { class: "phase-list",
            for view in &data.phases {
                if let Some(phase) = board.phases.iter().find(|p| p.key == view.phase) {
                    {
                        let allowed = targets.iter().any(|p| p.key == phase.key);
                        let hover_key = phase.key.clone();
                        let leave_key = phase.key.clone();
                        let target = phase.key.clone();
                        let more = phase.key.clone();
                        let dest = (project.to_owned(), board_id.to_owned());
                        let draggable = !busy && !view.cards.is_empty() && !move_targets(board_id, board, std::slice::from_ref(&phase.key)).is_empty();
                        let icon = match phase.key.as_str() {
                            "intake" => Icon::Intake, "planning" => Icon::Plan, "execute" => Icon::Build,
                            "pr-review" | "review" => Icon::Review, "done" => Icon::Done, "canceled" => Icon::Cancel, _ => Icon::Workflow,
                        };
                        rsx! {
                            details { key: "{phase.key}", class: "phase", open: !view.cards.is_empty(),
                                "data-phase": "{phase.key}", "data-phase-kind": phase_kind_label(phase.kind),
                                "data-drop": if source.is_none() { "" } else if !allowed { "blocked" } else if drag.hover.read().as_ref() == Some(&phase.key) { "active" } else { "allowed" },
                                ondragenter: move |event| {
                                    if allowed { event.prevent_default(); }
                                },
                                ondragover: move |event| {
                                    if allowed {
                                        event.prevent_default();
                                        event.data_transfer().set_drop_effect("move");
                                        if drag.hover.peek().as_ref() != Some(&hover_key) { drag.hover.set(Some(hover_key.clone())); }
                                    }
                                },
                                ondragleave: move |_| { if drag.hover.peek().as_ref() == Some(&leave_key) { drag.hover.set(None); } },
                                ondrop: move |event| {
                                    if !allowed { return; }
                                    event.prevent_default();
                                    drag.finish(dest.0.clone(), dest.1.clone(), target.clone(), actions.refresh);
                                },
                                summary {
                                    span { class: "phase-icon", {icon.draw()} }
                                    span { "{phase.name}" }
                                    span { class: "count", "{view.total}" }
                                }
                                ul { class: "cards",
                                    for stamp in &view.cards {
                                        if let Some(card) = cards.get(stamp.id.as_str()) {
                                            {
                                                let can_drag = draggable && card.stages.len() == 1;
                                                let id = card.id.clone();
                                                let revision = card.revision;
                                                rsx! {
                                                    li { key: "{card.id}", draggable: if can_drag { "true" } else { "false" },
                                                        "data-dragging": if moving.is_some_and(|c| c.id == card.id) { "true" } else { "false" },
                                                        ondragstart: move |event| {
                                                            if !can_drag { event.prevent_default(); return; }
                                                            event.data_transfer().set_effect_allowed("move");
                                                            let _ = event.data_transfer().set_data("text/plain", &id);
                                                            drag.source.set(Some((id.clone(), revision)));
                                                        },
                                                        ondragend: move |_| drag.clear(),
                                                        Link { draggable: "false", to: board_route(project, board_id, Some(card.id.clone())),
                                                            {Icon::Item.draw()}
                                                            span { "{card.title}" }
                                                            if let Some(review) = Review::of(card) { ReviewBadge { verdict: review.verdict, number: review.number } }
                                                            if let Some(position) = positions.get(card.id.as_str()) { {render_queue_badge(*position)} }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                if view.cards.is_empty() { p { class: "muted", "No work items" } }
                                if view.cards.len() < view.total && view.cards.len() < MAX_WINDOW {
                                    button { r#type: "button", aria_label: show_more_label(&phase.name), onclick: move |_| actions.show_more.call(more.clone()), "Show more" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn show_more_label(phase_name: &str) -> String {
    format!("Show more in {phase_name}")
}

#[cfg(test)]
mod tests {
    use super::show_more_label;

    #[test]
    fn show_more_label_distinguishes_phases() {
        assert_eq!(show_more_label("Inbox"), "Show more in Inbox");
        assert_eq!(show_more_label("Review"), "Show more in Review");
    }
}
