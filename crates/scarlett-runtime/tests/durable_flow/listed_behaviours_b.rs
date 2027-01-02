use scarlett_runtime::flow::owner::{self, Resumed};
use serde_json::{Value, json};

use super::agent_api_support::{PROJECT, Test, budget, drive, owner as driver, result, status};

#[tokio::test]
async fn empty_resume_payload_preserves_the_run_identity_and_reaches_the_next_node() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let graph = "nodes:\n  gate: {step: ask, config: {question: continue}, next: done}\n  done: {step: noop, config: '${{ nodes.gate.output }}'}\n";
    let run = owner::start_yaml(pool, PROJECT, "empty", graph, json!({})).await?;
    let mut owner = driver(pool, run, "empty-owner").await?;
    drive(&mut owner, pool, run).await?;
    let waiting = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].key.run_id, run);
    assert_eq!(waiting[0].payload, json!({"question":"continue"}));
    assert_eq!(owner::resume(pool, PROJECT, waiting[0].key, json!({})).await?, Resumed::Accepted);
    drive(&mut owner, pool, run).await?;
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({}));
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn conditional_question_preserves_prior_values_across_owner_recovery() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let graph = r#"nodes:
  seed:
    step: noop
    config: {count: 19, flags: [true, false]}
    select:
      - when: ${{ output.count == 19 }}
        to: gate
      - to: wrong
  gate: {step: ask, config: {question: '${{ nodes.seed.output }}'}, next: done}
  wrong: {step: noop, config: {value: wrong}}
  done:
    step: noop
    config: {prior: '${{ nodes.seed.output }}', answer: '${{ nodes.gate.output }}'}
"#;
    let run = owner::start_yaml(pool, PROJECT, "conditional", graph, json!({})).await?;
    let mut first = driver(pool, run, "conditional-first").await?;
    drive(&mut first, pool, run).await?;
    let waiting = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].node, "gate");
    assert_eq!(waiting[0].payload, json!({"question": {"count":19,"flags":[true,false]}}));
    drop(first);
    super::expire(pool, super::agent_api_support::shard_of(pool, run).await?).await?;
    let mut second = driver(pool, run, "conditional-second").await?;
    assert_eq!(owner::resume(pool, PROJECT, waiting[0].key, json!({"approved":true})).await?, Resumed::Accepted);
    drive(&mut second, pool, run).await?;
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"prior":{"count":19,"flags":[true,false]},"answer":{"approved":true}}));
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert!(report["outcomes"].as_array().ok_or("missing outcomes")?.iter().all(|outcome| outcome["node"] != "wrong"));
    Ok(())
}

#[tokio::test]
async fn mapped_loop_inputs_survive_each_suspend_and_resume_cycle() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let graph = r#"finish: done
nodes:
  mapped:
    step: noop
    join: any
    budget: {max_firings: 4}
    config: {round: '${{ generation }}', original: '${{ params.original }}'}
    next: gate
  gate:
    step: ask
    budget: {max_firings: 4}
    config: {question: '${{ nodes.mapped.output }}'}
    select:
      - when: ${{ output == 'done' }}
        to: done
      - to: mapped
        back: true
  done:
    step: noop
    config: {mapped: '${{ nodes.mapped.output }}', answer: '${{ nodes.gate.output }}'}
"#;
    let run = owner::start_yaml(pool, PROJECT, "mapped-loop", graph, json!({"params":{"original":{"n":7,"enabled":true}}})).await?;
    let mut owner = driver(pool, run, "mapped-loop-owner").await?;
    let mut previous = None;
    for (round, answer) in [(0, "again"), (1, "done")] {
        drive(&mut owner, pool, run).await?;
        let waiting = owner::suspensions(pool, PROJECT, run).await?;
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].payload, json!({"question":{"round":round,"original":{"n":7,"enabled":true}}}));
        assert_ne!(previous, Some(waiting[0].key));
        previous = Some(waiting[0].key);
        assert_eq!(owner::resume(pool, PROJECT, waiting[0].key, json!(answer)).await?, Resumed::Accepted);
    }
    drive(&mut owner, pool, run).await?;
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"mapped":{"round":1,"original":{"n":7,"enabled":true}},"answer":"done"}));
    let states: Vec<String> = sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id = $1 ORDER BY firing")
        .bind(run).fetch_all(pool).await?;
    assert_eq!(states, ["done"; 5]);
    Ok(())
}

