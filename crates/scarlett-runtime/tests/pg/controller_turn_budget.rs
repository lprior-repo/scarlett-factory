use std::error::Error;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use scarlett_runtime::pg::controller_turn_budget::{
    MAX_LOGICAL_TURN_ID_BYTES, TurnBudget, TurnBudgetError, ensure_schema, reserve_turn_request,
};
use scarlett_runtime::pg::controller_turn_messages::TurnScope;
use scarlett_runtime::pg::memory_threads::{NewMemoryThread, save_thread};
use scarlett_runtime::pg::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
    raw_sql,
};

const DDL: &str = crate::support::MEMORY_THREADS_SCHEMA;

const THREAD_ID: &str = "budget-thread";
const RESOURCE_ID: &str = "local";
const THREAD_BASELINE: &str = "2026-12-08T00:00:00.000Z";
const SCOPE: TurnScope<'static> = TurnScope {
    thread_id: THREAD_ID,
    resource_id: RESOURCE_ID,
};

static DB_SEQ: AtomicUsize = AtomicUsize::new(0);
static TURN_ID_SEQ: AtomicUsize = AtomicUsize::new(0);

fn admin_url() -> Result<String, Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL").unwrap_or_default();
    assert!(
        !url.is_empty(),
        "SCARLETT_PG_TEST_URL must name a disposable local PostgreSQL lab"
    );
    let options = PgConnectOptions::from_str(&url)?;
    let host = options.get_host();
    assert!(
        host == "127.0.0.1" || host == "localhost",
        "SCARLETT_PG_TEST_URL must be a local disposable lab, got {url}"
    );
    Ok(url)
}

async fn fresh_pool() -> Result<PgPool, Box<dyn Error>> {
    let admin_url = admin_url()?;
    let (base, _) = admin_url
        .rsplit_once('/')
        .ok_or("SCARLETT_PG_TEST_URL must be a postgres URL")?;
    let database = format!(
        "turn_budget_{}_{}",
        std::process::id(),
        DB_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await?;
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;
    drop(admin);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&format!("{base}/{database}"))
        .await?;
    raw_sql(DDL).execute(&pool).await?;
    ensure_schema(&pool).await?;
    Ok(pool)
}

async fn seed_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), Box<dyn Error>> {
    save_thread(
        pool,
        NewMemoryThread {
            id: thread_id,
            resource_id,
            title: "",
            metadata: None,
            created_at: THREAD_BASELINE,
            updated_at: THREAD_BASELINE,
        },
        None,
    )
    .await?;
    Ok(())
}

async fn seed_fence(
    pool: &PgPool,
    run_id: &str,
    generation: i64,
    owner_id: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_memory_run_fences ("runId", generation, "ownerId")
           VALUES ($1, $2, $3)"#,
    )
    .bind(run_id)
    .bind(generation)
    .bind(owner_id)
    .execute(pool)
    .await?;
    Ok(())
}

fn budget(rounds: i64, tokens: i64) -> TurnBudget {
    TurnBudget {
        remaining_rounds: rounds,
        remaining_tokens: tokens,
    }
}

async fn reserve(
    pool: &PgPool,
    turn: &str,
    opening: TurnBudget,
    request_tokens: i64,
) -> Result<Option<TurnBudget>, TurnBudgetError> {
    reserve_turn_request(pool, SCOPE, turn, opening, request_tokens, None).await
}

