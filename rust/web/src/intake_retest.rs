//! Compare the tester's item under saved rules and an unsaved trigger edit.

use std::rc::Rc;

use dioxus::prelude::*;

use super::{RouteList, in_order};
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
            let board = board_with_edit(&subject, &on);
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

fn board_with_edit<'a>(test: &'a Subject, on: &'a [&'a str]) -> DraftBoard<'a> {
    let rules = &test.saved.intake_routes;
    DraftBoard {
        board_key: &test.board_key,
        routes: in_order(rules)
            .into_iter()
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
                on: if route.id == test.rule_id {
                    DraftEvents::Edited(on)
                } else {
                    DraftEvents::Saved(&route.on)
                },
            })
            .collect(),
    }
}