async fn indexed_questions(max_parallel: u32) -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let graph = format!(r#"entry: each
finish: joined
nodes:
  each:
    step: noop
    for_each: {{items: '${{{{ params.items }}}}', max_parallel: {max_parallel}, until: joined}}
    next: gate
  gate:
    step: ask
    config: {{question: '${{{{ {{item: item, position: index}} }}}}'}}
    next: joined
  joined: {{step: noop, config: {{answers: '${{{{ inputs }}}}'}}}}
"#);
    let run = owner::start_yaml(pool, PROJECT, "indexed", &graph, json!({"params":{"items":["red","blue","green"]}})).await?;
    let mut owner = driver(pool, run, "indexed-owner").await?;
    let mut answered = Vec::new();
    for _ in 0..8 {
        drive(&mut owner, pool, run).await?;
        let waiting = owner::suspensions(pool, PROJECT, run).await?;
        if waiting.is_empty() {
            break;
        }
        assert!(waiting.len() <= max_parallel as usize);
        for question in waiting.into_iter().rev() {
            let index = question.payload["question"]["position"].as_u64().ok_or("missing item index")?;
            let expected = ["red", "blue", "green"].get(index as usize).ok_or("invalid item index")?;
            assert_eq!(question.payload["question"]["item"], *expected);
            let answer = json!({"index":index,"item":expected});
            assert_eq!(owner::resume(pool, PROJECT, question.key, answer).await?, Resumed::Accepted);
            answered.push(index);
        }
    }
    answered.sort_unstable();
    assert_eq!(answered, [0, 1, 2]);
    assert_eq!(status(pool, run).await?, "success");
    let output = result(pool, run).await?;
    let answers = output["answers"].as_array().ok_or("missing joined answers")?;
    let values: Vec<&Value> = answers.iter().map(|answer| &answer["value"]).collect();
    assert_eq!(values, [&json!({"index":0,"item":"red"}), &json!({"index":1,"item":"blue"}), &json!({"index":2,"item":"green"})]);
    Ok(())
}

#[tokio::test]
async fn serial_item_questions_resume_with_their_original_index() -> Test {
    indexed_questions(1).await
}

#[tokio::test]
async fn concurrent_item_questions_resume_with_their_original_index() -> Test {
    indexed_questions(3).await
}

#[tokio::test]
async fn bounded_item_questions_resume_with_their_original_index() -> Test {
    indexed_questions(2).await
}

#[tokio::test]
async fn unfinished_positioned_records_hold_the_remaining_projection_until_run_ends() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "ordered-hold", "nodes: {done: {step: noop}}", json!({})).await?;
    sqlx::query("INSERT INTO public.scarlett_api_runs (org,project_id,run_id,request_digest,title,created_at) VALUES ($1,$2,$3,$4,'ordered',now())")
        .bind("ordered").bind(PROJECT).bind(run).bind([0_u8; 32].as_slice()).execute(pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_stage_checkpoints (org,project_id,run_id,execution,firing,attempt,checkpoint_sha,branch,recorded_at) VALUES ($1,$2,$3,0,999,1,'abcd','main','2000-01-02'::timestamptz), ($1,$2,$3,0,1,1,'efgh','main','2100-01-01'::timestamptz)")
        .bind("ordered").bind(PROJECT).bind(run).execute(pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_records (org,project_id,run_id,seq,kind,body,at) VALUES ($1,$2,$3,1,'before','{}','2000-01-01'::timestamptz), ($1,$2,$3,2,'after','{}','2000-01-03'::timestamptz)")
        .bind("ordered").bind(PROJECT).bind(run).execute(pool).await?;
    let active = owner::inspect(pool, PROJECT, run).await?;
    let visible = active["ordered_records"].as_array().ok_or("missing ordered records")?;
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["record"]["kind"], "before");
    let mut worker = driver(pool, run, "ordered-owner").await?;
    drive(&mut worker, pool, run).await?;
    let ended = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(ended["status"], "success");
    let visible = ended["ordered_records"].as_array().ok_or("missing ordered records")?;
    let before = visible.iter().position(|v| v["record"]["kind"] == "before").ok_or("before missing")?;
    let unmatched = visible.iter().position(|v| v["record"]["firing"] == 999).ok_or("unmatched missing")?;
    let after = visible.iter().position(|v| v["record"]["kind"] == "after").ok_or("after missing")?;
    let finish = visible.iter().position(|v| v["event"]["kind"] == "finished" && v["event"]["firing"] == 1).ok_or("finish missing")?;
    let matched = visible.iter().position(|v| v["record"]["firing"] == 1).ok_or("matched missing")?;
    assert!(before < unmatched && unmatched < after && after < finish);
    assert_eq!(matched, finish + 1);
    Ok(())
}
