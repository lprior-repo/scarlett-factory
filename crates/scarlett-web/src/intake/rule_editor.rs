use super::{
    ApiError, ErrorNotice, IntakeRoute, NAME_MAX, NewRoute, NewTarget, OLDER_EVENT, RoutePatch,
    Routes, STATUS_EVENTS, Target,
    conditions::{
        CONDITION_FIELDS, CONDITION_OPERATORS, condition_drafts, condition_group_editable,
        condition_group_operator, condition_patch, conditions_match, empty_condition_draft,
        read_when,
    },
    create_route, delete_route, form_text, load_routes, retest, update_route,
};
use dioxus::prelude::*;

fn rule_problem(name: &str, on: &[&str]) -> Option<&'static str> {
    if name.is_empty() {
        return Some("Name the rule.");
    }
    if name.chars().count() > NAME_MAX {
        return Some("Keep the rule name to 120 characters or fewer.");
    }
    if on.is_empty() {
        return Some("Choose at least one event.");
    }
    None
}

pub(super) struct RuleFields {
    name: String,
    enabled: bool,
    on: Vec<&'static str>,
    target_board: String,
    phase: Option<String>,
    move_to_board: Option<String>,
    join_closed_issue: bool,
    pub(super) when: Option<serde_json::Value>,
    pub(super) replace_when: bool,
    pub(super) clear_when: bool,
}

impl RuleFields {
    fn read(
        event: &Event<FormData>,
        events: &[&'static str],
        target: &Target,
    ) -> Result<Self, String> {
        let on = events
            .iter()
            .copied()
            .filter(|ev| event.get_first(ev).is_some())
            .collect();
        let name = form_text(event, "name")
            .map(|value| value.trim().to_owned())
            .unwrap_or_default();
        let enabled = event.get_first("enabled").is_some();
        let replace_when = event.get_first("replace-conditions").is_some()
            || event.get_first("conditions-enabled").is_some();
        let clear_when = event.get_first("clear-conditions").is_some();
        let when = if replace_when && !clear_when {
            read_when(event)?
        } else {
            None
        };
        let fields = Self {
            name,
            enabled,
            on,
            target_board: target.board_key.clone(),
            phase: target.phase_key.clone(),
            move_to_board: target.move_to_board_key.clone(),
            join_closed_issue: target.join_closed_issue,
            when,
            replace_when,
            clear_when,
        };
        if let Some(problem) = fields.problem() {
            Err(problem.to_owned())
        } else {
            Ok(fields)
        }
    }

    fn check_target(&self, catalog: Option<&crate::api::BoardCatalog>) -> Result<(), String> {
        let Some(catalog) = catalog else {
            return Err("Board catalog is unavailable.".into());
        };
        let valid = catalog.boards.iter().any(|board| {
            board.id == self.target_board
                && self
                    .phase
                    .as_ref()
                    .is_none_or(|phase| board.phases.iter().any(|p| p.id == *phase))
        });
        let valid_move = self
            .move_to_board
            .as_ref()
            .is_none_or(|target| catalog.boards.iter().any(|board| board.id == *target));
        if valid && valid_move {
            Ok(())
        } else {
            Err("Choose a valid target board, phase, and move destination.".into())
        }
    }

    fn problem(&self) -> Option<&'static str> {
        rule_problem(&self.name, &self.on)
    }

    fn target_changed(&self, saved: &Target) -> bool {
        self.target_board != saved.board_key
            || self.phase.as_deref() != saved.phase_key.as_deref()
            || self.move_to_board.as_deref() != saved.move_to_board_key.as_deref()
            || self.join_closed_issue != saved.join_closed_issue
    }

    fn target<'a>(
        &'a self,
        join_closed_issue: bool,
        extra: &'a serde_json::Map<String, serde_json::Value>,
    ) -> NewTarget<'a> {
        NewTarget {
            board_key: &self.target_board,
            phase_key: self.phase.as_deref(),
            move_to_board_key: self.move_to_board.as_deref(),
            join_closed_issue,
            extra,
        }
    }
}

