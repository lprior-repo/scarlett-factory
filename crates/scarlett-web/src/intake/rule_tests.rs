use super::super::conditions::{ConditionDraft, condition_group_editable, condition_value};
use super::*;
use dioxus::html::{FileData, HasFileData, HasFormData};

/// Text inputs of a submitted form.
struct Submitted(&'static [(&'static str, &'static str)]);

impl HasFileData for Submitted {
    fn files(&self) -> Vec<FileData> {
        Vec::new()
    }
}

impl HasFormData for Submitted {
    fn value(&self) -> String {
        String::new()
    }

    fn valid(&self) -> bool {
        true
    }

    fn values(&self) -> Vec<(String, FormValue)> {
        self.0
            .iter()
            .map(|(name, value)| ((*name).to_owned(), FormValue::Text((*value).to_owned())))
            .collect()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[test]
fn name_only_patch_omits_saved_target_and_conditions() {
    let target: Target = serde_json::from_value(serde_json::json!({
        "boardKey": "work", "phaseKey": "planning", "moveToBoardKey": "archive",
        "joinClosedIssue": true, "futureTargetOption": {"enabled": true}
    }))
    .unwrap();
    let when = serde_json::json!({
        "operator": "AND",
        "conditions": [{"field": "item.labels", "operator": "contains", "value": "security"}],
        "futureConditionSetting": "preserve"
    });
    let form_data = FormData::new(Submitted(&[
        ("name", "renamed"),
        ("enabled", "on"),
        ("work_item.opened", "on"),
    ]));
    let name_only_event = Event::new(std::rc::Rc::new(form_data), false);
    let name_only_form_fields =
        RuleFields::read(&name_only_event, &STATUS_EVENTS, &target).unwrap();
    let saved_events = ["work_item.opened"];
    let name_patch = route_patch(
        &name_only_form_fields,
        "original",
        true,
        &target,
        &saved_events,
        false,
        9,
    );
    let serialized = serde_json::to_value(name_patch).unwrap();
    assert_eq!(
        serialized,
        serde_json::json!({"name": "renamed", "expectedRevision": 9})
    );
    assert_eq!(target.phase_key.as_deref(), Some("planning"));
    assert_eq!(target.move_to_board_key.as_deref(), Some("archive"));
    assert!(target.join_closed_issue);
    assert_eq!(when["conditions"][0]["value"], "security");
}

#[test]
fn unchanged_rule_save_ignores_dom_target_select_values() {
    let target: Target = serde_json::from_value(serde_json::json!({
        "boardKey": "work", "phaseKey": "planning", "moveToBoardKey": "archive",
        "joinClosedIssue": true
    }))
    .unwrap();
    let form_data = FormData::new(Submitted(&[
        ("name", "original"),
        ("enabled", "on"),
        ("work_item.opened", "on"),
        ("target-board", "first-board"),
        ("target-phase", "first-board::first-phase"),
        ("target-move-board", "first-board"),
    ]));
    let event = Event::new(std::rc::Rc::new(form_data), false);
    let fields = RuleFields::read(&event, &STATUS_EVENTS, &target).unwrap();
    assert_eq!(fields.target_board, "work");
    assert_eq!(fields.phase.as_deref(), Some("planning"));
    assert_eq!(fields.move_to_board.as_deref(), Some("archive"));
    assert!(fields.join_closed_issue);
    assert!(!fields.target_changed(&target));
    let patch = route_patch(
        &fields,
        "original",
        true,
        &target,
        &["work_item.opened"],
        false,
        12,
    );
    assert_eq!(
        serde_json::to_value(patch).unwrap(),
        serde_json::json!({"expectedRevision": 12})
    );
}

#[test]
fn submitted_rule_keeps_the_selected_target_and_saves_edits() {
    let target: Target = serde_json::from_value(serde_json::json!({
        "boardKey": "work", "phaseKey": "planning", "moveToBoardKey": "archive",
        "joinClosedIssue": true
    }))
    .unwrap();
    let event = Event::new(
        std::rc::Rc::new(FormData::new(Submitted(&[
            ("name", "original"),
            ("enabled", "on"),
            ("work_item.opened", "on"),
            ("target-board", "spoofed"),
            ("target-phase", "spoofed::phase"),
            ("target-move-board", "spoofed"),
        ]))),
        false,
    );
    let fields = RuleFields::read(&event, &STATUS_EVENTS, &target).unwrap();
    assert!(!fields.target_changed(&target));
    let patch = route_patch(
        &fields,
        "original",
        true,
        &target,
        &["work_item.opened"],
        false,
        12,
    );
    assert_eq!(
        serde_json::to_value(patch).unwrap(),
        serde_json::json!({"expectedRevision": 12})
    );

    let changed = RuleFields {
        name: "original".to_owned(),
        enabled: true,
        on: vec!["work_item.opened"],
        target_board: "other".to_owned(),
        phase: Some("other-phase".to_owned()),
        move_to_board: None,
        join_closed_issue: false,
        when: None,
        replace_when: false,
        clear_when: false,
    };
    let patch = route_patch(
        &changed,
        "original",
        true,
        &target,
        &["work_item.opened"],
        false,
        12,
    );
    let body = serde_json::to_value(patch).unwrap();
    assert_eq!(body["target"]["boardKey"], "other");
    assert_eq!(body["target"]["phaseKey"], "other-phase");
    assert_eq!(body["target"]["joinClosedIssue"], false);
}

#[test]
fn edited_target_preserves_selected_phase_and_move() {
    let extra = serde_json::Map::new();
    let target = edited_target("work", "work::planning", "archive", true, &extra).unwrap();
    assert_eq!(target.board_key, "work");
    assert_eq!(target.phase_key.as_deref(), Some("planning"));
    assert_eq!(target.move_to_board_key.as_deref(), Some("archive"));
    assert!(target.join_closed_issue);
    let cleared = edited_target("work", "", "", false, &extra).unwrap();
    assert_eq!(cleared.phase_key, None);
    assert_eq!(cleared.move_to_board_key, None);
    assert!(edited_target("work", "other::planning", "", false, &extra).is_err());
    assert!(edited_target("work", "planning", "", false, &extra).is_err());
}

#[test]
fn condition_roundtrip_edits_operator_values_and_preserves_only_supported_groups() {
    let saved = serde_json::json!({
        "operator": "OR",
        "conditions": [{"field":"item.labels","operator":"in","value":["security","triage"]}]
    });
    let drafts = condition_drafts(Some(&saved));
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].value, "security\ntriage\n");
    assert_eq!(
        condition_value(&drafts[0]),
        Some(serde_json::json!(["security", "triage"]))
    );
    let edited = ConditionDraft {
        value: "urgent".to_owned(),
        ..drafts[0].clone()
    };
    assert!(!conditions_match(&[edited.clone()], "OR", Some(&saved)));
    assert!(condition_group_editable(Some(&serde_json::json!({
        "operator":"OR","conditions":[{"field":"item.labels","operator":"in","value":["security"]}]
    }))));
    assert!(!condition_group_editable(Some(&serde_json::json!({
        "operator":"OR","conditions":[{"field":"item.labels","operator":"in","value":["security"]}],
        "futureGroupOption": true
    }))));
}

#[test]
fn route_patch_replaces_conditions_and_preserves_saved_target_when_unchanged() {
    let target: Target = serde_json::from_value(serde_json::json!({
        "boardKey":"work", "phaseKey":"planning", "moveToBoardKey":"archive", "joinClosedIssue":false
    })).unwrap();
    let saved_when = serde_json::json!({"operator":"OR","conditions":[{
        "field":"item.labels","operator":"contains","value":"security"
    }]});
    let fields = RuleFields {
        name: "rule".to_owned(),
        enabled: true,
        on: vec!["work_item.opened"],
        target_board: target.board_key.clone(),
        phase: target.phase_key.clone(),
        move_to_board: target.move_to_board_key.clone(),
        join_closed_issue: target.join_closed_issue,
        when: Some(serde_json::json!({"operator":"AND","conditions":[{
            "field":"item.labels","operator":"equals","value":"urgent"
        }]})),
        replace_when: true,
        clear_when: false,
    };
    let patch = route_patch(
        &fields,
        "rule",
        true,
        &target,
        &["work_item.opened"],
        true,
        10,
    );
    assert_eq!(
        serde_json::to_value(patch).unwrap(),
        serde_json::json!({
            "when":{"operator":"AND","conditions":[{"field":"item.labels","operator":"equals","value":"urgent"}]},
            "expectedRevision":10
        })
    );
    assert_eq!(saved_when["operator"], "OR");
}

#[test]
fn numeric_condition_roundtrip_preserves_integers_above_javascript_safe_range() {
    let saved = serde_json::json!({
        "operator": "AND",
        "conditions": [{"field":"item.key","operator":"greater_than","value":9007199254740993u64}]
    });
    let draft = condition_drafts(Some(&saved)).pop().unwrap();
    assert_eq!(draft.value, "9007199254740993");
    assert_eq!(
        condition_value(&draft),
        Some(serde_json::json!(9007199254740993u64))
    );
    assert!(conditions_match(&[draft], "AND", Some(&saved)));

    let saved_list = serde_json::json!({
        "operator": "AND",
        "conditions": [{"field":"item.key","operator":"in","value":[9007199254740993u64]}]
    });
    let list_draft = condition_drafts(Some(&saved_list)).pop().unwrap();
    assert_eq!(list_draft.value, "9007199254740993\n");
    assert_eq!(
        condition_value(&list_draft),
        Some(serde_json::json!([9007199254740993u64]))
    );
    assert!(conditions_match(&[list_draft], "AND", Some(&saved_list)));
}

#[test]
fn deleting_conditions_sets_explicit_null_patch() {
    let fields = RuleFields {
        name: "renamed".to_owned(),
        enabled: true,
        on: vec!["work_item.opened"],
        target_board: "work".to_owned(),
        phase: None,
        move_to_board: None,
        join_closed_issue: false,
        when: None,
        replace_when: true,
        clear_when: true,
    };
    let target: Target = serde_json::from_value(serde_json::json!({"boardKey":"work"})).unwrap();
    let patch = route_patch(
        &fields,
        "renamed",
        true,
        &target,
        &["work_item.opened"],
        true,
        11,
    );
    assert_eq!(
        serde_json::to_value(patch).unwrap(),
        serde_json::json!({"when":null,"expectedRevision":11})
    );
}
