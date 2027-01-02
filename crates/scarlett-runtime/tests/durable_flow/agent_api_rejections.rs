use scarlett_runtime::flow::{owner::{self, Resumed}, store::projects};
use serde_json::json;

use super::agent_api_support::{PROJECT, Test, budget, drive, owner as driver, result, status};

const ASK: &str = "nodes: {gate: {step: ask, config: {question: 'approve?'}}}\n";

#[tokio::test]
async fn undecodable_external_messages_are_rejected_not_fatal() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    assert!(projects::send_external(pool, PROJECT, run, "approve", "{\"secret\":\"hunter2\"}").await?);
    assert!(projects::send_external(pool, PROJECT, run, "control:0:nope", "{\"x\":1}").await?);
    drive(&mut o, pool, run).await?;
    assert_eq!(status(pool, run).await?, "running");

    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(
        report["rejections"],
        json!([
            {"key": "external:approve", "reason": "unknown_key"},
            {"key": "external:control:0:nope", "reason": "malformed"}
        ])
    );
    assert!(!report.to_string().contains("hunter2"));

    let key = owner::suspensions(pool, PROJECT, run).await?[0].key;
    assert_eq!(owner::resume(pool, PROJECT, key, json!("go")).await?, Resumed::Accepted);
    drive(&mut o, pool, run).await?;
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!("go"));
    let same = owner::compare_run(pool, PROJECT, run, None, ASK).await?;
    assert_eq!(same["matched"], true);
    Ok(())
}