fn edited_target(
    board_key: &str,
    phase_selection: &str,
    move_selection: &str,
    join_closed_issue: bool,
    extra: &serde_json::Map<String, serde_json::Value>,
) -> Result<Target, String> {
    let phase_key = if phase_selection.is_empty() {
        None
    } else {
        let (phase_board, phase_key) = phase_selection
            .split_once("::")
            .ok_or_else(|| "Choose a valid target phase.".to_owned())?;
        if phase_board != board_key {
            return Err("Choose a phase on the selected target board.".to_owned());
        }
        if phase_key.is_empty() {
            return Err("Choose a valid target phase.".to_owned());
        }
        Some(phase_key.to_owned())
    };
    Ok(Target {
        board_key: board_key.to_owned(),
        phase_key,
        move_to_board_key: (!move_selection.is_empty()).then(|| move_selection.to_owned()),
        join_closed_issue,
        extra: extra.clone(),
    })
}

fn route_patch<'a>(
    fields: &'a RuleFields,
    saved_name: &str,
    saved_enabled: bool,
    saved_target: &'a Target,
    saved_events: &'a [&'static str],
    conditions_edited: bool,
    revision: i64,
) -> RoutePatch<'a> {
    let target_changed = fields.target_changed(saved_target);
    RoutePatch {
        name: (fields.name != saved_name).then_some(fields.name.as_str()),
        enabled: (fields.enabled != saved_enabled).then_some(fields.enabled),
        when: condition_patch(fields, conditions_edited),
        target: target_changed
            .then(|| fields.target(fields.join_closed_issue, &saved_target.extra)),
        on: (fields.on.as_slice() != saved_events).then_some(fields.on.as_slice()),
        expected_revision: revision,
    }
}
#[derive(Clone, Copy)]
struct RouteDraft {
    routes: Routes,
    busy: Signal<bool>,
    notice: Signal<Option<String>>,
    on_deleted: EventHandler<String>,
    on_done: EventHandler<()>,
    error: Signal<Option<String>>,
    conflict: Signal<bool>,
    edited_name: Signal<String>,
    edited_events: Signal<Vec<&'static str>>,
    enabled: Signal<bool>,
    edited_target_board: Signal<String>,
    edited_target_phase: Signal<String>,
    edited_target_move: Signal<String>,
    edited_target_join_closed: Signal<bool>,
    condition_rows: Signal<Vec<super::conditions::ConditionDraft>>,
    condition_operator: Signal<&'static str>,
    conditions_edited: Signal<bool>,
    clear_conditions: Signal<bool>,
}

