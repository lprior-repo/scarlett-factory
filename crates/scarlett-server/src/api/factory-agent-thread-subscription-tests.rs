use serde_json::json;

use super::{HistoryPage, Input};

#[test]
fn subscribe_input_defaults_to_live_only() {
    let input = Input::parse(&json!({"threadId":"t1"})).expect("valid subscribe input");
    assert_eq!(input.thread_id, "t1");
    assert_eq!(input.resource_id, None);
    assert_eq!(input.history, None);
    assert!(!input.with_run_status);
}

#[test]
fn subscribe_input_reads_history_options() {
    let input = Input::parse(&json!({
        "threadId":"t1",
        "resourceId":"r1",
        "withRunStatus":true,
        "withInitialHistory":{"perPage":5}
    }))
    .expect("valid subscribe input");
    assert_eq!(input.resource_id.as_deref(), Some("r1"));
    assert_eq!(input.history, Some(HistoryPage::Limit(5)));
    assert!(input.with_run_status);

    let all = Input::parse(&json!({"threadId":"t1","withInitialHistory":{"perPage":false}}))
        .expect("perPage false requests all history");
    assert_eq!(all.history, Some(HistoryPage::All));

    let default = Input::parse(&json!({"threadId":"t1","withInitialHistory":true}))
        .expect("boolean history uses the default page");
    assert_eq!(default.history, Some(HistoryPage::Default));
}

#[test]
fn subscribe_input_rejects_invalid_fields() {
    assert_eq!(Input::parse(&json!({})), Err("threadId"));
    assert_eq!(Input::parse(&json!({"threadId":""})), Err("threadId"));
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","withInitialHistory":{"perPage":0}})),
        Err("withInitialHistory.perPage")
    );
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","withInitialHistory":{"perPage":-2}})),
        Err("withInitialHistory.perPage")
    );
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","withInitialHistory":{"perPage":"many"}})),
        Err("withInitialHistory.perPage")
    );
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","withRunStatus":"yes"})),
        Err("withRunStatus")
    );
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","resourceId":7})),
        Err("resourceId")
    );
}

#[test]
fn message_ids_collects_only_string_ids() {
    let messages = vec![
        json!({"id":"m1"}),
        json!({"id":4}),
        json!({"role":"user"}),
        json!({"id":"m2"}),
    ];
    let ids = super::message_ids(&messages);
    assert_eq!(ids.len(), 2);
    assert!(ids.contains("m1"));
    assert!(ids.contains("m2"));
}
