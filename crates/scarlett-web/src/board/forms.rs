use super::*;

#[component]
pub(super) fn CreateCardForm(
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
    let mut flow_item = use_signal(String::new);
    let mut plan_type = use_signal(String::new);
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
                    let result = api::create_card(&project_id, &board_id, &title(), &description(), &flow_item(), &plan_type()).await;
                    busy.set(false);
                    match result {
                        Ok(card) => {
                            created.set(Some(card.id));
                            title.write().clear();
                            description.write().clear();
                            flow_item.write().clear();
                            plan_type.write().clear();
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
            label { r#for: "new-card-flow", "Work type" }
            select { id: "new-card-flow", required: true, disabled: busy(), value: "{flow_item}", onchange: move |event| flow_item.set(event.value()),
                option { value: "", "Select work type" }
                option { value: "feature", "Feature" }
                option { value: "defect", "Defect" }
                option { value: "risk", "Risk" }
                option { value: "debt", "Debt" }
                option { value: "improvement", "Improvement" }
            }
            label { r#for: "new-card-plan", "Plan type" }
            select { id: "new-card-plan", required: true, disabled: busy(), value: "{plan_type}", onchange: move |event| plan_type.set(event.value()),
                option { value: "", "Select plan type" }
                option { value: "planned", "Planned" }
                option { value: "unplanned", "Unplanned" }
            }
            Button { primary: true, submit: true, disabled: busy(), "Create work item" }
            if let Some(message) = error() { ErrorNotice { message } }
        }
    }
}

#[component]
pub(super) fn MoveForm(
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
