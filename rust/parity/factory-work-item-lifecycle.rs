//! Manual integration test for the full work-item lifecycle against a running server.
//!
//! Run with: cargo test --locked --test factory_work_item_lifecycle
//! Requires a running server at PORT (default 4127) and SCARLETT_PARITY_DISPOSABLE_DB=yes.

#![forbid(unsafe_code)]

use reqwest::{Client, Method};
use serde_json::{json, Value};

const PORT: u16 = 4127;

async fn request(client: &Client, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut req = client
        .request(method, format!("http://127.0.0.1:{}/{}", PORT, path))
        .header("content-type", "application/json");
    if let Some(body) = body {
        req = req.json(&body);
    }
    let resp = req.send().await.expect("request succeeded");
    let status = resp.status().as_u16();
    let body = resp.json::<Value>().await.expect("JSON body");
    (status, body)
}

#[tokio::test]
async fn work_item_lifecycle() {
    assert_eq!(
        std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
        Ok("yes"),
        "requires the isolated parity lab"
    );

    let client = Client::new();

    // Given a fresh project with a seeded Work board.
    let (status, body) = request(
        &client,
        Method::POST,
        "/web/factory/projects",
        Some(json!({"name": "Rust parity lifecycle"})),
    )
    .await;
    assert_eq!(status, 201, "project creation: {}", body);
    let project = body["project"].clone();
    assert_eq!(project["name"], "Rust parity lifecycle");

    // Verify the project is listed.
    let (status, body) = request(&client, Method::GET, "/web/factory/projects", None).await;
    assert_eq!(status, 200);
    let projects = body["projects"].as_array().expect("projects array");
    let listed = projects
        .iter()
        .find(|p| p["id"] == project["id"])
        .expect("project is listed");
    assert_eq!(listed["id"], project["id"]);
    assert_eq!(listed["name"], project["name"]);

    let project_id = project["id"].as_str().expect("project ID is a string");
    let root = format!("/web/factory/projects/{}", project_id);

    // Verify the seeded Work board.
    let (status, body) = request(&client, Method::GET, &format!("{}{}", root, "/boards/work"), None).await;
    assert_eq!(status, 200);
    assert_eq!(body["board"]["key"], "work");
    let phases = body["board"]["phases"].as_array().expect("phases array");
    assert_eq!(phases[0]["key"], "intake");

    // Create a work item.
    let (status, body) = request(
        &client,
        Method::POST,
        &format!("{}{}", root, "/work-items"),
        Some(json!({
            "title": "Governed Rust parity move",
            "board": "work"
        })),
    )
    .await;
    assert_eq!(status, 200, "work item creation: {}", body);
    let work_item = body["workItem"].clone();
    assert_eq!(work_item["title"], "Governed Rust parity move");
    assert_eq!(work_item["stages"], json!(["intake"]));
    assert!(work_item["revision"] > json!(0));

    let item_id = work_item["id"].as_str().expect("work item ID is a string");
    let move_path = format!(
        "{}/{}/transition",
        root,
        urlencoding::encode(item_id)
    );

    // Move the card to canceled.
    let (status, body) = request(
        &client,
        Method::POST,
        &move_path,
        Some(json!({
            "stage": "canceled",
            "expectedRevision": work_item["revision"]
        })),
    )
    .await;
    assert_eq!(status, 200, "cancel move: {}", body);
    assert_eq!(body["status"], "accepted");
    assert_eq!(body["stage"], "canceled");
    assert!(body["revision"] > work_item["revision"]);

    // Verify the card is now canceled.
    let (status, body) = request(
        &client,
        Method::GET,
        &format!("{}/{}", root, urlencoding::encode(item_id)),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["stages"], json!(["canceled"]));

    // A stale transition should be rejected.
    let (status, body) = request(
        &client,
        Method::POST,
        &move_path,
        Some(json!({
            "stage": "intake",
            "expectedRevision": work_item["revision"]
        })),
    )
    .await;
    assert_eq!(status, 409, "stale move: {}", body);
    assert_eq!(body["status"], "rejected");
    assert_eq!(body["code"], "stale");

    // An illegal transition should be rejected.
    let (status, body) = request(
        &client,
        Method::POST,
        &move_path,
        Some(json!({
            "stage": "done",
            "expectedRevision": body["revision"]
        })),
    )
    .await;
    assert_eq!(status, 422, "illegal move: {}", body);
    assert_eq!(body["status"], "rejected");
    assert_eq!(body["code"], "invalid_transition");

    println!("PASS: work item lifecycle completed successfully");
}