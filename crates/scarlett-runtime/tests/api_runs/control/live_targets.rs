use super::*;
use scarlett_runtime::flow::store::steps;

async fn live_model(key: &str) -> Result<(PgPool, Scope, PgControlStore, Uuid), Box<dyn std::error::Error>> {
    let (pool, scope, store, run, _) = live_model_claim(key).await?;
    Ok((pool, scope, store, run))
}

async fn live_model_claim(key: &str) -> Result<(PgPool, Scope, PgControlStore, Uuid, scarlett_runtime::flow::store::types::StepClaim), Box<dyn std::error::Error>> {
    let pool = pool().await?;
    let api_scope = scope("demo")?;
    let scope = Scope::new("acme", "demo")?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, 1000) ON CONFLICT (project_id) DO NOTHING")
        .bind(scope.project()).execute(&pool).await?;
    let mut input = request(key, key);
    input.source = "finish: writer\nnodes: {writer: {step: model, config: {prompt: 'Write', session: true}}}".to_owned();
    let run = start(&pool, &api_scope, input).await?.id;
    let store = PgControlStore::new(pool.clone());
    must_apply(&store, &scope, run, Command::Start { resume: false }).await;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id = $1 AND run_id = $2")
        .bind(scope.project()).bind(run).fetch_one(&pool).await?;
    let policy = StandardPolicy { model_cost: 50, ..StandardPolicy::default() };
    let mut owner = Owner::new(pool.clone(), format!("owner-{key}"), "target-machine".to_owned(), policy);
    assert!(owner.claim(shard).await?);
    for _ in 0..8 {
        owner.tick().await?;
        if let Some(claim) = steps::claim(&pool, "model", "target-machine", "target-worker", 30_000).await? {
            assert_eq!(claim.key.run_id, run);
            return Ok((pool, scope, store, run, claim));
        }
    }
    Err("model stage did not start".into())
}

#[tokio::test]
async fn pairing_delivers_distinct_messages_once_to_the_live_stage() -> TestResult {
    use scarlett_runtime::api_runs::pairing;
    let (pool, _, _, run, claim) = live_model_claim("pair-messages").await?;
    sqlx::raw_sql(include_str!("../../../../../migrations/0552-run-pairing.sql"))
        .execute(&pool).await?;
    let scope = scope("demo")?;
    let targets = pairing::targets(&pool, &scope, run).await?;
    let target = targets.first().ok_or("missing pairable target")?;
    let record = pairing::start(&pool, &scope, run, &target.stage_id).await?;
    let pair_id = record["pair_id"].as_str().ok_or("missing pair id")?.parse::<Ulid>()?;
    let pair = api_runs::ulid_to_uuid(pair_id);
    assert_eq!(pairing::get(&pool, &scope, run, Some(pair)).await?, Some(record));
    let first = pairing::send(&pool, &scope, run, pair, "repeat", Some("client-1"), "user").await?;
    let retry = pairing::send(&pool, &scope, run, pair, "repeat", Some("client-1"), "user").await?;
    assert_eq!(first, retry);
    let second = pairing::send(&pool, &scope, run, pair, "repeat", Some("client-2"), "user").await?;
    assert_ne!(first["message_id"], second["message_id"]);
    apply_pair_steers(&pool, &claim).await?;
    use scarlett_runtime::flow::steps::model::session;
    let turn = session::open_turn(&pool, claim.key, claim.claim_no, "writer", "Write").await?;
    assert_eq!(turn.input, "Write\n\nrepeat\n\nrepeat");
    let replay = session::open_turn(&pool, claim.key, claim.claim_no, "writer", "Write").await?;
    assert_eq!(replay.seq, turn.seq);
    assert_eq!(replay.input, turn.input);
    let page = pairing::transcript(&pool, &scope, run, pair, 1, 10).await?;
    assert_eq!(page["data"].as_array().ok_or("missing events")?.len(), 3);
    assert_eq!(page["meta"]["complete"], false);
    assert_eq!(pairing::end(&pool, &scope, run, pair).await?["status"], "ended");
    assert!(pairing::send(&pool, &scope, run, pair, "late", None, "user").await.is_err());
    Ok(())
}

async fn apply_pair_steers(pool: &PgPool, claim: &scarlett_runtime::flow::store::types::StepClaim) -> TestResult {
    use scarlett_runtime::flow::steps::model::session::{self, Delivery, SteerCommand};

    let pending = steps::pending_steer(pool, claim, 8).await?;
    assert_eq!(pending.len(), 2);
    for item in pending {
        let mut tx = pool.begin().await?;
        assert!(steps::lock_pending_steer(&mut tx, claim, &item).await?);
        let command = SteerCommand {
            command_id: item.command_id, key: claim.key, claim_no: claim.claim_no,
            node: item.node, dedupe_key: item.dedupe_key, text: item.text,
        };
        assert_eq!(session::apply_steer(&mut tx, &command).await?, Delivery::Applied);
        assert!(steps::ack_steer(&mut tx, claim, command.command_id).await?);
        tx.commit().await?;
    }
    assert!(steps::pending_steer(pool, claim, 8).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn steering_refusals_expose_only_reason_codes() -> TestResult {
    use scarlett_runtime::api_runs::control::SteerError;
    for (reason, code) in [
        (SteerError::NoLiveTurn, Some("no_live_turn")),
        (SteerError::NoSuchStage, Some("no_such_stage")),
        (SteerError::NoLiveAgent, None),
        (SteerError::SeveralLiveAgents, None),
        (SteerError::Finished, None),
    ] {
        assert_eq!(reason.code(), code);
    }
    let (pool, scope, store, run) = live_model("refusal-codes").await?;
    let steer = || Command::Steer { text: "change".to_owned(), stage: None, interrupt: false };
    sqlx::query("UPDATE flow.step SET claim_until=clock_timestamp() - interval '1 second' WHERE run_id=$1 AND queue='model'")
        .bind(run).execute(&pool).await?;
    assert!(matches!(apply(&store, &scope, run, steer()).await,
        Err(ControlError::Conflict { code: None, .. })));
    finish(&pool, run, "succeeded").await?;
    assert!(matches!(apply(&store, &scope, run, steer()).await,
        Err(ControlError::Conflict { code: None, .. })));
    Ok(())
}

#[tokio::test]
async fn steering_a_stage_that_is_not_live_is_rejected() -> TestResult {
    let (pool, scope, store, run) = live_model("missing-stage").await?;
    let result = apply(&store, &scope, run, Command::Steer { text: "change".to_owned(), stage: Some("other".to_owned()), interrupt: false }).await;
    assert!(matches!(result, Err(ControlError::Conflict { code: Some("no_such_stage"), .. })));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run_signal WHERE run_id = $1").bind(run).fetch_one(&pool).await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn steering_and_interrupting_resolve_the_same_named_or_default_stage() -> TestResult {
    for (key, named, interrupt) in [("named-steer", true, false), ("named-interrupt", true, true), ("default-steer", false, false), ("default-interrupt", false, true)] {
        let (pool, scope, store, run) = live_model(key).await?;
        let stage = named.then(|| "writer".to_owned());
        let command = if interrupt { Command::Interrupt { text: None, stage } } else { Command::Steer { text: "change".to_owned(), stage, interrupt: false } };
        let applied = apply(&store, &scope, run, command).await?;
        assert!(matches!(applied.result, ResultKind::Control(_)));
        let target: String = sqlx::query_scalar("SELECT stage FROM flow.run_signal WHERE run_id=$1")
            .bind(run).fetch_one(&pool).await?;
        assert_eq!(target, "writer");
    }
    Ok(())
}
