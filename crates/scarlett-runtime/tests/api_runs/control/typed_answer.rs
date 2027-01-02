use super::*;
use scarlett_runtime::api_runs::control::Answer;

#[tokio::test]
async fn multi_select_answers_validate_and_reach_the_workflow() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let mut input = gated("typed-answer", "Typed answer");
    input.source = "finish: done\nnodes:\n  gate:\n    step: ask\n    config:\n      question: Choose\n      question_type: multi_select\n      options: [{key: a, label: A}, {key: b, label: B}]\n    next: done\n  done: {step: noop, config: {}}\n".into();
    let run = start(&pool, &scope, input).await?.id;
    must_apply(&store, &scope, run, Command::Start { resume: false }).await;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1 AND project_id = $2")
        .bind(run).bind(scope.project()).fetch_one(&pool).await?;
    let mut owner = Owner::new(pool.clone(), "typed-answer-owner".into(), "test".into(), StandardPolicy::default());
    assert!(owner.claim(shard).await?);
    let mut question = None;
    for _ in 0..40 {
        owner.tick().await?;
        if let Some(found) = store.get(&scope, &id(run)?).await?.questions.first() {
            question = Some(found.id.clone());
            break;
        }
    }
    let question = question.ok_or("missing question")?;
    let command = |keys: Vec<&str>| Command::Answer {
        question: question.clone(),
        answer: Answer::MultiSelected(keys.into_iter().map(str::to_owned).collect()),
    };
    assert!(matches!(apply(&store, &scope, run, command(vec!["a", "unknown"])).await, Err(ControlError::Invalid { .. })));
    assert!(matches!(apply(&store, &scope, run, command(vec!["a", "a"])).await, Err(ControlError::Invalid { .. })));
    assert_eq!(apply(&store, &scope, run, command(vec!["a", "b"])).await?.result, ResultKind::Answered);
    for _ in 0..40 {
        owner.tick().await?;
        if status(&pool, run).await? == "success" { break; }
    }
    let report = scarlett_runtime::flow::owner::inspect(&pool, scope.project(), run).await?;
    let gate = report["outcomes"].as_array().ok_or("missing outcomes")?.iter()
        .find(|item| item["node"] == "gate").ok_or("missing gate")?;
    assert_eq!(gate["output"], serde_json::json!(["a", "b"]));
    Ok(())
}

#[tokio::test]
async fn question_deadline_applies_default_after_owner_restart() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let mut input = gated("default-expiry", "Default expiry");
    input.source = "finish: gate\nnodes:\n  gate:\n    step: ask\n    config: {question: Continue, question_type: yes_no, default: true}\n    budget: {timeout: 5m}\n".into();
    let run = start(&pool, &scope, input).await?.id;
    must_apply(&store, &scope, run, Command::Start { resume: false }).await;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1 AND project_id = $2")
        .bind(run).bind(scope.project()).fetch_one(&pool).await?;
    let mut owner = Owner::new(pool.clone(), "expiry-owner".into(), "test".into(), StandardPolicy::default());
    assert!(owner.claim(shard).await?);
    let mut deadline = None;
    for _ in 0..40 {
        owner.tick().await?;
        if let Some(question) = store.get(&scope, &id(run)?).await?.questions.first() {
            deadline = question.timeout_seconds;
            break;
        }
    }
    assert!(deadline.is_some_and(|seconds| (1..=300).contains(&seconds)));
    sqlx::query("UPDATE flow.timer SET due_at = clock_timestamp() - interval '1 second' WHERE run_id = $1 AND kind = 'timeout'")
        .bind(run).execute(&pool).await?;
    drop(owner);
    sqlx::query("UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second' WHERE shard = $1")
        .bind(shard).execute(&pool).await?;
    let mut restarted = Owner::new(pool.clone(), "expiry-restarted".into(), "test".into(), StandardPolicy::default());
    assert!(restarted.claim(shard).await?);
    for _ in 0..40 {
        restarted.tick().await?;
        if status(&pool, run).await? == "success" { break; }
    }
    assert_eq!(status(&pool, run).await?, "success");
    let report = scarlett_runtime::flow::owner::inspect(&pool, scope.project(), run).await?;
    let outcomes = report["outcomes"].as_array().ok_or("missing outcomes")?;
    let gates: Vec<_> = outcomes.iter().filter(|item| item["node"] == "gate").collect();
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0]["output"], true);
    Ok(())
}

#[tokio::test]
async fn run_policy_answers_default_and_records_automatic_origin() -> TestResult {
    let pool = pool().await?;
    let scope = scope("demo")?;
    let store = PgControlStore::new(pool.clone());
    let mut input = gated("automatic-answer", "Automatic answer");
    input.context = serde_json::json!({"auto_answer": true});
    input.source = "finish: gate\nnodes:\n  gate:\n    step: ask\n    config: {question: Continue, question_type: yes_no, default: true}\n".into();
    let run = start(&pool, &scope, input).await?.id;
    must_apply(&store, &scope, run, Command::Start { resume: false }).await;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1 AND project_id = $2")
        .bind(run).bind(scope.project()).fetch_one(&pool).await?;
    let mut owner = Owner::new(pool.clone(), "automatic-owner".into(), "test".into(), StandardPolicy::default());
    assert!(owner.claim(shard).await?);
    for _ in 0..40 {
        owner.tick().await?;
        if status(&pool, run).await? == "success" { break; }
    }
    assert_eq!(status(&pool, run).await?, "success");
    let report = scarlett_runtime::flow::owner::inspect(&pool, scope.project(), run).await?;
    let gate = report["outcomes"].as_array().ok_or("missing outcomes")?.iter()
        .find(|item| item["node"] == "gate").ok_or("missing gate")?;
    assert_eq!(gate["output"], true);
    let audit: (String, bool) = sqlx::query_as("SELECT actor, system_actor FROM flow.intervention_audit WHERE project_id = $1 AND run_id = $2 AND kind = 'answer'")
        .bind(scope.project()).bind(run).fetch_one(&pool).await?;
    assert_eq!(audit, ("automatic".to_owned(), true));
    Ok(())
}
