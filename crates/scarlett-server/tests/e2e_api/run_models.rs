use serde_json::json;

use crate::e2e_support::{Caller, Stack};

async fn member(stack: &Stack, name: &str) -> anyhow::Result<Caller> {
    let project = stack.project(name).await?;
    Ok(Caller::token(&stack.token(&[project]).await?, project))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn the_model_catalog_lists_and_completions_refuse_bad_requests() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = member(&stack, "models").await?;
    let mut failures = Vec::new();

    let models = stack.get(&caller, "/api/v1/models?page[limit]=2").await?;
    let rows = models.json["data"].as_array().cloned().unwrap_or_default();
    if models.status != 200
        || rows.is_empty()
        || rows.len() > 2
        || rows.iter().any(|row| row["id"].as_str().is_none() || row["provider"].as_str().is_none())
        || models.json["meta"]["has_more"].as_bool().is_none()
    {
        failures.push(format!("models: {} {}", models.status, models.text));
    }
    let providers = stack.get(&caller, "/api/v1/providers").await?;
    let listed = providers.json["data"].as_array().cloned().unwrap_or_default();
    if providers.status != 200 || listed.is_empty() || listed.iter().any(|row| row["id"].as_str().is_none()) {
        failures.push(format!("providers: {} {}", providers.status, providers.text));
    }

    let empty = stack.post(&caller, "/api/v1/completions", &json!({})).await?;
    if empty.status != 422 {
        failures.push(format!("empty completion: {} {}", empty.status, empty.text));
    }
    let unknown = stack
        .post(
            &caller,
            "/api/v1/completions",
            &json!({"provider":"missing-provider","model":"m","stream":false,
                "messages":[{"role":"user","content":[{"kind":"text","data":"hi"}]}]}),
        )
        .await?;
    if unknown.status != 400 || !unknown.text.contains("unknown model provider 'missing-provider'") {
        failures.push(format!("unknown provider: {} {}", unknown.status, unknown.text));
    }
    let anonymous = stack
        .post(&Caller::Anonymous, "/api/v1/completions", &json!({}))
        .await?;
    if anonymous.status != 401 {
        failures.push(format!("anonymous completion: {} {}", anonymous.status, anonymous.text));
    }
    let untouched = stack.provider().requests();
    if !untouched.is_empty() {
        failures.push(format!("refused completions still called a provider: {untouched:?}"));
    }
    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
