#[allow(dead_code)]
#[path = "../../scarlett-runtime/tests/pg/support/factory_schema.rs"]
mod factory_schema;

use assert_cmd::Command;
use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::pg::fleet::{
    PromotionOutcome, ReserveOutcome, ReserveRequest, TerminalOutcome, ensure_fleet_schema_in,
    intake_pause, promote, release, renew, reserve,
};
use std::error::Error;
use std::process::Output;

const SCOPE: &str = "fleet400-global";
const PAUSE_CONFIRM: &str = "PAUSE FLEET400 GLOBAL";
const RESUME_CONFIRM: &str = "RESUME FLEET400 GLOBAL";

type TestResult = Result<(), Box<dyn Error>>;

fn policy() -> Result<FleetPolicy, scarlett_core::fleet::FleetError> {
    FleetPolicy::new(8, 99, ResourceBudget::UNLIMITED)
}

fn fleet_control(args: &[&str]) -> Result<Output, Box<dyn Error>> {
    Ok(Command::new(env!("CARGO_BIN_EXE_dev"))
        .arg("fleet-control")
        .args(args)
        .output()?)
}

fn fleet_control_with_stdin(args: &[&str], input: &str) -> Result<Output, Box<dyn Error>> {
    Ok(Command::new(env!("CARGO_BIN_EXE_dev"))
        .arg("fleet-control")
        .args(args)
        .write_stdin(input)
        .output()?)
}

fn control_args<'a>(schema: &'a str, url: &'a str, action: &'a str) -> Vec<&'a str> {
    vec![
        "--schema",
        schema,
        "--database-url",
        url,
        action,
        "--scope",
        SCOPE,
    ]
}

