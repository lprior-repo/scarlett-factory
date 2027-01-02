use scarlett_runtime::flow::owner::{self, Resumed};
use serde_json::json;

use super::agent_api_support::{Fleet, PROJECT, Test, budget, lapse, result, status};

fn nested(question: &str, depth: usize) -> String {
    let mut source = question.to_owned();
    for _ in 0..depth {
        let quoted = serde_json::to_string(&source).expect("workflow string");
        source = format!("nodes:\n  nested:\n    step: workflow\n    config:\n      workflow: {quoted}\n      input: '${{{{ input }}}}'\n");
    }
    source
}

async fn question(pool: &sqlx::PgPool) -> Result<owner::Suspension, Box<dyn std::error::Error>> {
    let runs: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT run_id FROM flow.run WHERE status = 'running'")
        .fetch_all(pool).await?;
    let mut questions = Vec::new();
    for run in runs {
        questions.extend(owner::suspensions(pool, PROJECT, run).await?);
    }
    assert_eq!(questions.len(), 1);
    Ok(questions.remove(0))
}

const ASK: &str = "nodes:\n  gate:\n    step: ask\n    config: {question: '${{ input }}'}\n";

async fn nested_roundtrip(depth: usize) -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let graph = nested(ASK, depth);
    let run = owner::start_yaml(pool, PROJECT, "nested", &graph, json!({"input":{"value":7}})).await?;
    let mut first = Fleet::new(pool, "first");
    assert!(first.drive(pool, run).await?.is_empty());
    let suspended = question(pool).await?;
    assert_ne!(suspended.key.run_id, run);
    assert_eq!(suspended.payload, json!({"question":{"value":7}}));
    assert_eq!(status(pool, run).await?, "running");
    drop(first);
    lapse(pool).await?;
    assert_eq!(owner::resume_only(pool, PROJECT, suspended.key.run_id, json!({"value":19})).await?, Resumed::Accepted);
    let mut second = Fleet::new(pool, "second");
    assert!(second.drive(pool, run).await?.is_empty());
    assert_eq!(status(pool, run).await?, "success");
    let mut expected = json!({"value":19});
    let mut child = suspended.key.run_id;
    for _ in 0..depth {
        expected = json!({"run_id":child,"status":"success","result":expected});
        child = sqlx::query_scalar("SELECT parent_run FROM flow.run WHERE run_id = $1")
            .bind(child).fetch_one(pool).await?;
    }
    assert_eq!(child, run);
    assert_eq!(result(pool, run).await?, expected);
    assert!(owner::suspensions(pool, PROJECT, suspended.key.run_id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn run_resume_without_a_question_is_refused_without_changing_execution() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let graph = "nodes: {work: {step: model, config: {prompt: work, input: original}}}";
    let run = owner::start_yaml(pool, PROJECT, "running", graph, json!({})).await?;
    assert_eq!(owner::resume_only(pool, PROJECT, run, json!("unexpected")).await?, Resumed::NotSuspended);
    assert_eq!(status(pool, run).await?, "running");
    let mut fleet = Fleet::new(pool, "owner");
    assert_eq!(fleet.drive(pool, run).await?, ["work"]);
    assert_eq!(result(pool, run).await?, json!({"node":"work","saw":"original"}));
    Ok(())
}

#[tokio::test]
async fn nested_question_resumes_by_child_run_after_owner_restart() -> Test {
    nested_roundtrip(1).await
}

#[tokio::test]
async fn deeply_nested_question_resumes_after_owner_restart() -> Test {
    nested_roundtrip(2).await
}

#[tokio::test]
async fn consecutive_nested_questions_keep_distinct_inputs_and_executions() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let child = serde_json::to_string(ASK)?;
    let graph = format!("nodes:\n  first:\n    step: workflow\n    config: {{workflow: {child}, input: '${{{{ input }}}}'}}\n    next: {{to: second, map: '${{{{ output.result }}}}'}}\n  second:\n    step: workflow\n    config: {{workflow: {child}, input: '${{{{ input }}}}'}}\n");
    let run = owner::start_yaml(pool, PROJECT, "serial", &graph, json!({"input":{"value":1}})).await?;
    let mut fleet = Fleet::new(pool, "owner");
    fleet.drive(pool, run).await?;
    let first = question(pool).await?;
    assert_eq!(first.payload, json!({"question":{"value":1}}));
    assert_eq!(owner::resume(pool, PROJECT, first.key, json!({"value":2})).await?, Resumed::Accepted);
    fleet.drive(pool, run).await?;
    let second = question(pool).await?;
    assert_ne!(first.key.run_id, second.key.run_id);
    assert_eq!(second.payload, json!({"question":{"value":2}}));
    assert_eq!(owner::resume(pool, PROJECT, second.key, json!({"value":3})).await?, Resumed::Accepted);
    fleet.drive(pool, run).await?;
    assert_eq!(result(pool, run).await?, json!({"run_id":second.key.run_id,"status":"success","result":{"value":3}}));
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE parent_run = $1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(children, 2);
    let executions: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id = $1")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(executions, 2);
    Ok(())
}

