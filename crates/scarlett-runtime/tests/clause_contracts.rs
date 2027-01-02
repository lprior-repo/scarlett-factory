use scarlett_core::contract_clauses::{ClauseContract, ClauseKind, ContractClause, ContractState, LimitEvidence};
use scarlett_runtime::pg::clause_contracts::{accept, insert_draft, load, ContractScope};
use sqlx::PgPool;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn accepted_limit_evidence_is_versioned_and_project_scoped(pool: PgPool) {
    sqlx::raw_sql("CREATE TABLE factory_board_items (org_id text NOT NULL, factory_project_id text NOT NULL, work_item_id text NOT NULL); INSERT INTO factory_board_items VALUES ('org','project','item');")
        .execute(&pool).await.unwrap();
    sqlx::raw_sql(include_str!("../../../migrations/0534-clause-contracts.sql")).execute(&pool).await.unwrap();
    let scope = ContractScope { org_id: "org", project_id: "project", work_item_id: "item" };
    let other = ContractScope { org_id: "org", project_id: "other", work_item_id: "item" };
    let mut contract = ClauseContract { version: 1, state: ContractState::Draft, clauses: vec![ContractClause { number: 1, requirement: "Latency is at most ten milliseconds".into(), kind: ClauseKind::Limit { evidence: LimitEvidence::Benchmark { target: "latency".into(), maximum: 10.0 } } }] };
    assert!(insert_draft(&pool, &other, &contract).await.is_err());
    insert_draft(&pool, &scope, &contract).await.unwrap();
    assert!(load(&pool, &other, 1).await.unwrap().is_none());
    accept(&pool, &scope, 1).await.unwrap();
    assert_eq!(load(&pool, &scope, 1).await.unwrap().unwrap().state, ContractState::Accepted);
    contract.version = 2;
    insert_draft(&pool, &scope, &contract).await.unwrap();
    accept(&pool, &scope, 2).await.unwrap();
    assert_eq!(load(&pool, &scope, 1).await.unwrap().unwrap().state, ContractState::Superseded);
    assert_eq!(load(&pool, &scope, 2).await.unwrap().unwrap().clauses, contract.clauses);
    assert!(accept(&pool, &scope, 1).await.is_err());
    assert!(serde_json::from_str::<ClauseKind>(r#"{"type":"limit"}"#).is_err());
}
