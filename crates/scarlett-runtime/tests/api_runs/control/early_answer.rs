use super::{ControlError, ControlStore, Owner, PgControlStore, ResultKind, StandardPolicy, apply, gated, id, must_apply, pool, scope, start, status};
use scarlett_runtime::api_runs::control::{Answer, Command, QuestionId};

#[tokio::test]
async fn early_answer_conflicts_then_the_same_question_can_be_answered() -> super::TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let run = start(&pool, &scope, gated("early-answer", "Early answer")).await?.id;
    must_apply(&store, &scope, run, Command::Start { resume: false }).await;
    let question: QuestionId = "q-0-1-1".parse()?;
    let answer = || Command::Answer {
        question: question.clone(),
        answer: Answer::Text("confirmed".into()),
    };
    assert!(matches!(
        apply(&store, &scope, run, answer()).await,
        Err(ControlError::Conflict { code: Some("question_not_pending"), .. })
    ));
    let shard: i16 = sqlx::query_scalar(
        "SELECT shard FROM flow.run WHERE run_id = $1 AND project_id = $2",
    )
    .bind(run)
    .bind(scope.project())
    .fetch_one(&pool)
    .await?;
    let mut owner = Owner::new(pool.clone(), "early-owner".into(), "test".into(), StandardPolicy::default());
    assert!(owner.claim(shard).await?);
    for _ in 0..40 {
        owner.tick().await?;
        if owner_question(&store, &scope, run, &question).await? {
            break;
        }
    }
    assert!(owner_question(&store, &scope, run, &question).await?);
    let applied = apply(&store, &scope, run, answer()).await?;
    assert_eq!(applied.result, ResultKind::Answered);
    for _ in 0..40 {
        owner.tick().await?;
        if status(&pool, run).await? == "success" {
            break;
        }
    }
    assert_eq!(status(&pool, run).await?, "success");
    let report = scarlett_runtime::flow::owner::inspect(&pool, scope.project(), run).await?;
    let gate = report["outcomes"].as_array().ok_or("missing outcomes")?.iter()
        .find(|item| item["node"] == "gate").ok_or("missing gate")?;
    assert_eq!(gate["output"], "confirmed");
    Ok(())
}

async fn owner_question(
    store: &PgControlStore,
    scope: &scarlett_runtime::api_runs::Scope,
    run: uuid::Uuid,
    question: &QuestionId,
) -> Result<bool, ControlError> {
    Ok(store.get(scope, &id(run)?).await?.questions.iter().any(|pending| &pending.id == question))
}
