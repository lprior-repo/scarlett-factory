//! Work-item lifecycle manual integration test CLI.
//!
//! Usage: cargo run --bin factory-work-item-lifecycle -- [PORT]
//! Requires a running server at PORT (default 4127) and SCARLETT_PARITY_DISPOSABLE_DB=yes.

#![forbid(unsafe_code)]

use reqwest::{Client, Method};
use serde_json::{json, Value};

#[tokio::main]
async fn main() {
    let port: u16 = match std::env::args().nth(1) {
        Some(p) => p.parse().expect("port must be a number"),
        None => 4127,
    };

    assert_eq!(
        std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
        Ok("yes"),
        "requires the isolated parity lab"
    );

    let client = Client::new();

    // Given a fresh project with a seeded Work board.
    println!("Creating project...");
    let url = format!("http://127.0.0.1:{}/web/factory/projects", port);
    let resp = client
        .post(&url)
        .json(&json!({"name": "Rust parity lifecycle"}))
        .send()
        .await
        .expect("request succeeded");
    assert_eq!(resp.status(), 201, "project creation failed");
    let body: Value = resp.json().await.expect("JSON body");
    let project = body["project"].clone();
    assert_eq!(project["name"], "Rust parity lifecycle");
    let project_id = project["id"].as_str().expect("project ID");
    println!("Project created: {}", project_id);

    // Create a work item.
    println!("Creating work item...");
    let url = format!(
        "http://127.0.0.1:{}/web/factory/projects/{}/work-items",
        port, project_id
    );
    let resp = client
        .post(&url)
        .json(&json!({
            "title": "Governed Rust parity move",
            "board": "work"
        }))
        .send()
        .await
        .expect("request succeeded");
    assert_eq!(resp.status(), 200, "work item creation failed");
    let body: Value = resp.json().await.expect("JSON body");
    let work_item = body["workItem"].clone();
    assert_eq!(work_item["title"], "Governed Rust parity move");
    assert_eq!(work_item["stages"], json!(["intake"]));
    let item_id = work_item["id"].as_str().expect("work item ID");
    let initial_revision = work_item["revision"].clone();
    println!("Work item created: {} (revision {})", item_id, initial_revision);

    // Move to canceled.
    println!("Moving to canceled...");
    let url = format!(
        "http://127.0.0.1:{}/web/factory/projects/{}/work-items/{}/transition",
        port, project_id, urlencoding::encode(item_id)
    );
    let resp = client
        .post(&url)
        .json(&json!({
            "stage": "canceled",
            "expectedRevision": initial_revision
        }))
        .send()
        .await
        .expect("request succeeded");
    assert_eq!(resp.status(), 200, "cancel move failed");
    let body: Value = resp.json().await.expect("JSON body");
    assert_eq!(body["status"], "accepted");
    assert_eq!(body["stage"], "canceled");
    let new_revision = body["revision"].clone();
    println!("Canceled (revision {})", new_revision);

    // Stale transition.
    println!("Testing stale transition...");
    let resp = client
        .post(&url)
        .json(&json!({
            "stage": "intake",
            "expectedRevision": initial_revision
        }))
        .send()
        .await
        .expect("request succeeded");
    assert_eq!(resp.status(), 409, "expected 409 for stale");
    let body: Value = resp.json().await.expect("JSON body");
    assert_eq!(body["code"], "stale");
    println!("Stale transition rejected correctly");

    // Illegal transition.
    println!("Testing illegal transition...");
    let resp = client
        .post(&url)
        .json(&json!({
            "stage": "done",
            "expectedRevision": new_revision
        }))
        .send()
        .await
        .expect("request succeeded");
    assert_eq!(resp.status(), 422, "expected 422 for illegal");
    let body: Value = resp.json().await.expect("JSON body");
    assert_eq!(body["code"], "invalid_transition");
    println!("Illegal transition rejected correctly");

    println!("\nPASS: work item lifecycle completed successfully");
}