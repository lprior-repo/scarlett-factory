//! Behavior checks for `normalize_create_thread`, transcribed from `create_thread` in
//! `rust/parity/factory-mastra-api-memory.rs` (lines 556-575).

use mastra_settings::thread_create::{
    CreateThreadInput, MissingResourceId, normalize_create_thread,
};
use serde_json::{Value, json};

fn input(resource: &str, thread: &str, title: &str, metadata: Value) -> CreateThreadInput {
    CreateThreadInput {
        resource_id: resource.to_owned(),
        thread_id: thread.to_owned(),
        title: title.to_owned(),
        metadata,
    }
}

#[test]
fn body_resource_id_wins_over_query() {
    let body = json!({ "resourceId": "from-body", "threadId": "t" });
    assert_eq!(
        normalize_create_thread(&body, Some("from-query"), 1),
        Ok(input("from-body", "t", "", Value::Null)),
    );
}

#[test]
fn non_string_body_resource_id_falls_back_to_query() {
    let body = json!({ "resourceId": 42, "threadId": "t" });
    assert_eq!(
        normalize_create_thread(&body, Some("from-query"), 1),
        Ok(input("from-query", "t", "", Value::Null)),
    );
}

#[test]
fn missing_resource_id_everywhere_is_rejected() {
    assert_eq!(
        normalize_create_thread(&json!({}), None, 1),
        Err(MissingResourceId),
    );
}

#[test]
fn supplied_thread_id_is_used_verbatim_even_when_empty() {
    let body = json!({ "resourceId": "r", "threadId": "" });
    assert_eq!(
        normalize_create_thread(&body, None, 99),
        Ok(input("r", "", "", Value::Null)),
    );
}

#[test]
fn absent_or_non_string_thread_id_is_generated_from_nanos() {
    assert_eq!(
        normalize_create_thread(&json!({ "resourceId": "r" }), None, 1234),
        Ok(input("r", "memory-1234", "", Value::Null)),
    );
    assert_eq!(
        normalize_create_thread(&json!({ "resourceId": "r", "threadId": 7 }), None, 5),
        Ok(input("r", "memory-5", "", Value::Null)),
    );
}

#[test]
fn title_defaults_to_empty_and_ignores_non_string() {
    assert_eq!(
        normalize_create_thread(&json!({ "resourceId": "r", "threadId": "t" }), None, 1),
        Ok(input("r", "t", "", Value::Null)),
    );
    assert_eq!(
        normalize_create_thread(
            &json!({ "resourceId": "r", "threadId": "t", "title": true }),
            None,
            1
        ),
        Ok(input("r", "t", "", Value::Null)),
    );
}

#[test]
fn metadata_defaults_to_null_and_keeps_object_shape() {
    let meta = json!({ "k": [1, "two"] });
    assert_eq!(
        normalize_create_thread(
            &json!({ "resourceId": "r", "threadId": "t", "metadata": meta.clone() }),
            None,
            1
        ),
        Ok(input("r", "t", "", meta)),
    );
}