#[tokio::test]
async fn resumed_nested_loop_uses_current_input_and_routes_only_selected_branch() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let child = serde_json::to_string(ASK)?;
    let graph = format!(r#"entry: cycle
finish: accepted
nodes:
  cycle:
    step: workflow
    join: any
    budget: {{max_firings: 4}}
    config: {{workflow: {child}, input: '${{{{ input }}}}'}}
    select:
      - when: "output.result.value < 2"
        to: cycle
        back: true
        map: "${{{{ {{value: output.result.value + 1}} }}}}"
      - when: "output.result.value == 2"
        to: accepted
        map: "${{{{ output.result }}}}"
      - to: rejected
  accepted:
    step: model
    config: {{prompt: accepted, input: '${{{{ input.value }}}}'}}
  rejected:
    step: model
    config: {{prompt: rejected, input: wrong}}
"#);
    let run = owner::start_yaml(pool, PROJECT, "loop", &graph, json!({"input":{"value":0}})).await?;
    let mut fleet = Fleet::new(pool, "owner");
    assert!(fleet.drive(pool, run).await?.is_empty());
    let first = question(pool).await?;
    assert_eq!(first.payload, json!({"question":{"value":0}}));
    assert_eq!(owner::resume(pool, PROJECT, first.key, json!({"value":0})).await?, Resumed::Accepted);
    assert!(fleet.drive(pool, run).await?.is_empty());
    let second = question(pool).await?;
    assert_eq!(second.payload, json!({"question":{"value":1}}));
    assert_eq!(owner::resume(pool, PROJECT, second.key, json!({"value":2})).await?, Resumed::Accepted);
    assert_eq!(fleet.drive(pool, run).await?, ["accepted"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"node":"accepted","saw":2}));
    Ok(())
}

#[tokio::test]
async fn mapped_resume_value_is_used_by_the_following_branch_condition() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let graph = r#"entry: gate
finish: accepted
nodes:
  gate:
    step: ask
    config: {question: choose}
    next: {to: mapped, map: '${{ {route: output.choice} }}'}
  mapped:
    step: noop
    config: '${{ input }}'
    select:
      - when: "output.route == 'yes'"
        to: accepted
      - to: rejected
  accepted: {step: model, config: {prompt: accepted, input: '${{ input.route }}'}}
  rejected: {step: model, config: {prompt: rejected, input: wrong}}
"#;
    let run = owner::start_yaml(pool, PROJECT, "mapped", graph, json!({})).await?;
    let mut fleet = Fleet::new(pool, "owner");
    fleet.drive(pool, run).await?;
    let suspended = question(pool).await?;
    assert_eq!(owner::resume(pool, PROJECT, suspended.key, json!({"choice":"yes"})).await?, Resumed::Accepted);
    assert_eq!(fleet.drive(pool, run).await?, ["accepted"]);
    assert_eq!(result(pool, run).await?, json!({"node":"accepted","saw":"yes"}));
    Ok(())
}
