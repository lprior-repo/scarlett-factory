use dioxus::prelude::*;
use serde_json::{Value, json};

use super::super::PromptPickerView;
use crate::playground::routed_tests::{input, settle};

#[derive(Clone, PartialEq, Props)]
struct PickerFixtureProps {
    raw: Value,
    initial_page: usize,
}

#[component]
fn PickerFixture(props: PickerFixtureProps) -> Element {
    let page = use_signal(|| props.initial_page);
    let search = use_signal(String::new);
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
    dom.rebuild_to_vec();
    let initial = dioxus_ssr::render(&dom);
    assert!(initial.contains("Search prompt blocks"), "{initial}");
    assert!(initial.contains("Page 2"), "{initial}");
    input(&dom, "input", "nothing");
    settle(&mut dom);
    let text = dioxus_ssr::render(&dom);
    assert!(text.contains("Page 1"), "{text}");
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
    dom.rebuild_to_vec();
    let initial = dioxus_ssr::render(&dom);
    assert!(initial.contains("No prompt blocks available"), "{initial}");
    assert!(initial.contains("Search prompt blocks"), "{initial}");
    input(&dom, "input", "nothing");
    settle(&mut dom);
    let text = dioxus_ssr::render(&dom);
    assert!(text.contains("No matching prompt blocks"));
    assert!(!text.contains("No prompt blocks available"));
}