impl RouteDraft {
    fn reload(self, project_id: String) -> impl FnMut(MouseEvent) {
        let Self {
            mut routes,
            mut busy,
            on_done,
            mut error,
            ..
        } = self;
        {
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
        }
    }
    fn delete(
        self,
        project_id: String,
        route_id: String,
        name: String,
        revision: i64,
    ) -> impl FnMut(MouseEvent) {
        let Self {
            mut routes,
            mut busy,
            mut notice,
            on_deleted,
            on_done,
            mut conflict,
            ..
        } = self;
        {
            let (project, id, name) = (project_id.clone(), route_id.clone(), name);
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
        }
    }
    fn discard(
        self,
        route: IntakeRoute,
        saved_events: Vec<&'static str>,
        saved_phase_selection: String,
    ) -> impl FnMut(MouseEvent) {
        let Self {
            mut error,
            mut edited_name,
            mut edited_events,
            mut enabled,
            mut edited_target_board,
            mut edited_target_phase,
            mut edited_target_move,
            mut edited_target_join_closed,
            mut condition_rows,
            mut condition_operator,
            mut conditions_edited,
            mut clear_conditions,
            ..
        } = self;
        let saved_target = route.target.clone();
        let saved_when = route.when.clone();
        {
            let name = route.name.clone();
            let saved_events = saved_events.clone();
            let saved_target = saved_target.clone();
            let saved_phase_selection = saved_phase_selection.clone();
            let saved_when = saved_when.clone();
            move |_| {
                edited_name.set(name.clone());
                enabled.set(route.enabled);
                edited_events.set(saved_events.clone());
                edited_target_board.set(saved_target.board_key.clone());
                edited_target_phase.set(saved_phase_selection.clone());
                edited_target_move.set(saved_target.move_to_board_key.clone().unwrap_or_default());
                edited_target_join_closed.set(saved_target.join_closed_issue);
                condition_rows.set(condition_drafts(saved_when.as_ref()));
                condition_operator.set(condition_group_operator(saved_when.as_ref()));
                conditions_edited.set(false);
                clear_conditions.set(false);
                error.set(None);
            }
        }
    }
    fn submit(
        self,
        save_project: String,
        route: IntakeRoute,
        catalog: Option<crate::api::BoardCatalog>,
        events: Vec<&'static str>,
        saved_events: Vec<&'static str>,
        revision: i64,
    ) -> impl FnMut(Event<FormData>) {
        let Self {
            mut busy,
            mut error,
            conflict,
            conditions_edited,
            edited_target_board,
            edited_target_phase,
            edited_target_move,
            edited_target_join_closed,
            ..
        } = self;
        let route_id = route.id.clone();
        let saved_target = route.target.clone();
        move |event: Event<FormData>| {
            event.prevent_default();
            if busy() || conflict() {
                return;
            }
            let conditions_edited = conditions_edited();
            let target = match edited_target(
                &edited_target_board(),
                &edited_target_phase(),
                &edited_target_move(),
                edited_target_join_closed(),
                &saved_target.extra,
            ) {
                Ok(target) => target,
                Err(problem) => {
                    error.set(Some(problem));
                    return;
                }
            };
            let fields = match RuleFields::read(&event, &events, &target) {
                Ok(fields) => fields,
                Err(problem) => {
                    error.set(Some(problem));
                    return;
                }
            };
            if fields.target_changed(&saved_target)
                && let Err(problem) = fields.check_target(catalog.as_ref())
            {
                error.set(Some(problem));
                return;
            }
            busy.set(true);
            error.set(None);
            let (project, id) = (save_project.clone(), route_id.clone());
            let (saved_name, saved_enabled, target, events) = (
                route.name.clone(),
                route.enabled,
                saved_target.clone(),
                saved_events.clone(),
            );
            spawn(async move {
                let patch = route_patch(
                    &fields,
                    &saved_name,
                    saved_enabled,
                    &target,
                    &events,
                    conditions_edited,
                    revision,
                );
                let outcome = update_route(&project, &id, &patch).await;
                self.saved(outcome);
            });
        }
    }
    fn saved(self, outcome: Result<(), ApiError>) {
        let Self {
            mut busy,
            mut routes,
            on_done,
            mut conflict,
            mut error,
            ..
        } = self;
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
    }
    fn target_fields(
        self,
        route: &IntakeRoute,
        shown: Option<crate::api::BoardCatalog>,
    ) -> Element {
        let Self {
            busy,
            mut edited_target_board,
            mut edited_target_phase,
            mut edited_target_move,
            ..
        } = self;
        let (missing_phase, missing_move) = self.missing_targets(route, &shown);
        rsx! {
            label { r#for: "edit-target-board-{route.id}", "Board" }
            select { id: "edit-target-board-{route.id}", name: "target-board", value: "{edited_target_board}", disabled: busy(),
                oninput: move |event| {
                    edited_target_board.set(event.value());
                    edited_target_phase.set(String::new());
                },
            if let Some(catalog) = &shown {
                if !catalog.boards.iter().any(|board| board.id == route.target.board_key) {
                        option { value: "{route.target.board_key}", selected: edited_target_board() == route.target.board_key, "Unavailable board: {route.target.board_key}" }
                    }
                    for board in &catalog.boards {
                        option { key: "{board.id}", value: "{board.id}", selected: board.id == edited_target_board(), "{board.title}" }
                    }
                } else {
                    option { value: "{route.target.board_key}", selected: edited_target_board() == route.target.board_key, "{route.target.board_key}" }
                }
            }
            label { r#for: "edit-target-phase-{route.id}", "Phase" }
            select { id: "edit-target-phase-{route.id}", name: "target-phase", value: "{edited_target_phase}", disabled: busy(),
                oninput: move |event| edited_target_phase.set(event.value()),
                option { value: "", selected: edited_target_phase().is_empty(), "No phase" }
                if let Some(phase_key) = &missing_phase {
                    option { value: "{route.target.board_key}::{phase_key}",
                        selected: edited_target_phase() == format!("{}::{phase_key}", route.target.board_key),
                        "Unavailable phase: {phase_key}" }
                }
                if let Some(catalog) = &shown {
                    for board in &catalog.boards {
                        if board.id == edited_target_board() {
                            for phase in &board.phases {
                                option { key: "{board.id}::{phase.id}", value: "{board.id}::{phase.id}",
                                    selected: edited_target_phase() == format!("{}::{}", board.id, phase.id),
                                    "{board.title} · {phase.title}" }
                            }
                        }
                    }
                }
            }
            label { r#for: "edit-target-move-{route.id}", "Move existing card to board" }
            select { id: "edit-target-move-{route.id}", name: "target-move-board", value: "{edited_target_move}", disabled: busy(),
                oninput: move |event| edited_target_move.set(event.value()),
                option { value: "", selected: edited_target_move().is_empty(), "Do not move" }
                if let Some(move_to) = &missing_move {
                    option { value: "{move_to}", selected: *move_to == edited_target_move(), "Unavailable board: {move_to}" }
                }
                if let Some(catalog) = &shown {
                    for board in &catalog.boards {
                        option { key: "{board.id}", value: "{board.id}", selected: board.id == edited_target_move(), "{board.title}" }
                    }
                }
            }
        }
    }
    fn missing_targets(
        self,
        route: &IntakeRoute,
        shown: &Option<crate::api::BoardCatalog>,
    ) -> (Option<String>, Option<String>) {
        let saved_target = &route.target;
        let edited_target_board = self.edited_target_board;
        let missing_phase = route.target.phase_key.clone().filter(|phase_key| {
            edited_target_board() == saved_target.board_key
                && !shown.as_ref().is_some_and(|catalog| {
                    catalog.boards.iter().any(|board| {
                        board.id == route.target.board_key
                            && board.phases.iter().any(|phase| phase.id == *phase_key)
                    })
                })
        });
        let missing_move = route.target.move_to_board_key.clone().filter(|move_to| {
            !shown
                .as_ref()
                .is_some_and(|catalog| catalog.boards.iter().any(|board| board.id == *move_to))
        });

        (missing_phase, missing_move)
    }
    fn condition_fields(self, route: &IntakeRoute) -> Element {
        let Self {
            busy,
            mut condition_rows,
            mut condition_operator,
            mut conditions_edited,
            mut clear_conditions,
            ..
        } = self;
        let saved_when = route.when.clone();
        let condition_editable = condition_group_editable(route.when.as_ref());
        let mut reset_conditions = {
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
        let when_changed = conditions_edited();
        rsx! {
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
        {self.condition_list()}
                    } else if route.when.is_some() {
                        p { class: "muted", role: "status", "Saved conditions use a nested or unsupported expression. They are preserved unchanged; edit other rule fields without replacing them." }
                    }
        }
    }
    fn condition_list(self) -> Element {
        let Self {
            busy,
            mut condition_rows,
            mut condition_operator,
            mut conditions_edited,
            mut clear_conditions,
            ..
        } = self;
        let rows = condition_rows();
        let condition_op = condition_operator();
        rsx! {
            fieldset {
                legend { "Conditions (AND or OR)" }
            select { name: "conditions-operator", aria_label: "Condition group operator", disabled: busy(), value: "{condition_op}",
                oninput: move |event| {
                    condition_operator.set(if event.value() == "OR" { "OR" } else { "AND" });
                    conditions_edited.set(true);
                    clear_conditions.set(false);
                },
                option { value: "AND", selected: condition_op == "AND", "AND" }
                option { value: "OR", selected: condition_op == "OR", "OR" }
            }
            input { r#type: "hidden", name: "condition-count", value: "{rows.len()}" }
            for (index, row) in rows.iter().enumerate() {
                {self.condition_row(index, row)}
            }
            button { r#type: "button", disabled: busy() || rows.len() >= 20,
                onclick: move |_| {
                    condition_rows.with_mut(|rows| rows.push(empty_condition_draft()));
                    conditions_edited.set(true);
                    clear_conditions.set(false);
                }, "Add condition" }
            if rows.len() > 1 {
                button { r#type: "button", disabled: busy(), onclick: move |_| {
                    condition_rows.with_mut(|rows| { rows.pop(); });
                    conditions_edited.set(true);
                    clear_conditions.set(false);
                }, "Remove last condition" }
            }
            }
        }
    }
    fn condition_row(self, index: usize, row: &super::conditions::ConditionDraft) -> Element {
        let Self {
            busy,
            mut condition_rows,
            mut conditions_edited,
            mut clear_conditions,
            ..
        } = self;
        rsx! {
            fieldset { key: "condition-{index}",
                input { r#type: "hidden", name: "condition-{index}-original-field", value: "{row.field}" }
                input { r#type: "hidden", name: "condition-{index}-original-operator", value: "{row.operator}" }
                select { name: "condition-{index}-field", aria_label: "Condition {index} field", disabled: busy(), value: "{row.field}",
                    oninput: move |event| {
                        condition_rows.with_mut(|rows| rows[index].field = event.value());
                        conditions_edited.set(true);
                        clear_conditions.set(false);
                    },
                    for field in CONDITION_FIELDS {
                        option { value: "{field}", selected: row.field == *field, "{field}" }
                    }
                }
                select { name: "condition-{index}-operator", aria_label: "Condition {index} operator", disabled: busy(), value: "{row.operator}",
                    oninput: move |event| {
                        let operator = event.value();
                        let was_list = matches!(row.operator.as_str(), "in" | "not_in");
                        let is_list = matches!(operator.as_str(), "in" | "not_in");
                        condition_rows.with_mut(|rows| {
                            rows[index].operator = operator;
                            if was_list && !is_list {
                                rows[index].value = rows[index].value.trim_end_matches('\n').to_owned();
                            }
                        });
                        conditions_edited.set(true);
                        clear_conditions.set(false);
                    },
                    for operator in CONDITION_OPERATORS {
                        option { value: "{operator}", selected: row.operator == *operator, "{operator}" }
                    }
                }
                if !matches!(row.operator.as_str(), "exists" | "not_exists") {
                    select { name: "condition-{index}-value-type", aria_label: "Condition {index} value type", disabled: busy(), value: "{row.value_type}",
                        oninput: move |event| {
                            condition_rows.with_mut(|rows| rows[index].value_type = match event.value().as_str() { "number" => "number", "boolean" => "boolean", "mixed" => "mixed", _ => "string" });
                            conditions_edited.set(true);
                            clear_conditions.set(false);
                        },
                        option { value: "string", selected: row.value_type == "string", "Text" }
                        option { value: "number", selected: row.value_type == "number", "Number" }
                        option { value: "boolean", selected: row.value_type == "boolean", "True / false" }
                        if matches!(row.operator.as_str(), "in" | "not_in") {
                            option { value: "mixed", selected: row.value_type == "mixed", "Mixed scalar list" }
                        }
                    }
                    label { "Value (lists: one value per line)"
                        textarea { name: "condition-{index}-value", disabled: busy(), value: "{row.value}",
                            oninput: move |event| {
                                condition_rows.with_mut(|rows| rows[index].value = event.value());
                                conditions_edited.set(true);
                                clear_conditions.set(false);
                            } }
                    }
                }
            }
        }
    }
    fn event_fields(self, events: &[&'static str]) -> Element {
        let Self {
            busy,
            mut edited_events,
            ..
        } = self;
        let checked = edited_events();
        rsx! {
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
        }
    }
    fn changed(
        self,
        route: &IntakeRoute,
        saved_phase_selection: &str,
        triggers_changed: bool,
    ) -> bool {
        let Self {
            edited_name,
            enabled,
            edited_target_board,
            edited_target_phase,
            edited_target_move,
            edited_target_join_closed,
            condition_rows,
            condition_operator,
            conditions_edited,
            clear_conditions,
            ..
        } = self;
        let saved_target = &route.target;
        let condition_editable = condition_group_editable(route.when.as_ref());
        let rows = condition_rows();
        let condition_op = condition_operator();
        let name = edited_name();

        let enabled_value = enabled();

        let when_changed = conditions_edited();
        let condition_rows_changed =
            condition_editable && !conditions_match(&rows, condition_op, route.when.as_ref());
        let target_changed = edited_target_board() != saved_target.board_key
            || edited_target_phase() != saved_phase_selection
            || edited_target_move() != saved_target.move_to_board_key.clone().unwrap_or_default()
            || edited_target_join_closed() != saved_target.join_closed_issue;
        name != route.name
            || triggers_changed
            || enabled_value != route.enabled
            || when_changed
            || condition_rows_changed
            || target_changed
            || clear_conditions()
    }
    fn basic_fields(self, route: &IntakeRoute) -> Element {
        let Self {
            mut edited_name,
            mut enabled,
            busy,
            ..
        } = self;
        let name = edited_name();
        let enabled_value = enabled();
        rsx! {
            label { r#for: "edit-name-{route.id}", "Name" }
            input {
                id: "edit-name-{route.id}",
                name: "name",
                value: "{name}",
                disabled: busy(),
                required: true,
                oninput: move |event| edited_name.set(event.value()),
            }
            label {
                input {
                    r#type: "checkbox",
                    name: "enabled",
                    checked: enabled_value,
                    disabled: busy(),
                    onchange: move |event| enabled.set(event.checked()),
                }
                "Enabled"
            }
        }
    }
    fn join_field(self) -> Element {
        let Self {
            mut edited_target_join_closed,
            busy,
            ..
        } = self;
        rsx! {
            input {
                r#type: "hidden",
                name: "target-join-closed-present",
                value: "true",
            }
            if edited_target_join_closed() {
                label {
                    input {
                        r#type: "checkbox",
                        name: "target-join-closed",
                        checked: true,
                        disabled: busy(),
                        onchange: move |event| edited_target_join_closed.set(event.checked()),
                    }
                    "Join pull requests to their closed issue"
                }
            } else {
                label {
                    input {
                        r#type: "checkbox",
                        name: "target-join-closed",
                        disabled: true,
                        onchange: move |event| edited_target_join_closed.set(event.checked()),
                    }
                    "Join pull requests to their closed issue"
                }
            }
        }
    }
    fn view(
        self,
        project_id: String,
        route: IntakeRoute,
        retest: Option<retest::Subject>,
        event_lists: (Vec<&'static str>, Vec<&'static str>),
        saved_phase_selection: String,
        revision: i64,
    ) -> Element {
        let Self {
            busy,
            on_done,
            error,
            conflict,
            edited_name,
            edited_events,
            enabled,
            edited_target_board,
            edited_target_phase,
            edited_target_move,
            edited_target_join_closed,
            condition_rows,
            condition_operator,
            conditions_edited,
            clear_conditions,
            ..
        } = self;
        let (events, saved_events) = event_lists;
        let checked = edited_events();
        let triggers_changed = checked != saved_events;
        let changed = self.changed(&route, &saved_phase_selection, triggers_changed);
        let condition_rows_read = condition_rows.read();
        let conditions_valid = condition_rows_read.is_empty()
            || condition_rows_read.iter().all(|row| {
                matches!(row.operator.as_str(), "exists" | "not_exists")
                    || crate::intake::conditions::condition_value(row).is_some()
            });
        drop(condition_rows_read);
        let preview =
            changed && rule_problem(edited_name().trim(), &checked).is_none() && conditions_valid;
        let retest_edit = retest.as_ref().map(|_| {
            let rows = condition_rows.read();
            let rows_read = !rows.is_empty();
            let when = if clear_conditions() {
                Some(serde_json::Value::Null)
            } else if conditions_edited() && rows_read {
                super::retest::when_from_rows(
                    &rows,
                    &condition_operator.read(),
                    clear_conditions(),
                    conditions_edited(),
                )
            } else {
                route.when.clone()
            };
            let move_selection = edited_target_move.read().clone();
            super::retest::Edit {
                name: edited_name.read().trim().to_owned(),
                enabled: enabled(),
                when,
                target_board: edited_target_board.read().clone(),
                phase_key: super::retest::phase_key_from_selection(&edited_target_phase.read()),
                move_to_board_key: (!move_selection.is_empty()).then_some(move_selection),
                join_closed_issue: edited_target_join_closed(),
                on: checked.iter().map(|event| (*event).to_owned()).collect(),
                saved_board_key: route.target.board_key.clone(),
            }
        });
        let catalog = use_board_catalog();
        let reload = self.reload(project_id.clone());
        let discard = self.discard(route.clone(), saved_events.clone(), saved_phase_selection);
        let delete = self.delete(
            project_id.clone(),
            route.id.clone(),
            route.name.clone(),
            revision,
        );
        let submit = self.submit(
            project_id.clone(),
            route.clone(),
            catalog.clone(),
            events.clone(),
            saved_events,
            revision,
        );
        rsx! {
            form { class: "intake-editor", "data-testid": "intake-route-editor",
                onsubmit: submit,
                {self.basic_fields(&route)}
                {self.target_fields(&route,catalog)}
                {self.join_field()}
                {self.condition_fields(&route)}
                {self.event_fields(&events)}
                {retest_controls(retest, retest_edit, preview, project_id, busy)}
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
}
fn retest_controls(
    retest: Option<retest::Subject>,
    edit: Option<super::retest::Edit>,
    preview: bool,
    project_id: String,
    busy: Signal<bool>,
) -> Element {
    let back_to_test = retest
        .as_ref()
        .map(|test| (test.on_back, test.subject.clone()));
    rsx! {
        if let Some((on_back, subject)) = back_to_test {
            button {
                r#type: "button",
                disabled: busy(),
                onclick: move |_| on_back.call(Some(subject.clone())),
                "Back to test"
            }
        }
        if preview && let (Some(test), Some(edit)) = (retest, edit) {
            retest::Comparison { project_id, subject: test, edit }
        }
    }
}
fn use_board_catalog() -> Option<crate::api::BoardCatalog> {
    let shell = use_context::<crate::shell::FactoryShellData>();
    shell
        .read()
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .map(|(_, catalog)| catalog.clone())
}

fn route_events(route: &IntakeRoute) -> (Vec<&'static str>, Vec<&'static str>) {
    let events: Vec<&'static str> = STATUS_EVENTS
        .into_iter()
        .chain(
            route
                .on
                .iter()
                .any(|on| on == OLDER_EVENT)
                .then_some(OLDER_EVENT),
        )
        .collect();
    let saved_events: Vec<_> = events
        .iter()
        .copied()
        .filter(|ev| route.on.iter().any(|on| on == ev))
        .collect();

    (events, saved_events)
}
#[component]
pub(super) fn RouteEditor(
    project_id: String,
    route: IntakeRoute,
    retest: Option<retest::Subject>,
    routes: Routes,
    busy: Signal<bool>,
    notice: Signal<Option<String>>,
    on_deleted: EventHandler<String>,
    on_done: EventHandler<()>,
) -> Element {
    let error = use_signal(|| None::<String>);
    let conflict = use_signal(|| false);
    let baseline_revision = use_signal(|| route.revision);
    let (events, saved_events) = route_events(&route);
    let edited_name = use_signal(|| route.name.clone());
    let edited_events = use_signal(|| saved_events.clone());
    let enabled = use_signal(|| route.enabled);
    let saved_target = route.target.clone();
    let edited_target_board = use_signal(|| saved_target.board_key.clone());
    let saved_phase_selection = saved_target
        .phase_key
        .as_deref()
        .map(|phase| format!("{}::{phase}", saved_target.board_key))
        .unwrap_or_default();
    let edited_target_phase = use_signal(|| saved_phase_selection.clone());
    let edited_target_move =
        use_signal(|| saved_target.move_to_board_key.clone().unwrap_or_default());
    let edited_target_join_closed = use_signal(|| saved_target.join_closed_issue);
    let condition_rows = use_signal(|| condition_drafts(route.when.as_ref()));
    let condition_operator = use_signal(|| condition_group_operator(route.when.as_ref()));
    let conditions_edited = use_signal(|| false);
    let clear_conditions = use_signal(|| false);
    let draft = RouteDraft {
        routes,
        busy,
        notice,
        on_deleted,
        on_done,
        error,
        conflict,
        edited_name,
        edited_events,
        enabled,
        edited_target_board,
        edited_target_phase,
        edited_target_move,
        edited_target_join_closed,
        condition_rows,
        condition_operator,
        conditions_edited,
        clear_conditions,
    };
    draft.view(
        project_id,
        route,
        retest,
        (events, saved_events),
        saved_phase_selection,
        baseline_revision(),
    )
}
#[cfg(test)]
#[path = "rule_tests.rs"]
mod intake_rule_tests;

#[path = "rule_editor/form.rs"]
pub(super) mod form;
