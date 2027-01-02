use std::rc::Rc;

use dioxus::prelude::*;

use super::{IntakeRoute, RouteList, in_order};
use crate::{
    intake::conditions::{CONDITION_FIELDS, CONDITION_OPERATORS, condition_value},
    intake_test::{DraftBoard, DraftEvents, DraftRule, DraftTarget, compare_rules},
    shell::ErrorNotice,
    shell::FactoryShellData,
};

#[derive(Clone, PartialEq)]
pub(super) struct Edit {
    pub(super) name: String,
    pub(super) enabled: bool,
    pub(super) when: Option<serde_json::Value>,
    pub(super) target_board: String,
    pub(super) phase_key: Option<String>,
    pub(super) move_to_board_key: Option<String>,
    pub(super) join_closed_issue: bool,
    pub(super) on: Vec<String>,
    pub(super) saved_board_key: String,
}

impl Edit {
    #[cfg(test)]
    pub(super) fn for_rule(route: &IntakeRoute, on: Vec<String>) -> Self {
        Self {
            name: route.name.clone(),
            enabled: route.enabled,
            when: route.when.clone(),
            target_board: route.target.board_key.clone(),
            phase_key: route.target.phase_key.clone(),
            move_to_board_key: route.target.move_to_board_key.clone(),
            join_closed_issue: route.target.join_closed_issue,
            on,
            saved_board_key: route.target.board_key.clone(),
        }
    }
}

pub(super) fn when_from_rows(
    rows: &[crate::intake::conditions::ConditionDraft],
    operator: &str,
    clear_conditions: bool,
    edited: bool,
) -> Option<serde_json::Value> {
    if clear_conditions || (edited && rows.is_empty()) {
        return Some(serde_json::Value::Null);
    }
    if rows.is_empty() {
        return None;
    }
    let mut conditions = Vec::with_capacity(rows.len());
    for row in rows {
        if !CONDITION_FIELDS.contains(&row.field.as_str())
            || !CONDITION_OPERATORS.contains(&row.operator.as_str())
        {
            return None;
        }
        let mut condition = serde_json::Map::new();
        condition.insert("field".into(), row.field.clone().into());
        condition.insert("operator".into(), row.operator.clone().into());
        if !matches!(row.operator.as_str(), "exists" | "not_exists") {
            let Some(value) = condition_value(row) else {
                return None;
            };
            condition.insert("value".into(), value);
        }
        conditions.push(serde_json::Value::Object(condition));
    }
    Some(serde_json::json!({"operator": operator, "conditions": conditions}))
}

pub(super) fn phase_key_from_selection(selection: &str) -> Option<String> {
    selection
        .split_once("::")
        .and_then(|(_, phase)| (!phase.is_empty()).then(|| phase.to_owned()))
}

fn draft_rule<'a>(route: &'a IntakeRoute) -> DraftRule<'a> {
    DraftRule {
        id: &route.id,
        name: &route.name,
        enabled: route.enabled,
        when: route.when.as_ref(),
        target: DraftTarget {
            phase_key: route.target.phase_key.as_deref(),
            move_to_board_key: route.target.move_to_board_key.as_deref(),
            join_closed_issue: route.target.join_closed_issue,
        },
        on: DraftEvents::Saved(&route.on),
    }
}

fn draft_rule_for<'a>(route: &'a IntakeRoute, edit: &'a Edit) -> DraftRule<'a> {
    DraftRule {
        id: &route.id,
        name: &edit.name,
        enabled: edit.enabled,
        when: edit.when.as_ref(),
        target: DraftTarget {
            phase_key: edit.phase_key.as_deref(),
            move_to_board_key: edit.move_to_board_key.as_deref(),
            join_closed_issue: edit.join_closed_issue,
        },
        on: DraftEvents::Edited(&edit.on),
    }
}

