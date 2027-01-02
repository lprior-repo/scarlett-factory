use dioxus::prelude::*;

use crate::card_metadata::{CardMetadataEditor, Item};
use crate::{api, board::board_start::StartWork, shell::ErrorNotice};

#[component]
pub(super) fn CardPage(project_id: String, work_item_id: String) -> Element {
    let navigator = use_navigator();
    let mut card_refresh = use_signal(|| 0_u64);
    let mut header = use_signal(|| None::<(String, Item)>);
    let crate::feed::ProjectFeed { revision, .. } = use_context();
    let project = project_id.clone();
    let item = work_item_id.clone();
    let route_key = format!("{project_id}/{work_item_id}");
    let heading_key = route_key.clone();
    let item_key = route_key.clone();
    let mut header_item = header;
    let heading = header
        .read()
        .as_ref()
        .filter(|(key, _)| key == &heading_key)
        .map(|(_, item)| (item.title.clone(), item.id.clone()));
    let refresh = revision() + card_refresh();
    let work_item = use_resource(use_reactive!(|(project, item, refresh)| {
        revision();
        async move {
            let _ = refresh;
            let card = api::card_for_route(&project, &item).await?;
            let board = api::board(&project, card.board.as_deref().unwrap_or("work")).await?;
            Ok::<_, api::ApiError>((card, board))
        }
    }));
    let loading = work_item.state()() == UseResourceState::Pending;
    let current_item = work_item.read();
    let editor_key = format!("{project_id}/{work_item_id}");

    rsx! {
        main { class: "card-page", "data-testid": "card-page",
            header { class: "card-page-header",
                Link { to: "/".to_string(), "← Back to projects" }
                CardPageHeading { heading }
            }
            match &*current_item {
                _ if loading => rsx! { p { role: "status", "Loading work item and board…" } },
                Some(Ok((card, definition))) => rsx! {
                    crate::sessions::observatory::Observatory {
                        key: "{project_id}/{card.id}", project: project_id.clone(), card: card.clone(), refresh,
                    }
                    crate::lane_capacity::CapacityPanel {
                        project_id: project_id.clone(), item: Some(card.id.clone()),
                        alternate_item: card.work_item_id.clone(), revision: refresh,
                    }
                    StartWork {
                        project_id: project_id.clone(),
                        card: card.clone(),
                        phases: definition.phases.clone(),
                        refresh,
                    }
                },
                Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
                _ => rsx! { p { role: "status", "Loading work item and board…" } },
            }
            if !loading {
                if let Some(Ok((card, _))) = &*current_item {
                    CardMetadataEditor {
                        key: "{editor_key}",
                        project_id: project_id.clone(),
                        work_item_id: card.id.clone(),
                        refresh,
                        on_saved: move |_new_revision| {
                            card_refresh.set(card_refresh() + 1);
                        },
                        on_item: {
                            let item_key = item_key.clone();
                            move |item| header_item.set(Some((item_key.clone(), item)))
                        },
                        on_deleted: move |_| { navigator.replace("/"); },
                    }
                }
            }
        }
    }
}

#[component]
fn CardPageHeading(heading: Option<(String, String)>) -> Element {
    match heading {
        Some((title, id)) => rsx! {
            h1 { "{title}" }
            p { class: "muted", "Card {id}" }
        },
        None => rsx! {
            h1 { "Work item" }
        },
    }
}

#[cfg(test)]
mod heading_tests {
    use super::{CardPageHeading, CardPageHeadingProps};
    use dioxus::{
        core::{DynamicNode, NoOpMutations, TemplateNode},
        prelude::*,
    };

    fn observe_heading(heading: Option<(String, String)>) -> (usize, String) {
        let mut dom = VirtualDom::new_with_props(CardPageHeading, CardPageHeadingProps { heading });
        dom.rebuild(&mut NoOpMutations);
        let root = dom.base_scope().root_node();
        let mut nodes = root
            .template
            .roots
            .iter()
            .rev()
            .map(|node| (root, node))
            .collect::<Vec<_>>();
        let mut h1_count = 0;
        let mut text = String::new();
        while let Some((vnode, template)) = nodes.pop() {
            match template {
                TemplateNode::Text { text: value } => text.push_str(value),
                TemplateNode::Element { tag, children, .. } => {
                    if *tag == "h1" {
                        h1_count += 1;
                    }
                    nodes.extend(children.iter().rev().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(value) => text.push_str(&value.value),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().rev().flat_map(|child| {
                            child
                                .template
                                .roots
                                .iter()
                                .rev()
                                .map(move |node| (child, node))
                        }));
                    }
                    DynamicNode::Component(component) => {
                        if let Some(child) = component.mounted_scope(*id, vnode, &dom) {
                            let child = child.root_node();
                            nodes.extend(
                                child.template.roots.iter().rev().map(|node| (child, node)),
                            );
                        }
                    }
                },
            }
        }
        (h1_count, text)
    }

    #[test]
    fn unloaded_header_has_one_meaningful_heading() {
        let (h1_count, text) = observe_heading(None);
        assert_eq!(h1_count, 1);
        assert_eq!(text, "Work item");
    }

    #[test]
    fn loaded_header_keeps_title_and_card_id() {
        let (h1_count, text) = observe_heading(Some(("Fix contrast".into(), "card-42".into())));
        assert_eq!(h1_count, 1);
        assert_eq!(text, "Fix contrastCard card-42");
    }
}
