use super::*;

#[test]
fn log_response_exposes_further_pages() {
    let page: LogPage = serde_json::from_value(serde_json::json!({"logs":[],"hasMore":true,"page":1,"perPage":50,"total":51})).unwrap();
    assert!(page.has_more);
}

fn fixture() -> Element {
    rsx! { LogEntries { entries: vec![LogEntry { time: "2027-01-02T00:00:00Z".into(), name: "worker".into(), msg: "Review completed".into() }] } }
}

#[test]
fn log_table_displays_message_source_and_time() {
    let mut dom = VirtualDom::new(fixture);
    dom.rebuild_in_place();
    let html = dioxus_ssr::render(&dom);
    for text in ["Review completed", "worker", "2027-01-02T00:00:00Z"] {
        assert!(html.contains(text), "missing {text}: {html}");
    }
}
