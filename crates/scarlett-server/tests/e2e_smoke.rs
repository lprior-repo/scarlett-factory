#[allow(dead_code)]
mod e2e_support;

use e2e_support::{Caller, Stack};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stack_serves_health_and_scopes_projects() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let health = stack.get(&Caller::local(), "/health").await?;
    assert_eq!(health.status, 200, "{}", health.text);
    let project = stack.project("smoke").await?;
    let token = stack.token(&[project]).await?;
    let me = stack
        .get(&Caller::token(&token, project), "/api/v1/auth/me")
        .await?;
    assert_eq!(me.status, 200, "{}", me.text);
    let refused = stack
        .get(&Caller::token("not-a-token", project), "/api/v1/auth/me")
        .await?;
    assert_eq!(refused.status, 401, "{}", refused.text);
    Ok(())
}
