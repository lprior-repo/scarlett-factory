use super::*;

fn draft_conditions(
    busy: Signal<bool>,
    mut draft_conditions_enabled: Signal<bool>,
    mut draft_condition_rows: Signal<Vec<super::super::conditions::ConditionDraft>>,
    mut draft_condition_operator: Signal<String>,
) -> Element {
    let rows = draft_condition_rows.read();
    rsx! {
        label { input { r#type: "checkbox", name: "conditions-enabled", checked: draft_conditions_enabled(), disabled: busy(),
            onchange: move |event| draft_conditions_enabled.set(event.checked()) }
            "Add condition" }
        if draft_conditions_enabled() {
            fieldset {
                legend { "Condition (AND or OR)" }
            select { name: "conditions-operator", aria_label: "Condition group operator", disabled: busy(), value: "{draft_condition_operator}",
                oninput: move |event| draft_condition_operator.set(event.value()),
                option { value: "AND", selected: draft_condition_operator() == "AND", "AND" }
                option { value: "OR", selected: draft_condition_operator() == "OR", "OR" }
            }
            input { r#type: "hidden", name: "condition-count", value: "{draft_condition_rows.read().len()}" }
            for (index, row) in rows.iter().enumerate() {
                fieldset { key: "draft-condition-{index}",
                    select { name: "condition-{index}-field", aria_label: "Condition {index} field", disabled: busy(), value: "{row.field}",
                        oninput: move |event| draft_condition_rows.with_mut(|rows| rows[index].field = event.value()),
                        for field in CONDITION_FIELDS {
                            option { value: "{field}", selected: row.field == *field, "{field}" }
                        }
                    }
                    select { name: "condition-{index}-operator", aria_label: "Condition {index} operator", disabled: busy(), value: "{row.operator}",
                        oninput: {
                            let row_operator = row.operator.clone();
                            move |event: FormEvent| {
                            let operator = event.value();
                            let was_list = matches!(row_operator.as_str(), "in" | "not_in");
                            let is_list = matches!(operator.as_str(), "in" | "not_in");
                            draft_condition_rows.with_mut(|rows| {
                                rows[index].operator = operator;
                                if was_list && !is_list {
                                    rows[index].value = rows[index].value.trim_end_matches('\n').to_owned();
                                }
                            });
                            }
                        },
                        for operator in CONDITION_OPERATORS {
                            option { value: "{operator}", selected: row.operator == *operator, "{operator}" }
                        }
                    }
                    if !matches!(row.operator.as_str(), "exists" | "not_exists") {
                        select { name: "condition-{index}-value-type", aria_label: "Condition {index} value type", disabled: busy(), value: "{row.value_type}",
                            oninput: move |event| draft_condition_rows.with_mut(|rows| rows[index].value_type = match event.value().as_str() { "number" => "number", "boolean" => "boolean", "mixed" => "mixed", _ => "string" }),
                            option { value: "string", selected: row.value_type == "string", "Text" }
                            option { value: "number", selected: row.value_type == "number", "Number" }
                            option { value: "boolean", selected: row.value_type == "boolean", "True / false" }
                            if matches!(row.operator.as_str(), "in" | "not_in") {
                                option { value: "mixed", selected: row.value_type == "mixed", "Mixed scalar list" }
                            }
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
    }
}
fn draft_target(
    busy: Signal<bool>,
    mut draft_board: Signal<String>,
    mut draft_phase: Signal<String>,
    mut draft_move: Signal<String>,
    catalog: Option<crate::api::BoardCatalog>,
) -> Element {
    let missing_draft_phase = draft_phase()
        .split_once("::")
        .filter(|(board_id, phase_key)| {
            *board_id == draft_board()
                && !catalog.as_ref().is_some_and(|catalog| {
                    catalog.boards.iter().any(|board| {
                        board.id == *board_id
                            && board.phases.iter().any(|phase| phase.id == *phase_key)
                    })
                })
        })
        .map(|(_, phase_key)| phase_key.to_owned());
    rsx! {
        label { r#for: "draft-target-board", "Target board" }
        select { id: "draft-target-board", name: "target-board", required: true,
            value: "{draft_board}", disabled: busy(),
            oninput: move |event| {
                draft_board.set(event.value());
                draft_phase.set(String::new());
            },
            if let Some(catalog) = &catalog {
                for board in &catalog.boards {
                    option { key: "{board.id}", value: "{board.id}", selected: board.id == draft_board(), "{board.title}" }
                }
            }
        }
        label { r#for: "draft-target-phase", "Target phase" }
        select { id: "draft-target-phase", name: "target-phase", disabled: busy(), value: "{draft_phase}",
            oninput: move |event| draft_phase.set(event.value()),
            option { value: "", selected: draft_phase().is_empty(), "No phase" }
            if let Some(catalog) = &catalog {
                for board in &catalog.boards {
                    if board.id == draft_board() {
                        for phase in &board.phases {
                            option { key: "{board.id}::{phase.id}", value: "{board.id}::{phase.id}",
                                selected: draft_phase() == format!("{}::{}", board.id, phase.id), "{phase.title}" }
                        }
                    }
                }
            }
            if let Some(phase_key) = &missing_draft_phase {
                option { value: "{draft_phase}", selected: true, "Unavailable phase: {phase_key}" }
            }
        }
        label { r#for: "draft-target-move", "Move existing card to board" }
        select { id: "draft-target-move", name: "target-move-board", disabled: busy(), value: "{draft_move}",
            oninput: move |event| draft_move.set(event.value()),
            option { value: "", selected: draft_move().is_empty(), "Do not move" }
            if let Some(catalog) = &catalog {
                for board in &catalog.boards {
                    option { value: "{board.id}", selected: board.id == draft_move(), "{board.title}" }
                }
            }
        }
    }
}
struct CreateRule {
    project_id: String,
    notice: Signal<Option<String>>,
    refresh: EventHandler<()>,
    on_done: EventHandler<()>,
    busy: Signal<bool>,
    error: Signal<Option<String>>,
    draft_board: Signal<String>,
    draft_phase: Signal<String>,
    draft_move: Signal<String>,
}
impl CreateRule {
    fn submit(self, catalog: Option<crate::api::BoardCatalog>) -> impl FnMut(Event<FormData>) {
        let Self {
            project_id,
            mut notice,
            refresh,
            on_done,
            mut busy,
            mut error,
            draft_board,
            draft_phase,
            draft_move,
        } = self;
        move |event: Event<FormData>| {
            event.prevent_default();
            let initial_target = match super::edited_target(
                &draft_board(),
                &draft_phase(),
                &draft_move(),
                false,
                &serde_json::Map::new(),
            ) {
                Ok(target) => target,
                Err(problem) => {
                    error.set(Some(problem));
                    return;
                }
            };
            let fields = match RuleFields::read(&event, &STATUS_EVENTS, &initial_target) {
                Ok(fields) => fields,
                Err(problem) => {
                    error.set(Some(problem));
                    return;
                }
            };
            if let Err(problem) = fields.check_target(catalog.as_ref()) {
                error.set(Some(problem));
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
        }
    }
}
#[component]
pub(in crate::intake) fn RuleForm(
    project_id: String,
    board_key: String,
    notice: Signal<Option<String>>,
    refresh: EventHandler<()>,
    on_done: EventHandler<()>,
) -> Element {
    let busy = use_signal(|| false);
    let error = use_signal(|| None::<String>);
    let catalog = use_board_catalog();
    let draft_board = use_signal(|| board_key.clone());
    let draft_phase = use_signal(String::new);
    let draft_move = use_signal(String::new);
    let draft_condition_rows = use_signal(|| vec![empty_condition_draft()]);
    let draft_condition_operator = use_signal(|| "AND".to_owned());
    let draft_conditions_enabled = use_signal(|| false);
    let create = CreateRule {
        project_id,
        notice,
        refresh,
        on_done,
        busy,
        error,
        draft_board,
        draft_phase,
        draft_move,
    };
    let submit = create.submit(catalog.clone());
    rsx! {
        form { class: "intake-editor", "data-testid": "intake-draft-form",
                onsubmit: submit,
            label { r#for: "draft-name", "Name" }
            input { id: "draft-name", name: "name", required: true }
            {draft_target(busy,draft_board,draft_phase,draft_move,catalog)}
            label { input { r#type: "checkbox", name: "enabled", checked: true } "Enabled" }
            {draft_conditions(busy,draft_conditions_enabled,draft_condition_rows,draft_condition_operator)}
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