fn draft_boards<'a>(
    rules: &'a [IntakeRoute],
    edit: &'a Edit,
    rule_id: &str,
) -> Vec<DraftBoard<'a>> {
    let mut boards = Vec::new();
    if edit.target_board == edit.saved_board_key {
        boards.push(DraftBoard {
            board_key: &edit.target_board,
            routes: in_order(rules)
                .iter()
                .filter(|route| route.target.board_key == edit.target_board)
                .map(|route| {
                    if route.id == rule_id {
                        draft_rule_for(route, edit)
                    } else {
                        draft_rule(route)
                    }
                })
                .collect(),
        });
    } else {
        let saved_board = in_order(rules)
            .iter()
            .filter(|route| route.target.board_key == edit.saved_board_key)
            .map(|route| {
                if route.id == rule_id {
                    None
                } else {
                    Some(draft_rule(route))
                }
            })
            .collect::<Vec<_>>();
        boards.push(DraftBoard {
            board_key: &edit.saved_board_key,
            routes: saved_board.into_iter().flatten().collect(),
        });
        let mut target_rules = in_order(rules)
            .iter()
            .filter(|route| route.target.board_key == edit.target_board)
            .map(|route| draft_rule(*route))
            .collect::<Vec<_>>();
        if let Some(route) = rules.iter().find(|route| route.id == rule_id) {
            target_rules.push(draft_rule_for(route, edit));
        }
        boards.push(DraftBoard {
            board_key: &edit.target_board,
            routes: target_rules,
        });
    }
    boards
}

#[derive(Clone, PartialEq)]
pub(super) struct Subject {
    pub(super) rule_id: String,
    pub(super) board_key: String,
    pub(super) subject: String,
    pub(super) saved: Rc<RouteList>,
    pub(super) on_back: EventHandler<Option<String>>,
}

