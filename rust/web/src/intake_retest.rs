//! Compare the tester's item under saved rules and an unsaved trigger edit.

use std::rc::Rc;

use dioxus::prelude::*;

use super::{IntakeRoute, RouteList, in_order};
use crate::{
    ErrorNotice, FactoryShellData,
    intake_test::{DraftBoard, DraftEvents, DraftRule, DraftTarget, compare_rules},
};

#[derive(Clone, PartialEq)]
pub(super) struct Subject {
    pub(super) rule_id: String,
    pub(super) board_key: String,
    pub(super) subject: String,
    pub(super) saved: Rc<RouteList>,
    pub(super) on_back: EventHandler<Option<String>>,
}

#[component]
pub(super) fn Comparison(project_id: String, subject: Subject, on: Vec<&'static str>) -> Element {
    let shell = use_context::<FactoryShellData>();
    let baseline_project = project_id.clone();
    let baseline_subject = subject.subject.clone();
    let baseline = use_resource(use_reactive!(|(baseline_project, baseline_subject)| {
        async move { compare_rules(&baseline_project, &baseline_subject, None).await }
    }));
    let draft = use_resource(use_reactive!(|(project_id, subject, on)| {
        async move {
            let board = board_with_edit(
                &subject.board_key,
                &subject.rule_id,
                &subject.saved.intake_routes,
                &on,
            );
            compare_rules(&project_id, &subject.subject, Some(&[board])).await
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

fn board_with_edit<'a>(
    board_key: &'a str,
    rule_id: &str,
    rules: &'a [IntakeRoute],
    on: &'a [&'a str],
) -> DraftBoard<'a> {
    DraftBoard {
        board_key,
        routes: in_order(rules)
            .into_iter()
            .filter(|route| route.target.board_key == board_key)
            .map(|route| DraftRule {
                id: &route.id,
                name: &route.name,
                enabled: route.enabled,
                when: route.when.as_ref(),
                target: DraftTarget {
                    phase_key: route.target.phase_key.as_deref(),
                    move_to_board_key: route.target.move_to_board_key.as_deref(),
                    join_closed_issue: route.target.join_closed_issue,
                },
                on: if route.id == rule_id {
                    DraftEvents::Edited(on)
                } else {
                    DraftEvents::Saved(&route.on)
                },
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::{IntakeRoute, board_with_edit};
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
}
