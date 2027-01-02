use super::*;
use crate::api_runs::{EventSource, ItemBody, PgEventSource, Scope, StreamPageRequest};
use crate::api_runs::stage_checkpoints::Capture;
use crate::flow::store::types::StepKey;

#[tokio::test]
async fn checkpoint_notice_retries_after_append_failure_and_lost_ack() {
    let fixture = Fixture::new().await;
    for migration in [
        include_str!("../../../../migrations/0531-api-run-stage-checkpoints.sql"),
        include_str!("../../../../migrations/0538-stage-checkpoint-details.sql"),
        include_str!("../../../../migrations/0549-checkpoint-run-diff.sql"),
        include_str!("../../../../migrations/0545-artifact-size-notices.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&fixture.pool).await.unwrap();
    }
    sqlx::raw_sql("CREATE FUNCTION fail_notice() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'append failed'; END $$; CREATE TRIGGER fail_notice BEFORE INSERT ON public.scarlett_artifact_size_notices FOR EACH ROW EXECUTE FUNCTION fail_notice();")
        .execute(&fixture.pool).await.unwrap();
    let run = Uuid::new_v4();
    fixture.register(run).await;
    let key = StepKey { run_id: run, execution: 0, firing: 1, attempt: 0 };
    let capture = Capture {
        org: ORG.into(), project: PROJECT.into(), stage_id: "stage".into(),
        parent: "parent".into(), sha: "checkpoint".into(), branch: "branch".into(),
        diff: vec![], truncated: false, base: "base".into(), run_diff: vec![],
        run_truncated: false, artifact_warning: true, files: vec![],
        oversized: vec![("large.dat".into(), 10 * 1024 * 1024 + 1)],
    };
    let mut tx = fixture.pool.begin().await.unwrap();
    assert!(matches!(capture.record(&fixture.pool, &mut tx, key).await, Err(BlobError::Database(_))));
    tx.rollback().await.unwrap();
    let source = PgEventSource::new(fixture.pool.clone(), Scope::new(ORG, PROJECT).unwrap());
    let page = source.read_page(StreamPageRequest { run, after: 0, limit: 20 }).await.unwrap();
    assert!(page.items.is_empty());
    sqlx::query("DROP TRIGGER fail_notice ON public.scarlett_artifact_size_notices")
        .execute(&fixture.pool).await.unwrap();
    for _ in 0..2 {
        let mut tx = fixture.pool.begin().await.unwrap();
        capture.record(&fixture.pool, &mut tx, key).await.unwrap();
        tx.commit().await.unwrap();
    }
    let page = source.read_page(StreamPageRequest { run, after: 0, limit: 20 }).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.head, 1);
    let ItemBody::Record { body, .. } = &page.items[0].body else { panic!("expected warning"); };
    assert_eq!(body["code"], "artifact_size_limit_exceeded");
    assert!(body["message"].as_str().unwrap().contains("large.dat"));
    fixture.close().await;
}
