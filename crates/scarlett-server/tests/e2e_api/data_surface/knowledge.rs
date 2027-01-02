use crate::e2e_support::{Caller, Stack};

use super::expect;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn knowledge_routes_stay_unmounted() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let caller = Caller::local();
    let project = stack.project("surface-knowledge").await?;
    let scoped = Caller::project(project);
    for user in [&caller, &scoped] {
        let routes = [
            "/api/knowledge",
            "/api/knowledge/main/tree",
            "/api/knowledge/main/pages/page-1",
            "/api/knowledge/main/graph",
            "/api/knowledge/main/link-counts",
            "/api/knowledge/main/pages/page-1/links",
            "/api/knowledge/main/pages/page-1/item-links",
            "/api/knowledge/main/search?q=paris",
            "/api/knowledge/main/activity",
            "/api/knowledge/main/pages/page-1/sequence",
            "/api/knowledge/main/events",
        ];
        for route in routes {
            expect(&stack.get(user, route).await?, 404, route)?;
        }
    }
    Ok(())
}