fn output_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn control_cli_requires_explicit_operator_intent_and_persists_pause_resume_in_its_schema()
-> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetoperator").await?;
    let url = factory_schema::disposable_test_url()?;
    let result: TestResult = async {
        ensure_fleet_schema_in(&pool, &schema, policy()?).await?;

        let status_args = vec![
            "--schema",
            &schema,
            "--database-url",
            &url,
            "status",
            "--scope",
            SCOPE,
        ];
        let observed_at_ms: i64 = sqlx::query_scalar(
            "SELECT (date_part('epoch', clock_timestamp())*1000)::bigint",
        )
        .fetch_one(&pool)
        .await?;
        let census_input = format!(r#"{{"observation_id":"operator-census-1","observed_at_ms":{observed_at_ms},"workers":[{{"worker_id":"cli-worker","provider_run_id":"cli-run","work_id":"cli-work","owner_id":"cli-owner","repo_id":"cli-repo","role":"builder","model_tier":"auto","resources":{{"builds":0,"gpu_slots":0,"memory_bytes":0,"disk_bytes":0}}}}]}}"#);
        let census_args = vec![
            "--schema",
            &schema,
            "--database-url",
            &url,
            "reconcile",
            "--scope",
            SCOPE,
            "--observation-id",
            "operator-census-1",
            "--completeness",
            "complete",
            "--confirm",
            "RECONCILE FLEET400 GLOBAL operator-census-1 complete",
        ];
        let census = fleet_control_with_stdin(&census_args, &census_input)?;
        assert!(
            census.status.success(),
            "{}",
            String::from_utf8_lossy(&census.stderr)
        );
        assert!(output_text(&census).contains("workersSeen=1 accepted=true"));
        let observed = scarlett_runtime::pg::fleet::summary(
            &pool,
            &schema,
            chrono::Utc::now().timestamp_millis(),
            60_000,
        )
        .await?;
        assert!(observed.observation_complete);
        assert_eq!(observed.actual_running, 1);

        let stale_timestamp = observed_at_ms - 30_001;
        let stale_input = format!(r#"{{"observation_id":"operator-census-1","observed_at_ms":{stale_timestamp},"workers":[]}}"#);
        let stale = fleet_control_with_stdin(&census_args, &stale_input)?;
        assert!(!stale.status.success(), "stale snapshots cannot be stamped current");
        let unknown_field = format!(r#"{{"observation_id":"operator-census-1","observed_at_ms":{observed_at_ms},"workers":[],"futureField":true}}"#);
        let malformed = fleet_control_with_stdin(&census_args, &unknown_field)?;
        assert!(!malformed.status.success(), "unknown census fields must be rejected");
        let mismatched_id = format!(r#"{{"observation_id":"another-run","observed_at_ms":{observed_at_ms},"workers":[]}}"#);
        let mismatched = fleet_control_with_stdin(&census_args, &mismatched_id)?;
        assert!(!mismatched.status.success(), "stdin observation identity must match confirmation");
        let incomplete_args = vec![
            "--schema",
            &schema,
            "--database-url",
            &url,
            "reconcile",
            "--scope",
            SCOPE,
            "--observation-id",
            "operator-census-2",
            "--completeness",
            "incomplete",
            "--confirm",
            "RECONCILE FLEET400 GLOBAL operator-census-2 incomplete",
        ];
        let incomplete_observed_at: i64 = sqlx::query_scalar(
            "SELECT (date_part('epoch', clock_timestamp())*1000)::bigint",
        )
        .fetch_one(&pool)
        .await?;
        let incomplete_input = format!(r#"{{"observation_id":"operator-census-2","observed_at_ms":{incomplete_observed_at},"workers":[]}}"#);
        let incomplete = fleet_control_with_stdin(&incomplete_args, &incomplete_input)?;
        assert!(
            incomplete.status.success(),
            "{}",
            String::from_utf8_lossy(&incomplete.stderr)
        );
        let unknown = scarlett_runtime::pg::fleet::summary(
            &pool,
            &schema,
            chrono::Utc::now().timestamp_millis(),
            60_000,
        )
        .await?;
        assert!(!unknown.observation_complete);
        assert_eq!(unknown.actual_running, 0);
        assert_eq!(unknown.drift, 0);

        let wrong_confirmation = vec![
            "--schema",
            &schema,
            "--database-url",
            &url,
            "reconcile",
            "--scope",
            SCOPE,
            "--observation-id",
            "operator-census-3",
            "--completeness",
            "complete",
            "--confirm",
            "RECONCILE FLEET400 GLOBAL operator-census-3 incomplete",
        ];
        let rejected = fleet_control_with_stdin(&wrong_confirmation, r#"{"workers":[]}"#)?;
        assert!(!rejected.status.success(), "confirmation cannot misstate completeness");
        let oversized = fleet_control_with_stdin(&incomplete_args, &" ".repeat(1_048_577))?;
        assert!(!oversized.status.success(), "oversized provider census must be rejected");

        let baseline = fleet_control(&status_args)?;
        assert!(baseline.status.success(), "{}", String::from_utf8_lossy(&baseline.stderr));
        assert!(output_text(&baseline).contains("Fleet400 global status:"));
        assert!(output_text(&baseline).contains("intake=open"));

        let mut no_confirmation = control_args(&schema, &url, "pause");
        no_confirmation.extend(["--reason", "operator acceptance scenario"]);
        let rejected = fleet_control(&no_confirmation)?;
        assert!(!rejected.status.success(), "pause without confirmation must be rejected");

        let mut no_reason = control_args(&schema, &url, "pause");
        no_reason.extend(["--confirm", PAUSE_CONFIRM]);
        let rejected = fleet_control(&no_reason)?;
        assert!(!rejected.status.success(), "pause without an audited reason must be rejected");

        let no_scope = vec![
            "--schema",
            &schema,
            "--database-url",
            &url,
            "pause",
            "--reason",
            "operator acceptance scenario",
            "--confirm",
            PAUSE_CONFIRM,
        ];
        let rejected = fleet_control(&no_scope)?;
        assert!(!rejected.status.success(), "pause without an explicit scope must be rejected");

        let initial_policy = scarlett_runtime::pg::fleet::policy(&pool, &schema).await?;
        let initial_generation = initial_policy.generation.to_string();
        let confirmation = format!(
            "SET FLEET400 GLOBAL SOL_LOW_AUTO_RATIO 20 AT GENERATION {} FOR capacity trial",
            initial_policy.generation
        );
        let policy_change = vec![
            "--schema",
            &schema,
            "--database-url",
            &url,
            "set-policy",
            "--scope",
            "fleet400-global",
            "--expected-generation",
            &initial_generation,
            "--sol-low-auto-ratio",
            "20",
            "--reason",
            "capacity trial",
            "--confirm",
            &confirmation,
        ];
        let policy_updated = fleet_control(&policy_change)?;
        assert!(
            policy_updated.status.success(),
            "{}",
            String::from_utf8_lossy(&policy_updated.stderr)
        );
        let persisted_policy = scarlett_runtime::pg::fleet::policy(&pool, &schema).await?;
        assert_eq!(persisted_policy.generation, initial_policy.generation + 1);
        let policy_output = output_text(&policy_updated);
        assert!(policy_output.contains(&format!("generation={}", persisted_policy.generation)));
        assert!(policy_output.contains("solLowAutoRatio=20"));
        assert!(policy_output.contains(&format!("actor={}", persisted_policy.updated_by)));
        assert!(policy_output.contains(&format!("reason={}", persisted_policy.reason)));
        assert_eq!(persisted_policy.policy.sol_low_auto_ratio, 20);
        assert_eq!(persisted_policy.reason, "capacity trial");
        let stale_policy_result = fleet_control(&policy_change)?;
        assert!(!stale_policy_result.status.success(), "stale policy CAS must fail");
        let after_stale = scarlett_runtime::pg::fleet::policy(&pool, &schema).await?;
        assert_eq!(after_stale.generation, persisted_policy.generation);
        assert_eq!(after_stale.policy, persisted_policy.policy);
        assert_eq!(after_stale.reason, persisted_policy.reason);
        let unchanged = intake_pause(&pool, &schema).await?;
        assert!(!unchanged.paused, "rejected CLI requests must not change durable intake state");
        assert_eq!(unchanged.actor, None);
        assert_eq!(unchanged.reason, None);

        let mut pause = control_args(&schema, &url, "pause");
        pause.extend(["--reason", "operator acceptance scenario", "--confirm", PAUSE_CONFIRM]);
        let paused = fleet_control(&pause)?;
        assert!(
            paused.status.success(),
            "{}",
            String::from_utf8_lossy(&paused.stderr)
        );
        let paused_output = output_text(&paused);
        assert!(paused_output.contains("Fleet400 intake paused for global scope;"));
        let committed_pause = intake_pause(&pool, &schema).await?;
        assert!(paused_output.contains(&format!(
            "actor={}",
            committed_pause.actor.as_deref().ok_or("pause actor missing")?
        )));
        assert!(paused_output.contains(&format!(
            "reason={};",
            committed_pause.reason.as_deref().ok_or("pause reason missing")?
        )));
        assert!(paused_output.contains(&format!("updatedAtMs={}", committed_pause.updated_at_ms)));

        let pause_reread = fleet_control(&status_args)?;
        assert!(pause_reread.status.success(), "{}", String::from_utf8_lossy(&pause_reread.stderr));
        let pause_state = output_text(&pause_reread);
        assert!(pause_state.contains("Fleet400 global status:"));
        assert!(pause_state.contains("intake=paused"));
        assert!(pause_state.contains("pauseActor=uid:"));
        assert!(pause_state.contains("pauseReason=operator acceptance scenario"));

        let mut resume = control_args(&schema, &url, "resume");
        resume.extend(["--reason", "operator acceptance complete", "--confirm", RESUME_CONFIRM]);
        let resumed = fleet_control(&resume)?;
        assert!(
            resumed.status.success(),
            "{}",
            String::from_utf8_lossy(&resumed.stderr)
        );
        let resumed_output = output_text(&resumed);
        assert!(resumed_output.contains("Fleet400 intake resumed for global scope;"));
        let committed_resume = intake_pause(&pool, &schema).await?;
        assert!(resumed_output.contains(&format!(
            "actor={}",
            committed_resume.actor.as_deref().ok_or("resume actor missing")?
        )));
        assert!(resumed_output.contains(&format!(
            "reason={};",
            committed_resume.reason.as_deref().ok_or("resume reason missing")?
        )));
        assert!(resumed_output.contains(&format!("updatedAtMs={}", committed_resume.updated_at_ms)));

        let resume_reread = fleet_control(&status_args)?;
        assert!(resume_reread.status.success(), "{}", String::from_utf8_lossy(&resume_reread.stderr));
        let resume_state = output_text(&resume_reread);
        assert!(resume_state.contains("Fleet400 global status:"));
        assert!(resume_state.contains("intake=open"));
        assert!(resume_state.contains("pauseActor=uid:"));
        assert!(resume_state.contains("pauseReason=operator acceptance complete"));

        let durable = intake_pause(&pool, &schema).await?;
        assert!(!durable.paused);
        assert!(durable.actor.as_deref().is_some_and(|actor| actor.starts_with("uid:")));
        assert_eq!(durable.reason.as_deref(), Some("operator acceptance complete"));
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn control_cli_lists_and_settles_funding_tickets() -> TestResult {
    const START: &str = "00000000-0000-4000-8000-000000000001";
    const TICKET: &str = "00000000-0000-4000-8000-000000000002";
    let (pool, schema) = factory_schema::fresh_factory_pool("fundcli").await?;
    let url = factory_schema::disposable_test_url()?;
    let result: TestResult = async {
        let mut tx = pool.begin().await?;
        scarlett_runtime::pg::work_item_funding::ensure_schema_in(&mut tx).await?;
        tx.commit().await?;
        sqlx::raw_sql(&format!(
            "INSERT INTO factory_work_item_funding VALUES ('org', 'project', 'item', 100, 100, 0);
             INSERT INTO factory_work_item_funding_reservations (pending_start_id, org_id, factory_project_id,
                 work_item_id, work_item_generation, attempt_ordinal, lease_owner, claim_generation,
                 granted_microusd, remaining_microusd)
             VALUES ('{START}', 'org', 'project', 'item', 1, 1, 'owner', 1, 100, 40);
             INSERT INTO factory_work_item_funding_tickets (ticket_id, pending_start_id, org_id,
                 factory_project_id, work_item_id, work_item_generation, attempt_ordinal, lease_owner,
                 claim_generation, call_number, provider, model, scope, reserved_microusd, status, unknown_reason)
             VALUES ('{TICKET}', '{START}', 'org', 'project', 'item', 1, 1, 'owner', 1, 1, 'gateway',
                 'model', 'scope', 60, 'unknown', 'no usage');"
        ))
        .execute(&pool)
        .await?;

        let base = ["--schema", schema.as_str(), "--database-url", url.as_str()];
        let list = || fleet_control(&[&base[..], &["funding-unsettled"]].concat());
        let settle = |amount: &str, confirm: &str| {
            let command = ["funding-settle", "--ticket", TICKET, "--amount-microusd", amount,
                "--reason", "provider invoice", "--confirm", confirm];
            fleet_control(&[&base[..], &command].concat())
        };
        let confirm = |amount: &str| format!("SETTLE FUNDING TICKET {TICKET} AT {amount} MICROUSD");

        let listed = output_text(&list()?);
        assert!(listed.contains(&format!("ticket={TICKET} status=unknown reservedMicrousd=60")), "{listed}");
        assert!(listed.contains("reason=\"no usage\""), "{listed}");
        assert!(listed.contains("Unsettled provider calls: 1"), "{listed}");

        assert!(!settle("25", &confirm("24"))?.status.success(), "confirmation binds the amount");
        assert!(!settle("61", &confirm("61"))?.status.success(), "above the reservation");
        assert!(!settle("-1", &confirm("-1"))?.status.success(), "negative");
        let overrun = ["funding-settle", "--ticket", TICKET, "--amount-microusd", "60",
            "--true-amount-microusd", "61", "--reason", "invoice", "--confirm", &confirm("60")];
        let refused = fleet_control(&[&base[..], &overrun].concat())?;
        assert!(!refused.status.success(), "confirmation binds the true cost");
        let first = settle("25", &confirm("25"))?;
        assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
        assert!(output_text(&first).contains("settled: chargedMicrousd=25 releasedMicrousd=35 actor=uid:"));
        let repeated = settle("25", &confirm("25"))?;
        assert!(repeated.status.success());
        assert!(output_text(&repeated).contains("was already settled"));
        assert!(!settle("26", &confirm("26"))?.status.success(), "a different amount is refused");
        assert!(output_text(&list()?).contains("Unsettled provider calls: 0"));

        let ledger: (i64, i64) = sqlx::query_as(
            "SELECT reserved_microusd, spent_microusd FROM factory_work_item_funding",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(ledger, (75, 25));
        let audit: Vec<(i64, String)> = sqlx::query_as(
            "SELECT actual_microusd, reason FROM factory_work_item_funding_reconciliations \
             WHERE actor LIKE 'uid:%'",
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(audit, [(25, "provider invoice".to_owned())]);

        let second = "00000000-0000-4000-8000-000000000003";
        sqlx::raw_sql(&format!(
            "INSERT INTO factory_work_item_funding_tickets (ticket_id, pending_start_id, org_id,
                 factory_project_id, work_item_id, work_item_generation, attempt_ordinal, lease_owner,
                 claim_generation, call_number, provider, model, scope, reserved_microusd, status)
             VALUES ('{second}', '{START}', 'org', 'project', 'item', 1, 1, 'owner', 1, 2, 'gateway',
                 'model', 'scope', 20, 'unknown');
             UPDATE factory_work_item_funding_reservations SET remaining_microusd = remaining_microusd - 20;"
        ))
        .execute(&pool)
        .await?;
        let confirm = format!("SETTLE FUNDING TICKET {second} AT 20 MICROUSD OF TRUE COST 33");
        let overrun = ["funding-settle", "--ticket", second, "--amount-microusd", "20",
            "--true-amount-microusd", "33", "--reason", "invoice", "--confirm", &confirm];
        let settled = fleet_control(&[&base[..], &overrun].concat())?;
        assert!(settled.status.success(), "{}", String::from_utf8_lossy(&settled.stderr));
        let listed = output_text(&list()?);
        assert!(listed.contains(&format!("overrun ticket={second} chargedMicrousd=20 trueMicrousd=33")), "{listed}");
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}

fn turn<'a>(id: &'a str, work: &'a str) -> ReserveRequest<'a> {
    ReserveRequest {
        project_id: "fixture-project",
        reservation_id: id,
        work_id: work,
        owner_id: "owner",
        repo_id: "repo",
        role: "builder",
        provider: "ai-deals",
        model: "auto",
        effort: None,
        model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO,
        reserved_slots: 1,
        lease_ms: 30_000,
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn operator_releases_only_an_expired_turn_and_its_capacity_returns() -> TestResult {
    let (pool, schema) = factory_schema::fresh_factory_pool("fleetheldturn").await?;
    let url = factory_schema::disposable_test_url()?;
    let result: TestResult = async {
        ensure_fleet_schema_in(
            &pool,
            &schema,
            FleetPolicy::new(1, 99, ResourceBudget::UNLIMITED)?,
        )
        .await?;
        let base = ["--schema", schema.as_str(), "--database-url", url.as_str()];
        let held = || fleet_control(&[&base[..], &["held-turns"]].concat());
        let release_turn = |generation: &str, confirm: &str| {
            let command = [
                "release-turn", "--turn", "turn-1", "--generation", generation,
                "--reason", "provider shows no run", "--confirm", confirm,
            ];
            fleet_control(&[&base[..], &command].concat())
        };
        let confirm = "RELEASE FLEET TURN turn-1 GENERATION 1";

        let ReserveOutcome::Granted(first) = reserve(&pool, &schema, turn("turn-1", "work-1")).await?
        else {
            return Err("the first turn must be admitted".into());
        };
        let PromotionOutcome::Promoted(_) =
            promote(&pool, &schema, &first.fence, "worker-1", "run-1").await?
        else {
            return Err("the first turn must start".into());
        };

        assert!(output_text(&held()?).contains("lease expired: 0"));
        let live = release_turn("1", confirm)?;
        assert!(!live.status.success(), "a live lease must be refused");
        assert!(String::from_utf8_lossy(&live.stderr).contains("live lease"));
        assert!(renew(&pool, &schema, &first.fence, 30_000).await?, "a refusal must not end the turn");

        sqlx::query(&format!(
            "UPDATE {schema}.scarlett_fleet_reservations SET lease_expires_at_ms=1 WHERE reservation_id='turn-1'"
        ))
        .execute(&pool)
        .await?;
        assert!(
            !matches!(
                reserve(&pool, &schema, turn("turn-2", "work-2")).await?,
                ReserveOutcome::Granted(_)
            ),
            "an uncertain turn keeps its capacity until an operator releases it"
        );
        let listed = output_text(&held()?);
        assert!(listed.contains("turn=turn-1 generation=1 work=work-1"), "{listed}");
        assert!(listed.contains("lease expired: 1"), "{listed}");

        assert!(!release_turn("1", "RELEASE FLEET TURN turn-1 GENERATION 2")?.status.success());
        assert!(!release_turn("2", "RELEASE FLEET TURN turn-1 GENERATION 2")?.status.success());
        let released = release_turn("1", confirm)?;
        assert!(released.status.success(), "{}", String::from_utf8_lossy(&released.stderr));
        let audit: (String, String, String) = sqlx::query_as(&format!(
            "SELECT status, released_by, release_reason FROM {schema}.scarlett_fleet_reservations WHERE reservation_id='turn-1'"
        ))
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit.0, "cancelled");
        assert!(audit.1.starts_with("uid:"));
        assert_eq!(audit.2, "provider shows no run");
        assert!(!release_turn("1", confirm)?.status.success(), "a repeat must be refused");
        assert!(output_text(&held()?).contains("lease expired: 0"));

        let ReserveOutcome::Granted(second) = reserve(&pool, &schema, turn("turn-2", "work-2")).await?
        else {
            return Err("the released capacity must admit the waiting turn".into());
        };
        assert!(
            release(&pool, &schema, &first.fence, TerminalOutcome::Succeeded).await?.is_none(),
            "the old owner must not settle a released turn"
        );
        assert!(release(&pool, &schema, &second.fence, TerminalOutcome::Succeeded).await?.is_some());

        let ReserveOutcome::Granted(again) = reserve(&pool, &schema, turn("turn-1", "work-1")).await?
        else {
            return Err("released work must be admitted again".into());
        };
        assert_eq!(again.fence.generation, 2);
        let audit: Option<String> = sqlx::query_scalar(&format!(
            "SELECT released_by FROM {schema}.scarlett_fleet_reservations WHERE reservation_id='turn-1'"
        ))
        .fetch_one(&pool)
        .await?;
        assert_eq!(audit, None, "a new generation starts without the old release record");
        Ok(())
    }
    .await;

    let cleanup = factory_schema::drop_factory_schema(pool, &schema).await;
    result?;
    cleanup?;
    Ok(())
}