/// `(initial_rounds, initial_tokens, remaining_rounds, remaining_tokens)`.
async fn stored(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    turn: &str,
) -> Result<Option<(i64, i64, i64, i64)>, Box<dyn Error>> {
    let row = sqlx::query_as(
        "SELECT initial_rounds, initial_tokens, remaining_rounds, remaining_tokens
           FROM public.scarlett_controller_turn_budgets
          WHERE thread_id = $1 AND resource_id = $2 AND logical_turn_id = $3",
    )
    .bind(thread_id)
    .bind(resource_id)
    .bind(turn)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

async fn stored_rows(pool: &PgPool) -> Result<i64, Box<dyn Error>> {
    let rows = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_controller_turn_budgets")
        .fetch_one(pool)
        .await?;
    Ok(rows)
}

#[derive(Clone)]
struct ApprovalResumeProvider {
    calls: Arc<AtomicUsize>,
    request_tokens: Arc<Mutex<Vec<usize>>>,
}

impl scarlett_runtime::turn::controller_chat::AsyncChatProvider for ApprovalResumeProvider {
    fn stream<'a>(
        &'a self,
        body: &'a serde_json::Value,
        _cancel: &'a scarlett_runtime::turn::controller_chat::CancelFlag,
    ) -> scarlett_runtime::turn::controller_chat::TurnFuture<
        'a,
        Result<
            scarlett_runtime::turn::controller_chat::AsyncChatReply,
            scarlett_runtime::turn::FactoryError,
        >,
    > {
        Box::pin(async move {
            self.request_tokens
                .lock()
                .expect("request token capture lock")
                .push(
                    serde_json::to_vec(body)
                        .expect("serialize provider request")
                        .len()
                        .div_ceil(3),
                );
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let chunk = if call == 0 || call == 2 {
                serde_json::json!({"choices": [{"delta": {"content": "initial response"}}]})
            } else {
                serde_json::json!({
                    "choices": [{"delta": {"tool_calls": [{
                        "index": 0,
                        "id": "approval-call",
                        "function": {
                            "name": "echo",
                            "arguments": serde_json::json!({"text": "approved"}).to_string()
                        }
                    }]}}]
                })
            };
            let stream =
                futures::stream::iter([Ok::<_, scarlett_runtime::turn::FactoryError>(chunk)]);
            Ok(scarlett_runtime::turn::controller_chat::AsyncChatReply::Stream(Box::pin(stream)))
        })
    }
}

struct ApprovalResumeGate {
    decisions: usize,
}

impl scarlett_runtime::turn::controller_turn::AsyncApprovalGate for ApprovalResumeGate {
    fn arm<'a>(
        &'a mut self,
        _call_id: &'a str,
        _name: &'a str,
        _args: &'a serde_json::Value,
    ) -> scarlett_runtime::turn::controller_turn::TurnFuture<
        'a,
        Result<(), scarlett_runtime::turn::FactoryError>,
    > {
        Box::pin(async { Ok(()) })
    }

    fn decide<'a>(
        &'a mut self,
        _call_id: &'a str,
        _name: &'a str,
        _args: &'a serde_json::Value,
    ) -> scarlett_runtime::turn::controller_turn::TurnFuture<
        'a,
        Result<
            scarlett_runtime::turn::controller_turn::ApprovalDecision,
            scarlett_runtime::turn::FactoryError,
        >,
    > {
        Box::pin(async move {
            self.decisions += 1;
            Ok(scarlett_runtime::turn::controller_turn::ApprovalDecision::Approved)
        })
    }
}

struct ApprovalResumeTools {
    runs: usize,
}

impl scarlett_runtime::turn::controller_turn::AsyncToolRunner for ApprovalResumeTools {
    fn run<'a>(
        &'a mut self,
        _name: &'a str,
        args: &'a serde_json::Value,
    ) -> scarlett_runtime::turn::controller_turn::TurnFuture<
        'a,
        Result<serde_json::Value, scarlett_runtime::turn::FactoryError>,
    > {
        Box::pin(async move {
            self.runs += 1;
            Ok(serde_json::json!({"echoed": args["text"]}))
        })
    }
}

struct ApprovalResumeIds(usize);

impl scarlett_runtime::turn::controller_turn::IdSource for ApprovalResumeIds {
    fn next_id(&mut self) -> String {
        let id = format!("approval-resume-{}", self.0);
        self.0 += 1;
        id
    }
}

struct ApprovalResumeClock;

impl scarlett_runtime::turn::controller_turn::Clock for ApprovalResumeClock {
    fn now(&self) -> String {
        THREAD_BASELINE.to_owned()
    }
}

struct ApprovalResumeEvents;

impl scarlett_runtime::turn::controller_turn::AsyncEventSink for ApprovalResumeEvents {
    fn emit<'a>(
        &'a mut self,
        _event: serde_json::Value,
    ) -> scarlett_runtime::turn::controller_turn::TurnFuture<
        'a,
        Result<(), scarlett_runtime::turn::FactoryError>,
    > {
        Box::pin(async { Ok(()) })
    }
}

async fn run_approved_budget_turn(
    pool: PgPool,
    calls: Arc<AtomicUsize>,
    turn_id: &str,
    max_steps: usize,
    user_text: &str,
    request_tokens: Arc<Mutex<Vec<usize>>>,
    yolo: bool,
) -> Result<
    (
        scarlett_runtime::turn::controller_turn::TurnCompletion,
        usize,
        usize,
    ),
    scarlett_runtime::turn::FactoryError,