#[component]
pub(super) fn Comparison(project_id: String, subject: Subject, edit: Edit) -> Element {
    let shell = use_context::<FactoryShellData>();
    let baseline_project = project_id.clone();
    let baseline_subject = subject.subject.clone();
    let baseline = use_resource(use_reactive!(|(baseline_project, baseline_subject)| {
        async move { compare_rules(&baseline_project, &baseline_subject, None).await }
    }));
    let draft = use_resource(use_reactive!(|(project_id, subject, edit)| {
        async move {
            let boards = draft_boards(&subject.saved.intake_routes, &edit, &subject.rule_id);
            compare_rules(&project_id, &subject.subject, Some(&boards)).await
        }
    }));
    let checking = matches!(*baseline.state().read(), UseResourceState::Pending)
        || matches!(*draft.state().read(), UseResourceState::Pending);
    let shell = shell.read();
    let catalog = shell
        .as_ref()
        .and_then(|data| data.as_ref().ok())
        .map(|(_, catalog)| catalog);
    rsx! {
        section { aria_label: "Retest with unsaved rule", "data-testid": "intake-rule-retest", aria_busy: checking,
            if checking {
                p { role: "status", "Retesting with your unsaved rule…" }
            } else {
                match (&*draft.read(), &*baseline.read()) {
                    (Some(Err(error)), _) | (_, Some(Err(error))) => rsx! { ErrorNotice { message: error.to_string() } },
                    (Some(Ok(draft)), Some(Ok(baseline))) => rsx! {
                        p { strong { "{draft.title()}" } }
                        dl {
                            dt { "Saved rules" }
                            dd { "{baseline.placement_label(catalog)}" }
                            dt { "With your changes" }
                            dd { "{draft.placement_label(catalog)}" }
                        }
                    },
                    _ => rsx! {},
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Edit, IntakeRoute, draft_boards};

    fn board_with_edit<'a>(
        board_key: &'a str,
        rule_id: &str,
        rules: &'a [IntakeRoute],
        on: &'a [&'a str],
    ) -> super::DraftBoard<'a> {
        let edit: &'a Edit = Box::leak(Box::new(Edit::for_rule(
            &rules
                .iter()
                .find(|route| route.id == rule_id)
                .expect("edited rule"),
            on.iter().map(|event| (*event).to_owned()).collect(),
        )));
        let mut boards = draft_boards(rules, &edit, rule_id);
        boards.retain(|board| board.board_key == board_key);
        boards.into_iter().next().expect("target board")
    }
    use crate::intake::Target;
    use serde_json::json;

    fn route(id: &str, board_key: &str, position: i64) -> IntakeRoute {
        IntakeRoute {
            id: id.to_owned(),
            name: format!("Rule {id}"),
            enabled: true,
            position,
            revision: 1,
            when: None,
            target: Target {
                board_key: board_key.to_owned(),
                phase_key: Some(format!("{board_key}-phase")),
                move_to_board_key: Some(format!("{board_key}-destination")),
                join_closed_issue: true,
                extra: serde_json::Map::new(),
            },
            on: vec![format!("{id}.event")],
            problems: Vec::new(),
        }
    }

    #[test]
    fn retest_drafts_only_the_complete_target_board() {
        let rules = [
            route("other-first", "other", 0),
            route("target-second", "target", 2),
            route("target-first", "target", 1),
            route("other-second", "other", 3),
        ];
        let draft = board_with_edit("target", "target-first", &rules, &["edited.event"]);
        let request = serde_json::to_value(draft).expect("serialize the draft body");
        assert_eq!(
            request,
            json!({
                "boardKey": "target",
                "routes": [{
                    "id": "target-first",
                    "name": "Rule target-first",
                    "enabled": true,
                    "when": null,
                    "target": {
                        "phaseKey": "target-phase",
                        "moveToBoardKey": "target-destination",
                        "joinClosedIssue": true
                    },
                    "on": ["edited.event"]
                }, {
                    "id": "target-second",
                    "name": "Rule target-second",
                    "enabled": true,
                    "when": null,
                    "target": {
                        "phaseKey": "target-phase",
                        "moveToBoardKey": "target-destination",
                        "joinClosedIssue": true
                    },
                    "on": ["target-second.event"]
                }]
            })
        );
    }

    #[test]
    fn retest_drafts_both_boards_when_target_moves() {
        let rules = [
            route("target-first", "target", 1),
            route("target-second", "target", 2),
            route("other-first", "other", 0),
        ];
        let mut edit = Edit::for_rule(&rules[0], vec!["edited.event".to_owned()]);
        edit.target_board = "other".to_owned();
        edit.phase_key = Some("other-phase".to_owned());
        edit.name = "Moved rule".to_owned();
        edit.enabled = false;
        let boards = draft_boards(&rules, &edit, "target-first");
        assert_eq!(boards.len(), 2);
        assert_eq!(boards[0].board_key, "target");
        assert_eq!(boards[0].routes.len(), 1);
        assert_eq!(boards[1].board_key, "other");
        assert_eq!(boards[1].routes.len(), 2);
        let request = serde_json::to_value(boards).expect("serialize the draft body");
        assert_eq!(
            request,
            json!([
                {
                    "boardKey": "target",
                    "routes": [{
                        "id": "target-second",
                        "name": "Rule target-second",
                        "enabled": true,
                        "when": null,
                        "target": {
                            "phaseKey": "target-phase",
                            "moveToBoardKey": "target-destination",
                            "joinClosedIssue": true
                        },
                        "on": ["target-second.event"]
                    }]
                },
                {
                    "boardKey": "other",
                    "routes": [{
                        "id": "other-first",
                        "name": "Rule other-first",
                        "enabled": true,
                        "when": null,
                        "target": {
                            "phaseKey": "other-phase",
                            "moveToBoardKey": "other-destination",
                            "joinClosedIssue": true
                        },
                        "on": ["other-first.event"]
                    }, {
                        "id": "target-first",
                        "name": "Moved rule",
                        "enabled": false,
                        "when": null,
                        "target": {
                            "phaseKey": "other-phase",
                            "moveToBoardKey": "target-destination",
                            "joinClosedIssue": true
                        },
                        "on": ["edited.event"]
                    }]
                }
            ])
        );
    }

    #[test]
    fn retest_when_rows_track_condition_edits() {
        let rows = vec![crate::intake::conditions::ConditionDraft {
            field: "event.labels.added".to_owned(),
            operator: "contains".to_owned(),
            value_type: "string",
            value: "security".to_owned(),
        }];
        let when = super::when_from_rows(&rows, "AND", false, true).unwrap();
        assert_eq!(
            when,
            json!({"operator": "AND", "conditions": [{
                "field": "event.labels.added", "operator": "contains", "value": "security"
            }]})
        );
        assert_eq!(
            super::when_from_rows(&rows, "AND", true, true),
            Some(serde_json::Value::Null)
        );
        assert_eq!(
            super::phase_key_from_selection("work::planning").as_deref(),
            Some("planning")
        );
        assert_eq!(super::phase_key_from_selection(""), None);
    }
}
