use super::*;
use crate::units::agent_controller::test_support::storage_at;

#[tokio::test]
async fn smart_revision_supersedes_only_after_independent_approval() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let (binding, claim) = super::tests::seed(&storage).await?;
    sqlx::query("UPDATE factory_board_items SET stages = '[\"planning\"]'")
        .execute(&storage.pool).await?;
    let feed = Feed::default();
    let mut tool = prepare(&storage, &binding, &claim.run_id()).await?.ok_or("missing planning tool")?;
    let draft = |version, threshold| json!({
        "contract":{"version":version,"state":"draft","clauses":[{
            "number":1,"requirement":"Latency is bounded","kind":{"type":"behavior"}
        }]},
        "acceptance_test":format!("#[test] fn spec_001_example_bounded() {{ assert!(latency() <= {threshold}); }} #[test] fn spec_001_property_bounded() {{ assert!(latency() <= {threshold}); }}"),
        "types":"struct Latency(u32);","invariants":"Latency is bounded"
    });
    let first = draft(1, 10);
    let second = draft(2, 8);
    let review = |draft: &Value| Some(json!({"draft":draft,"author":"planner","reviewer":"reviewer"}));
    use scarlett_runtime::fleet_identity::ProviderIdentity;
    let configured = ProviderIdentity::new("topapi", "gpt-6.2-sol", None)?;
    let same_label = ProviderIdentity::new("openai-codex", "gpt-6.2-sol", Some("low".into()))?;
    let smart = || ContractAuthor { principal: "planner", route: &configured };
    let mid = ContractAuthor { principal: "planner", route: &same_label };
    tool.store_contract_draft(&storage, &claim, &first, smart()).await?;
    tool.approve_plan(&storage, &feed, &claim, &[], review(&first)).await?;
    assert!(tool.store_contract_draft(&storage, &claim, &second, mid).await.is_err());
    assert!(tool.approve_plan(&storage, &feed, &claim, &[], review(&second)).await.is_err());
    tool.store_contract_draft(&storage, &claim, &second, smart()).await?;
    tool.approve_plan(&storage, &feed, &claim, &[], review(&second)).await?;
    let rows: Vec<(i32, String, Option<String>)> = sqlx::query_as(
        "SELECT version, state, revision_cause FROM factory_clause_contracts ORDER BY version",
    ).fetch_all(&storage.pool).await?;
    assert_eq!(rows, vec![(1, "superseded".into(), None), (2, "accepted".into(), Some("contract_wrong".into()))]);
    let card_version: Value = sqlx::query_scalar("SELECT metadata->'contractVersion' FROM factory_board_items")
        .fetch_one(&storage.pool).await?;
    assert_eq!(card_version, json!(2));
    Ok(())
}