> {
    use scarlett_runtime::turn::controller_turn::{
        AsyncTurnDeps, TurnConfig, send_async_streaming,
    };
    use scarlett_runtime::turn_pg::{scope::TurnStoreScope, sink::PgTurnRowSink};

    let provider = ApprovalResumeProvider {
        calls,
        request_tokens,
    };
    let mut ids = ApprovalResumeIds(TURN_ID_SEQ.fetch_add(100, Ordering::Relaxed));
    let clock = ApprovalResumeClock;
    let history = scarlett_runtime::turn_pg::history::load_thread_history(&pool, SCOPE)
        .await
        .map_err(|error| scarlett_runtime::turn::FactoryError::new(error.to_string()))?;
    let mut tools = ApprovalResumeTools { runs: 0 };
    let mut approval = ApprovalResumeGate { decisions: 0 };
    let tool = serde_json::json!({
        "type": "function",
        "function": {"name": "echo", "parameters": {"type": "object"}}
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let mut sink = PgTurnRowSink::new(pool, TurnStoreScope::new(THREAD_ID, RESOURCE_ID));
    let mut events = ApprovalResumeEvents;
    let config = TurnConfig {
        model: "test-model".to_owned(),
        provider: "test-provider".to_owned(),
        instructions: "sys".to_owned(),
        logical_turn_id: turn_id.to_owned(),
        thread_id: THREAD_ID.to_owned(),
        resource_id: RESOURCE_ID.to_owned(),
        tools: vec![tool],
        max_steps,
        yolo,
    };
    let deps = AsyncTurnDeps {
        provider: &provider,
        ids: &mut ids,
        clock: &clock,
        tools: &mut tools,
        approval: &mut approval,
        cancel,
        history: &history,
        sink: &mut sink,
    };
    let completion = send_async_streaming(&config, user_text, deps, &mut events).await?;
    Ok((completion, approval.decisions, tools.runs))
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn exhausted_budget_survives_controller_resume_after_approved_tool_call()
-> Result<(), Box<dyn Error>> {
    use scarlett_runtime::turn::controller_chat::build_chat_request;
    use scarlett_runtime::turn::controller_turn::TurnTerminalReason;

    let tool = serde_json::json!({
        "type": "function",
        "function": {"name": "echo", "parameters": {"type": "object"}}
    });
    let mut request = build_chat_request("test-model", &[], std::slice::from_ref(&tool));
    request["messages"] = serde_json::json!([
        {"role": "system", "content": "sys"},
        {"role": "user", "content": "hi"}
    ]);
    let first_request_tokens = serde_json::to_vec(&request)?.len().div_ceil(3);
    request["messages"] = serde_json::json!([
        {"role": "system", "content": "sys"},
        {"role": "user", "content": "hi"},
        {"role": "assistant", "content": "initial response"},
        {"role": "user", "content": "resume"}
    ]);
    let resumed_tool_request_tokens = serde_json::to_vec(&request)?.len().div_ceil(3);
    let token_initial_tokens = i64::try_from(first_request_tokens + resumed_tool_request_tokens)?;
    let rounds_initial_tokens = token_initial_tokens + 100_000;
    for (case, initial_rounds, initial_tokens) in [
        ("rounds", 2, rounds_initial_tokens),
        ("tokens", 5, token_initial_tokens),
    ] {
        let pool = fresh_pool().await?;
        seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
        let turn_id = format!("approval-resume-exhaustion-{case}");
        sqlx::query(
            "INSERT INTO public.scarlett_controller_turn_budgets
             (thread_id, resource_id, logical_turn_id, initial_rounds, initial_tokens,
              remaining_rounds, remaining_tokens)
             VALUES ($1, $2, $3, $4, $5, $4, $5)",
        )
        .bind(THREAD_ID)
        .bind(RESOURCE_ID)
        .bind(&turn_id)
        .bind(initial_rounds)
        .bind(initial_tokens)
        .execute(&pool)
        .await?;
        let calls = Arc::new(AtomicUsize::new(0));
        let request_tokens = Arc::new(Mutex::new(Vec::new()));
        let (first_completion, first_approvals, first_tools) = run_approved_budget_turn(
            pool.clone(),
            Arc::clone(&calls),
            &turn_id,
            1,
            "hi",
            Arc::clone(&request_tokens),
            false,
        )
        .await?;
        assert_eq!(first_completion.terminal, TurnTerminalReason::Complete);
        assert_eq!(first_approvals, 0);
        assert_eq!(first_tools, 0);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let first_debit = {
            let captured_tokens = request_tokens.lock().expect("request token capture lock");
            assert_eq!(captured_tokens[0], first_request_tokens);
            i64::try_from(captured_tokens[0])?
        };
        let after_first = budget(
            initial_rounds - 1,
            initial_tokens - i64::try_from(first_debit)?,
        );
        assert_eq!(
            stored(&pool, THREAD_ID, RESOURCE_ID, &turn_id).await?,
            Some((
                initial_rounds,
                initial_tokens,
                after_first.remaining_rounds,
                after_first.remaining_tokens
            )),
            "the first process has spent one real request before the controller resumes"
        );

        let (completion, approvals, tool_runs) = run_approved_budget_turn(
            pool.clone(),
            Arc::clone(&calls),
            &turn_id,
            5,
            "resume",
            Arc::clone(&request_tokens),
            false,
        )
        .await?;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(approvals, 1, "the emitted tool call was approved");
        assert_eq!(
            tool_runs, 1,
            "the approved tool ran before the exhausted follow-up"
        );
        assert_eq!(completion.terminal, TurnTerminalReason::BudgetExhausted);
        let second_debit = {
            let captured_tokens = request_tokens.lock().expect("request token capture lock");
            assert_eq!(captured_tokens[1], resumed_tool_request_tokens);
            i64::try_from(captured_tokens[1])?
        };
        let after_approval = budget(
            initial_rounds - 2,
            initial_tokens - i64::try_from(first_debit + second_debit)?,
        );
        assert_eq!(
            stored(&pool, THREAD_ID, RESOURCE_ID, &turn_id).await?,
            Some((
                initial_rounds,
                initial_tokens,
                after_approval.remaining_rounds,
                after_approval.remaining_tokens
            )),
            "the approved request debits the actual durable counters"
        );
        assert_eq!(after_approval.remaining_rounds == 0, case == "rounds");
        assert_eq!(after_approval.remaining_tokens == 0, case == "tokens");

        let (resumed, resumed_approvals, resumed_tools) = run_approved_budget_turn(
            pool.clone(),
            Arc::clone(&calls),
            &turn_id,
            5,
            "resume again",
            Arc::clone(&request_tokens),
            false,
        )
        .await?;
        assert_eq!(resumed.terminal, TurnTerminalReason::BudgetExhausted);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "resume must not call the provider"
        );
        assert_eq!(
            resumed_approvals, 0,
            "no unbudgeted tool call reaches approval"
        );
        assert_eq!(resumed_tools, 0, "no unbudgeted tool call executes");
        assert_eq!(
            stored(&pool, THREAD_ID, RESOURCE_ID, &turn_id).await?,
            Some((
                initial_rounds,
                initial_tokens,
                after_approval.remaining_rounds,
                after_approval.remaining_tokens
            )),
            "a reconstructed controller cannot replenish an exhausted durable budget"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "subprocess fixture for exhausted_budget_survives_process_restart_in_both_approval_modes"]
async fn run_budget_restart_process() -> Result<(), Box<dyn Error>> {
    use scarlett_runtime::turn::controller_turn::TurnTerminalReason;

    let Ok(database) = std::env::var("SCARLETT_BUDGET_RESTART_DB") else {
        return Ok(());
    };
    assert!(
        database.starts_with("turn_budget_")
            && database
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    );
    let admin = PgConnectOptions::from_str(&admin_url()?)?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(admin.database(&database))
        .await?;
    let mode = std::env::var("SCARLETT_BUDGET_RESTART_MODE")?;
    let stage = std::env::var("SCARLETT_BUDGET_RESTART_STAGE")?;
    let bypass = match mode.as_str() {
        "approval" => false,
        "bypass" => true,
        _ => return Err("unexpected approval mode".into()),
    };
    let first = match stage.as_str() {
        "spend" => true,
        "restart" => false,
        _ => return Err("unexpected subprocess stage".into()),
    };
    let before = stored(&pool, THREAD_ID, RESOURCE_ID, &mode)
        .await?
        .ok_or("missing budget")?;
    let calls = Arc::new(AtomicUsize::new(1));
    let sizes = Arc::new(Mutex::new(Vec::new()));
    let (completion, approvals, tools) = run_approved_budget_turn(
        pool.clone(),
        Arc::clone(&calls),
        &mode,
        5,
        "Continue",
        Arc::clone(&sizes),
        bypass,
    )
    .await?;
    assert_eq!(completion.terminal, TurnTerminalReason::BudgetExhausted);
    assert_eq!(calls.load(Ordering::SeqCst), if first { 2 } else { 1 });
    assert_eq!(tools, usize::from(first));
    assert_eq!(approvals, usize::from(first && !bypass));
    let after = stored(&pool, THREAD_ID, RESOURCE_ID, &mode)
        .await?
        .ok_or("missing final budget")?;
    if first {
        let sizes = sizes.lock().expect("captured request sizes");
        let [tokens] = sizes.as_slice() else {
            return Err("expected one inference request".into());
        };
        assert_eq!(before, (1, 100_000, 1, 100_000));
        assert_eq!(after, (1, 100_000, 0, 100_000 - i64::try_from(*tokens)?));
    } else {
        assert_eq!(before.2, 0);
        assert_eq!(after, before);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local SCARLETT_PG_TEST_URL"]
async fn exhausted_budget_survives_process_restart_in_both_approval_modes()
-> Result<(), Box<dyn Error>> {
    for mode in ["approval", "bypass"] {
        let pool = fresh_pool().await?;
        seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_controller_turn_budgets
             (thread_id, resource_id, logical_turn_id, initial_rounds, initial_tokens,
              remaining_rounds, remaining_tokens) VALUES ($1, $2, $3, 1, 100000, 1, 100000)",
        )
        .bind(THREAD_ID)
        .bind(RESOURCE_ID)
        .bind(mode)
        .execute(&pool)
        .await?;
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&pool)
            .await?;
        let mut after_spend = None;
        for stage in ["spend", "restart"] {
            let mut command = tokio::process::Command::new(std::env::current_exe()?);
            command
                .args([
                    "--exact",
                    "controller_turn_budget::run_budget_restart_process",
                    "--ignored",
                    "--nocapture",
                ])
                .env("SCARLETT_BUDGET_RESTART_DB", &database)
                .env("SCARLETT_BUDGET_RESTART_MODE", mode)
                .env("SCARLETT_BUDGET_RESTART_STAGE", stage)
                .kill_on_drop(true);
            let output =
                tokio::time::timeout(std::time::Duration::from_secs(5), command.output()).await??;
            assert!(
                output.status.success(),
                "{mode}/{stage} subprocess failed: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let counters = stored(&pool, THREAD_ID, RESOURCE_ID, mode)
                .await?
                .ok_or("missing persisted budget")?;
            assert_eq!(
                counters.2, 0,
                "{mode}/{stage}: subprocess did not exhaust the round"
            );
            if let Some(previous) = after_spend {
                assert_eq!(
                    counters, previous,
                    "{mode}: restart replenished or debited exhausted counters"
                );
            }
            after_spend = Some(counters);
        }
        pool.close().await;
        let admin = PgPool::connect(&admin_url()?).await?;
        sqlx::query(&format!("DROP DATABASE \"{database}\""))
            .execute(&admin)
            .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn reservation_debits_round_and_tokens_and_a_retry_is_charged_again()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;

    let first = reserve(&pool, "turn-1", budget(3, 1_000), 100).await?;
    assert_eq!(first, Some(budget(2, 900)));
    // An ambiguous reply is retried by the caller. Nothing deduplicates it, so
    // the possibly-sent request stays counted.
    let retried = reserve(&pool, "turn-1", budget(3, 1_000), 100).await?;
    assert_eq!(retried, Some(budget(1, 800)));
    // A restarted process presents a fresh allowance; storage ignores it.
    let resumed = reserve(&pool, "turn-1", budget(99, 99_999), 50).await?;
    assert_eq!(resumed, Some(budget(0, 750)));
    assert_eq!(
        stored(&pool, THREAD_ID, RESOURCE_ID, "turn-1").await?,
        Some((3, 1_000, 0, 750)),
        "the opening figures stay as first stored and only the remainder moves"
    );

    let exhausted = reserve(&pool, "turn-1", budget(99, 99_999), 1).await?;
    assert_eq!(exhausted, None, "rounds are spent even with tokens left");
    assert_eq!(
        stored(&pool, THREAD_ID, RESOURCE_ID, "turn-1").await?,
        Some((3, 1_000, 0, 750)),
        "a refused reservation debits nothing"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn token_exhaustion_debits_nothing_and_an_exact_fit_is_granted() -> Result<(), Box<dyn Error>>
{
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;

    assert_eq!(reserve(&pool, "turn-1", budget(5, 100), 101).await?, None);
    assert_eq!(
        stored(&pool, THREAD_ID, RESOURCE_ID, "turn-1").await?,
        Some((5, 100, 5, 100)),
        "an exhausted first request still opens the row, untouched"
    );
    assert_eq!(
        reserve(&pool, "turn-1", budget(5, 10_000), 101).await?,
        None,
        "a larger later allowance cannot revive an opened budget"
    );
    assert_eq!(
        reserve(&pool, "turn-1", budget(5, 100), 100).await?,
        Some(budget(4, 0))
    );
    assert_eq!(reserve(&pool, "turn-1", budget(5, 100), 1).await?, None);
    assert_eq!(
        reserve(&pool, "turn-1", budget(5, 100), 0).await?,
        Some(budget(3, 0)),
        "a request with no tokens still costs one round"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn budgets_belong_to_the_logical_turn_not_the_thread() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    seed_thread(&pool, "other-thread", RESOURCE_ID).await?;

    assert_eq!(
        reserve(&pool, "turn-a", budget(1, 10), 10).await?,
        Some(budget(0, 0))
    );
    assert_eq!(reserve(&pool, "turn-a", budget(1, 10), 1).await?, None);

    assert_eq!(
        reserve(&pool, "turn-b", budget(2, 50), 5).await?,
        Some(budget(1, 45)),
        "a spent turn must not cap another turn in the same thread"
    );
    let elsewhere = TurnScope {
        thread_id: "other-thread",
        resource_id: RESOURCE_ID,
    };
    assert_eq!(
        reserve_turn_request(&pool, elsewhere, "turn-a", budget(1, 10), 10, None).await?,
        Some(budget(0, 0)),
        "the same id in another thread is a different turn"
    );
    assert_eq!(stored_rows(&pool).await?, 3);
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scope_fence_refuses_missing_foreign_and_moved_threads() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;

    let foreign = TurnScope {
        thread_id: THREAD_ID,
        resource_id: "other-resource",
    };
    let refused = reserve_turn_request(&pool, foreign, "turn-1", budget(3, 100), 10, None).await;
    assert!(
        matches!(refused, Err(TurnBudgetError::ScopeNotFound { .. })),
        "a thread held by another resource must open nothing: {refused:?}"
    );
    let missing = TurnScope {
        thread_id: "missing-thread",
        resource_id: RESOURCE_ID,
    };
    let refused = reserve_turn_request(&pool, missing, "turn-1", budget(3, 100), 10, None).await;
    assert!(
        matches!(refused, Err(TurnBudgetError::ScopeNotFound { .. })),
        "an absent thread must open nothing: {refused:?}"
    );
    assert_eq!(stored_rows(&pool).await?, 0);

    assert_eq!(
        reserve(&pool, "turn-1", budget(3, 100), 10).await?,
        Some(budget(2, 90))
    );
    sqlx::query(r#"UPDATE public.scarlett_threads SET "resourceId" = 'moved' WHERE id = $1"#)
        .bind(THREAD_ID)
        .execute(&pool)
        .await?;
    let refused = reserve(&pool, "turn-1", budget(3, 100), 10).await;
    assert!(
        matches!(refused, Err(TurnBudgetError::ScopeNotFound { .. })),
        "a thread moved to another resource must stop being debitable: {refused:?}"
    );
    assert_eq!(
        stored(&pool, THREAD_ID, RESOURCE_ID, "turn-1").await?,
        Some((3, 100, 2, 90)),
        "the refused reservation left the stored budget alone"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn invalid_ids_and_negative_figures_are_refused_before_storage() -> Result<(), Box<dyn Error>>
{
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;

    let oversized = "t".repeat(MAX_LOGICAL_TURN_ID_BYTES + 1);
    for bad in ["", "has\0nul", oversized.as_str()] {
        let refused = reserve(&pool, bad, budget(3, 100), 10).await;
        assert!(
            matches!(refused, Err(TurnBudgetError::InvalidTurnId)),
            "id {bad:?} must be refused: {refused:?}"
        );
    }
    for (opening, request) in [
        (budget(-1, 100), 10),
        (budget(3, -1), 10),
        (budget(3, 100), -10),
    ] {
        let refused = reserve(&pool, "turn-1", opening, request).await;
        assert!(
            matches!(refused, Err(TurnBudgetError::NegativeAmount)),
            "a negative figure must be refused, never credited: {refused:?}"
        );
    }
    assert_eq!(stored_rows(&pool).await?, 0);

    let widest = "t".repeat(MAX_LOGICAL_TURN_ID_BYTES);
    assert_eq!(
        reserve(&pool, &widest, budget(3, 100), 10).await?,
        Some(budget(2, 90)),
        "the widest allowed id must be accepted"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn stale_run_fence_is_refused_before_anything_is_opened_or_debited()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    seed_fence(&pool, "run-1", 5, "owner-a").await?;

    let stale = RunWriteFence {
        run_id: "run-1",
        generation: 4,
        owner_id: "owner-a",
    };
    let rejected =
        reserve_turn_request(&pool, SCOPE, "turn-1", budget(3, 100), 10, Some(stale)).await;
    let Err(TurnBudgetError::Fence(WorkflowWriteFenceError::Conflict { operation, .. })) = rejected
    else {
        return Err(format!("expected a fence conflict, got {rejected:?}").into());
    };
    assert_eq!(operation, "reserveTurnRequest");
    assert_eq!(
        stored_rows(&pool).await?,
        0,
        "a rejected fence opens nothing"
    );

    let current = RunWriteFence {
        run_id: "run-1",
        generation: 5,
        owner_id: "owner-a",
    };
    assert_eq!(
        reserve_turn_request(&pool, SCOPE, "turn-1", budget(3, 100), 10, Some(current)).await?,
        Some(budget(2, 90))
    );

    sqlx::query(
        r#"UPDATE public.scarlett_memory_run_fences SET generation = 6 WHERE "runId" = $1"#,
    )
    .bind("run-1")
    .execute(&pool)
    .await?;
    let rejected =
        reserve_turn_request(&pool, SCOPE, "turn-1", budget(3, 100), 10, Some(current)).await;
    assert!(
        matches!(rejected, Err(TurnBudgetError::Fence(_))),
        "a superseded owner must not keep spending: {rejected:?}"
    );
    assert_eq!(
        stored(&pool, THREAD_ID, RESOURCE_ID, "turn-1").await?,
        Some((3, 100, 2, 90))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn concurrent_reservations_never_overspend_a_logical_turn() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;

    let mut tasks = Vec::new();
    for _ in 0..24 {
        let pool = pool.clone();
        tasks.push(tokio::spawn(async move {
            reserve_turn_request(&pool, SCOPE, "turn-race", budget(10, 1_000), 10, None).await
        }));
    }
    let mut granted = Vec::new();
    let mut refused = 0;
    for task in tasks {
        match task.await?? {
            Some(remaining) => {
                assert_eq!(
                    remaining.remaining_tokens,
                    900 + remaining.remaining_rounds * 10,
                    "each grant must see both counters debited together"
                );
                granted.push(remaining.remaining_rounds);
            }
            None => refused += 1,
        }
    }
    granted.sort_unstable();
    assert_eq!(
        granted,
        (0..10).collect::<Vec<i64>>(),
        "exactly ten rounds are granted, each remainder seen once"
    );
    assert_eq!(refused, 14);
    assert_eq!(
        stored(&pool, THREAD_ID, RESOURCE_ID, "turn-race").await?,
        Some((10, 1_000, 0, 900))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn deleting_a_thread_removes_its_budgets_and_schema_install_is_repeatable()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    tokio::try_join!(
        ensure_schema(&pool),
        ensure_schema(&pool),
        ensure_schema(&pool),
        ensure_schema(&pool)
    )?;

    assert_eq!(
        reserve(&pool, "turn-1", budget(3, 100), 10).await?,
        Some(budget(2, 90)),
        "a repeated install must keep the stored budgets usable"
    );
    sqlx::query("DELETE FROM public.scarlett_threads WHERE id = $1")
        .bind(THREAD_ID)
        .execute(&pool)
        .await?;
    assert_eq!(stored_rows(&pool).await?, 0);
    let refused = reserve(&pool, "turn-1", budget(3, 100), 10).await;
    assert!(
        matches!(refused, Err(TurnBudgetError::ScopeNotFound { .. })),
        "a deleted thread must not reopen a budget: {refused:?}"
    );
    Ok(())
}
