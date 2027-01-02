use std::{any::Any, rc::Rc};

use dioxus::{
    core::{AttributeValue, DynamicNode, Event, ListenerCallback, TemplateNode, VNode, VirtualDom},
    html::{FileData, FormData, FormValue, HasFileData, HasFormData},
    prelude::*,
};
use serde_json::{Value, json};

use super::super::PromptPickerView;

#[derive(Clone, PartialEq, Props)]
struct PickerFixtureProps {
    raw: Value,
    initial_page: usize,
}

#[component]
fn PickerFixture(props: PickerFixtureProps) -> Element {
    let page = use_signal(|| props.initial_page);
    let search = use_signal(String::new);
    use_context_provider(|| page);
    use_context_provider(|| search);
    rsx! {
        PromptPickerView {
            raw: props.raw,
            page,
            search,
            on_pick: move |_| {},
            on_close: move |()| {},
        }
    }
}

struct TextInput(String);

impl HasFileData for TextInput {
    fn files(&self) -> Vec<FileData> {
        Vec::new()
    }
}

impl HasFormData for TextInput {
    fn value(&self) -> String {
        self.0.clone()
    }

    fn valid(&self) -> bool {
        true
    }

    fn values(&self) -> Vec<(String, FormValue)> {
        Vec::new()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn picker_search_listener(dom: &VirtualDom) -> ListenerCallback {
    fn visit(dom: &VirtualDom, vnode: &VNode, node: &TemplateNode) -> Option<ListenerCallback> {
        match node {
            TemplateNode::Element {
                tag,
                attrs,
                children,
                ..
            } => {
                if *tag == "input"
                    && attrs.iter().any(|attribute| {
                        matches!(
                            attribute,
                            dioxus::core::TemplateAttribute::Static {
                                name: "placeholder",
                                value: "Search prompt blocks",
                                ..
                            }
                        )
                    })
                {
                    return vnode.dynamic_attrs.iter().flatten().find_map(|attribute| {
                        (attribute.name == "oninput")
                            .then(|| match &attribute.value {
                                AttributeValue::Listener(listener) => Some(listener.clone()),
                                _ => None,
                            })
                            .flatten()
                    });
                }
                children.iter().find_map(|child| visit(dom, vnode, child))
            }
            TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                DynamicNode::Fragment(fragment) => fragment.iter().find_map(|child| {
                    child
                        .template
                        .roots
                        .iter()
                        .find_map(|node| visit(dom, child, node))
                }),
                DynamicNode::Component(component) => {
                    component.mounted_scope(*id, vnode, dom).and_then(|scope| {
                        let child = scope.root_node();
                        child
                            .template
                            .roots
                            .iter()
                            .find_map(|node| visit(dom, child, node))
                    })
                }
                _ => None,
            },
            TemplateNode::Text { .. } => None,
        }
    }

    let root = dom.base_scope().root_node();
    root.template
        .roots
        .iter()
        .find_map(|node| visit(dom, root, node))
        .expect("the picker search input is rendered")
}

fn search_picker(dom: &VirtualDom, value: &str) {
    let listener = picker_search_listener(dom);
    dom.in_runtime(|| {
        let data: Rc<dyn Any> = Rc::new(FormData::new(TextInput(value.to_owned())));
        listener.call(Event::new(data, true));
    });
}

fn picker_text(dom: &VirtualDom) -> String {
    fn visit(dom: &VirtualDom, vnode: &VNode, node: &TemplateNode, text: &mut String) {
        match node {
            TemplateNode::Text { text: value } => text.push_str(value),
            TemplateNode::Element { children, .. } => {
                for child in children.iter() {
                    visit(dom, vnode, child, text);
                }
            }
            TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                DynamicNode::Text(value) => text.push_str(&value.value),
                DynamicNode::Fragment(fragment) => {
                    for child in fragment {
                        for node in child.template.roots.iter() {
                            visit(dom, child, node, text);
                        }
                    }
                }
                DynamicNode::Component(component) => {
                    if let Some(scope) = component.mounted_scope(*id, vnode, dom) {
                        let child = scope.root_node();
                        for node in child.template.roots.iter() {
                            visit(dom, child, node, text);
                        }
                    }
                }
                DynamicNode::Placeholder(_) => {}
            },
        }
    }

    let root = dom.base_scope().root_node();
    let mut text = String::new();
    for node in root.template.roots.iter() {
        visit(dom, root, node, &mut text);
    }
    text
}

#[test]
fn picker_search_distinguishes_no_matches_and_returns_to_the_first_page() {
    let mut dom = VirtualDom::new_with_props(
        PickerFixture,
        PickerFixtureProps {
            raw: json!({
                "promptBlocks": [{"id": "tone", "name": "Tone", "description": "Be kind"}],
                "hasMore": true
            }),
            initial_page: 1,
        },
    );
    dom.rebuild_in_place();
    let page = dom.in_scope(dom.base_scope().id(), || use_context::<Signal<usize>>());
    assert_eq!(*page.peek(), 1);
    search_picker(&dom, "nothing");
    dom.render_immediate_to_vec();
    assert_eq!(*page.peek(), 0);
    let text = picker_text(&dom);
    assert!(text.contains("No matching prompt blocks"));
    assert!(!text.contains("No prompt blocks available"));
}

#[test]
fn picker_empty_collection_changes_to_no_matches_when_searched() {
    let mut dom = VirtualDom::new_with_props(
        PickerFixture,
        PickerFixtureProps {
            raw: json!({"promptBlocks": [], "hasMore": false}),
            initial_page: 0,
        },
    );
    dom.rebuild_in_place();
    assert!(picker_text(&dom).contains("No prompt blocks available"));
    search_picker(&dom, "nothing");
    dom.render_immediate_to_vec();
    let text = picker_text(&dom);
    assert!(text.contains("No matching prompt blocks"));
    assert!(!text.contains("No prompt blocks available"));
}
