//! The `fleet-control` subcommand: operator control for Fleet400 intake.
use std::error::Error;
use std::ffi::OsString;
use std::io::Read;

use crate::pg::fleet::{
    HeldTurnRelease, ObservedWorker, ReconcileRequest, held_turns, intake_pause, policy, reconcile,
    release_held_turn, set_intake_paused, set_policy,
};
use crate::pg::work_item_funding::{overruns, reconcile_ticket, unsettled_tickets};
use clap::{Parser, Subcommand};
use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceCharge};
use sqlx::postgres::PgPoolOptions;

const SCOPE: &str = "fleet400-global";
const REASON_MAX_BYTES: usize = 1024;
const UNSETTLED_LIST_LIMIT: u16 = 1000;
const HELD_LIST_LIMIT: u16 = 1000;
const CENSUS_MAX_BYTES: usize = 1_048_576;

#[derive(Parser)]
#[command(
    name = "dev fleet-control",
    about = "Operator control for Fleet400 intake"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    #[arg(
        long,
        global = true,
        help = "PostgreSQL schema containing Fleet400 ledger state"
    )]
    schema: Option<String>,
    #[arg(long, global = true, env = "DATABASE_URL", hide_env_values = true)]
    database_url: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Pause Fleet400 intake")]
    Pause(ControlArgs),
    #[command(about = "Resume Fleet400 intake")]
    Resume(ControlArgs),
    #[command(about = "Read durable Fleet400 intake state")]
    Status(StatusArgs),
    #[command(about = "Compare-and-set the global Fleet400 policy")]
    SetPolicy(SetPolicyArgs),
    #[command(about = "Ingest a bounded provider census from stdin")]
    Reconcile(ReconcileArgs),
    #[command(
        about = "List provider calls whose charge is not settled, and settled ones that overran"
    )]
    FundingUnsettled,
    #[command(about = "Settle one provider call at an exact charge")]
    FundingSettle(FundingSettleArgs),
    #[command(about = "List turns that hold fleet capacity after their lease expired")]
    HeldTurns,
    #[command(about = "Release the fleet capacity of one turn whose lease expired")]
    ReleaseTurn(ReleaseTurnArgs),
}

#[derive(clap::Args)]
struct ReleaseTurnArgs {
    #[arg(long, help = "Turn id from held-turns")]
    turn: String,
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..), help = "Generation from held-turns")]
    generation: i64,
    #[arg(long, help = "Audited operator reason")]
    reason: String,
    #[arg(
        long,
        help = "Exact confirmation: RELEASE FLEET TURN <turn> GENERATION <generation>"
    )]
    confirm: String,
}

#[derive(clap::Args)]
struct FundingSettleArgs {
    #[arg(long, help = "Ticket id from funding-unsettled")]
    ticket: String,
    #[arg(long, value_parser = clap::value_parser!(i64).range(0..), help = "Exact charge in micro-USD")]
    amount_microusd: i64,
    #[arg(
        long,
        value_parser = clap::value_parser!(i64).range(0..),
        help = "Real cost above the reservation; requires the whole reservation as --amount-microusd"
    )]
    true_amount_microusd: Option<i64>,
    #[arg(long, help = "Audited operator reason")]
    reason: String,
    #[arg(
        long,
        help = "Exact confirmation: SETTLE FUNDING TICKET <ticket> AT <amount> MICROUSD, then OF TRUE COST <amount> if one is given"
    )]
    confirm: String,
}

#[derive(clap::Args, Clone, Debug)]
struct SetPolicyArgs {
    #[arg(long, value_parser = clap::builder::PossibleValuesParser::new([SCOPE]))]
    scope: String,
    #[arg(long)]
    expected_generation: i64,
    #[arg(long)]
    sol_low_auto_ratio: u16,
    #[arg(long, help = "Audited operator reason")]
    reason: String,
    #[arg(
        long,
        help = "Confirmation binds scope, ratio, expected generation and exact reason"
    )]
    confirm: String,
}

#[derive(clap::Args)]
struct ReconcileArgs {
    #[arg(long, value_parser = clap::builder::PossibleValuesParser::new([SCOPE]))]
    scope: String,
    #[arg(long)]
    observation_id: String,
    #[arg(long, value_enum)]
    completeness: CensusCompleteness,
    #[arg(
        long,
        help = "Exact confirmation: RECONCILE FLEET400 GLOBAL <observation-id> <complete|incomplete>"
    )]
    confirm: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CensusInput {
    observation_id: String,
    observed_at_ms: i64,
    workers: Vec<CensusWorkerInput>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CensusWorkerInput {
    worker_id: String,
    provider_run_id: Option<String>,
    work_id: Option<String>,
    owner_id: String,
    repo_id: String,
    role: String,
    model_tier: CensusModelTier,
    resources: CensusResourcesInput,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CensusResourcesInput {
    builds: u16,
    gpu_slots: u16,
    memory_bytes: u64,
    disk_bytes: u64,
}

impl From<CensusResourcesInput> for ResourceCharge {
    fn from(resources: CensusResourcesInput) -> Self {
        Self {
            builds: resources.builds,
            gpu_slots: resources.gpu_slots,
            memory_bytes: resources.memory_bytes,
            disk_bytes: resources.disk_bytes,
        }
    }
}

#[derive(clap::ValueEnum, Clone, Copy)]
enum CensusCompleteness {
    Complete,
    Incomplete,
}

impl CensusCompleteness {
    fn is_complete(self) -> bool {
        matches!(self, Self::Complete)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Incomplete => "incomplete",
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum CensusModelTier {
    Auto,
    SolLow,
}

#[derive(clap::Args)]
struct StatusArgs {
    #[arg(long, value_parser = clap::builder::PossibleValuesParser::new([SCOPE]))]
    scope: String,
}

#[derive(clap::Args)]
struct ControlArgs {
    #[arg(
        long,
        value_parser = clap::builder::PossibleValuesParser::new([SCOPE]),
        help = "Required explicit global scope"
    )]
    scope: String,
    #[arg(long, help = "Audited operator reason")]
    reason: String,
    #[arg(
        long,
        help = "Exact confirmation: PAUSE FLEET400 GLOBAL or RESUME FLEET400 GLOBAL"
    )]
    confirm: String,
}

/// Runs the subcommand with the arguments that follow its name.
pub async fn run(
    arguments: impl Iterator<Item = OsString>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    execute(Cli::parse_from(
        std::iter::once("dev fleet-control".into()).chain(arguments),
    ))
    .await
}

enum Operation {
    Pause(ControlArgs),
    Resume(ControlArgs),
    Status,
    SetPolicy(SetPolicyArgs),
    Reconcile(ReconcileArgs, CensusInput),
    FundingUnsettled,
    FundingSettle(FundingSettleArgs),
    HeldTurns,
    ReleaseTurn(ReleaseTurnArgs),
}

fn validate_reason(reason: &str) -> Result<(), &'static str> {
    if reason.trim().is_empty()
        || reason.len() > REASON_MAX_BYTES
        || reason.chars().any(char::is_control)
    {
        return Err("reason must be non-empty, control-free and at most 1024 bytes");
    }
    Ok(())
}

fn validate_release_turn(args: &ReleaseTurnArgs) -> Result<(), &'static str> {
    validate_reason(&args.reason)?;
    if args.confirm
        != format!(
            "RELEASE FLEET TURN {} GENERATION {}",
            args.turn, args.generation
        )
    {
        return Err("confirmation must match the turn and generation");
    }
    Ok(())
}

fn lease_time(epoch_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(epoch_ms)
        .map_or_else(|| epoch_ms.to_string(), |time| time.to_rfc3339())
}

fn validate_funding_settle(args: &FundingSettleArgs) -> Result<(), &'static str> {
    validate_reason(&args.reason)?;
    let mut confirmation = format!(
        "SETTLE FUNDING TICKET {} AT {} MICROUSD",
        args.ticket, args.amount_microusd
    );
    if let Some(cost) = args.true_amount_microusd {
        confirmation.push_str(&format!(" OF TRUE COST {cost}"));
    }
    if args.confirm != confirmation {
        return Err("confirmation must match the ticket and amounts");
    }
    Ok(())
}

fn validate_reconcile_args(args: &ReconcileArgs) -> Result<(), &'static str> {
    if args.scope != SCOPE {
        return Err("scope must be fleet400-global");
    }
    if args.observation_id.is_empty()
        || args.observation_id.len() > 512
        || !args
            .observation_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    {
        return Err("observation id must be a valid opaque identifier");
    }
    let completeness = args.completeness.label();
    let confirmation = format!(
        "RECONCILE FLEET400 GLOBAL {} {}",
        args.observation_id, completeness
    );
    if args.confirm != confirmation {
        return Err("confirmation must match scope, observation id and completeness");
    }
    Ok(())
}

fn parse_census(input: &[u8]) -> Result<CensusInput, Box<dyn Error + Send + Sync>> {
    if input.len() > CENSUS_MAX_BYTES {
        return Err("census input exceeds 1 MiB".into());
    }
    let parsed: CensusInput = serde_json::from_slice(input)?;
    if parsed.workers.len() > 400 {
        return Err("census contains more than 400 workers".into());
    }
    if parsed.observation_id.is_empty()
        || parsed.observation_id.len() > 512
        || !parsed
            .observation_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
        || parsed.observed_at_ms < 0
    {
        return Err("stdin census identity and timestamp must be valid".into());
    }
    for worker in &parsed.workers {
        if worker.worker_id.is_empty()
            || worker.worker_id.len() > 512
            || !worker
                .worker_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
        {
            return Err("worker id must be a valid opaque identifier".into());
        }
    }
    Ok(parsed)
}

fn workers_from_census(parsed: CensusInput) -> Vec<ObservedWorker> {
    parsed
        .workers
        .into_iter()
        .map(|worker| ObservedWorker {
            worker_id: worker.worker_id,
            provider_run_id: worker.provider_run_id,
            work_id: worker.work_id,
            owner_id: worker.owner_id,
            repo_id: worker.repo_id,
            role: worker.role,
            model_tier: match worker.model_tier {
                CensusModelTier::Auto => ModelTier::Auto,
                CensusModelTier::SolLow => ModelTier::SolLow,
            },
            resources: worker.resources.into(),
        })
        .collect()
}

fn read_census_stdin() -> Result<CensusInput, Box<dyn Error + Send + Sync>> {
    let mut input = Vec::new();
    std::io::stdin()
        .take((CENSUS_MAX_BYTES + 1) as u64)
        .read_to_end(&mut input)?;
    parse_census(&input)
}

fn validate_policy_args(args: &SetPolicyArgs) -> Result<(), &'static str> {
    if args.scope != SCOPE {
        return Err("scope must be fleet400-global");
    }
    if args.expected_generation < 0 {
        return Err("expected generation must be nonnegative");
    }
    if args.sol_low_auto_ratio != 20 && args.sol_low_auto_ratio != 99 {
        return Err("Auto:SolLow ratio must be 20 or 99");
    }
    validate_reason(&args.reason)?;
    let confirmation = format!(
        "SET FLEET400 GLOBAL SOL_LOW_AUTO_RATIO {} AT GENERATION {} FOR {}",
        args.sol_low_auto_ratio, args.expected_generation, args.reason
    );
    if args.confirm != confirmation {
        return Err(
            "confirmation must match scope, requested ratio, expected generation and reason",
        );
    }
    Ok(())
}

async fn execute(cli: Cli) -> Result<(), Box<dyn Error + Send + Sync>> {
    let operation = match cli.command {
        Command::Pause(args) => {
            validate(&args, "PAUSE FLEET400 GLOBAL")?;
            Operation::Pause(args)
        }
        Command::Resume(args) => {
            validate(&args, "RESUME FLEET400 GLOBAL")?;
            Operation::Resume(args)
        }
        Command::Status(args) => {
            if args.scope != SCOPE {
                return Err("scope must be fleet400-global".into());
            }
            Operation::Status
        }
        Command::SetPolicy(args) => {
            validate_policy_args(&args)?;
            Operation::SetPolicy(args)
        }
        Command::Reconcile(args) => {
            validate_reconcile_args(&args)?;
            let census = read_census_stdin()?;
            if census.observation_id != args.observation_id {
                return Err("stdin observation id must match --observation-id".into());
            }
            Operation::Reconcile(args, census)
        }
        Command::FundingUnsettled => Operation::FundingUnsettled,
        Command::FundingSettle(args) => {
            validate_funding_settle(&args)?;
            Operation::FundingSettle(args)
        }
        Command::HeldTurns => Operation::HeldTurns,
        Command::ReleaseTurn(args) => {
            validate_release_turn(&args)?;
            Operation::ReleaseTurn(args)
        }
    };
    let schema = cli.schema.ok_or("--schema is required")?;
    let database_url = cli
        .database_url
        .ok_or("--database-url or DATABASE_URL is required")?;
    validate_schema(&schema)?;
    let search_path = schema.clone();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        // The funding ledger resolves its tables through the search path.
        .after_connect(move |connection, _| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query("SELECT set_config('search_path', quote_ident($1), false)")
                    .bind(search_path)
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(crate::pg::native_database::connect_options(&database_url)?)
        .await?;
    let actor = format!("uid:{}", rustix::process::geteuid().as_raw());
    let state = match operation {
        Operation::Pause(args) => {
            set_intake_paused(&pool, &schema, true, &actor, Some(&args.reason)).await?
        }
        Operation::Resume(args) => {
            set_intake_paused(&pool, &schema, false, &actor, Some(&args.reason)).await?
        }
        Operation::SetPolicy(args) => {
            let current = policy(&pool, &schema).await?;
            let requested = FleetPolicy::new(
                current.policy.global_cap,
                args.sol_low_auto_ratio,
                current.policy.budgets,
            )?;
            let updated = set_policy(
                &pool,
                &schema,
                args.expected_generation,
                requested,
                &actor,
                &args.reason,
            )
            .await?;
            println!(
                "Fleet400 global policy updated; generation={} globalCap={} solLowAutoRatio={} actor={} reason={}",
                updated.generation,
                updated.policy.global_cap,
                updated.policy.sol_low_auto_ratio,
                updated.updated_by,
                updated.reason
            );
            pool.close().await;
            return Ok(());
        }
        Operation::Reconcile(args, census) => {
            let db_now_ms: i64 =
                sqlx::query_scalar("SELECT (date_part('epoch', clock_timestamp())*1000)::bigint")
                    .fetch_one(&pool)
                    .await?;
            if census.observed_at_ms < db_now_ms.saturating_sub(30_000)
                || census.observed_at_ms > db_now_ms
            {
                return Err(
                    "provider census timestamp must be fresh and no later than database time"
                        .into(),
                );
            }
            let observed_at_ms = census.observed_at_ms;
            let workers = workers_from_census(census);
            let result = reconcile(
                &pool,
                &schema,
                ReconcileRequest {
                    observation_id: &args.observation_id,
                    observed_at_ms,
                    complete: args.completeness.is_complete(),
                    workers: &workers,
                },
            )
            .await?;
            println!(
                "Fleet400 census {}: observationId={} complete={} workersSeen={} accepted={} stale={}",
                if result.accepted {
                    "accepted"
                } else {
                    "not accepted"
                },
                args.observation_id,
                args.completeness.is_complete(),
                result.workers_seen,
                result.accepted,
                result.stale
            );
            pool.close().await;
            return Ok(());
        }
        Operation::FundingUnsettled => {
            let tickets = unsettled_tickets(&pool, UNSETTLED_LIST_LIMIT).await?;
            for ticket in &tickets {
                println!(
                    "ticket={} status={} reservedMicrousd={} workItem={:?} project={:?} org={:?} call={} provider={:?} model={:?} leaseLive={} createdAt={} reason={:?}",
                    ticket.ticket_id,
                    ticket.status,
                    ticket.reserved_microusd,
                    ticket.work_item_id,
                    ticket.factory_project_id,
                    ticket.org_id,
                    ticket.call_number,
                    ticket.provider,
                    ticket.model,
                    ticket.lease_live,
                    ticket.created_at.to_rfc3339(),
                    ticket.unknown_reason.as_deref().unwrap_or("none")
                );
            }
            let overruns = overruns(&pool, UNSETTLED_LIST_LIMIT).await?;
            for overrun in &overruns {
                println!(
                    "overrun ticket={} chargedMicrousd={} trueMicrousd={} workItem={:?} project={:?} org={:?} actor={:?} settledAt={} reason={:?}",
                    overrun.ticket_id,
                    overrun.charged_microusd,
                    overrun.true_microusd,
                    overrun.work_item_id,
                    overrun.factory_project_id,
                    overrun.org_id,
                    overrun.actor,
                    overrun.created_at.to_rfc3339(),
                    overrun.reason
                );
            }
            println!(
                "Settled calls that cost more than was charged: {}",
                overruns.len()
            );
            println!(
                "Unsettled provider calls: {}{}",
                tickets.len(),
                if tickets.len() == usize::from(UNSETTLED_LIST_LIMIT) {
                    " (limit reached; settle these to see more)"
                } else {
                    ""
                }
            );
            pool.close().await;
            return Ok(());
        }
        Operation::FundingSettle(args) => {
            let result = reconcile_ticket(
                &pool,
                &args.ticket,
                args.amount_microusd,
                args.true_amount_microusd,
                &actor,
                &args.reason,
            )
            .await?;
            println!(
                "Funding ticket {} {}: chargedMicrousd={} releasedMicrousd={} actor={}",
                args.ticket,
                if result.already_settled {
                    "was already settled"
                } else {
                    "settled"
                },
                result.settlement.actual_microusd,
                result.settlement.refunded_microusd,
                actor
            );
            pool.close().await;
            return Ok(());
        }
        Operation::HeldTurns => {
            let turns = held_turns(&pool, &schema, HELD_LIST_LIMIT).await?;
            for turn in &turns {
                println!(
                    "turn={} generation={} work={} repo={} owner={} provider={:?} model={:?} leaseExpiredAt={}",
                    turn.fence.reservation_id,
                    turn.fence.generation,
                    turn.fence.work_id,
                    turn.fence.repo_id,
                    turn.fence.owner_id,
                    turn.provider,
                    turn.model,
                    lease_time(turn.lease_expires_at_ms)
                );
            }
            println!(
                "Turns holding capacity after their lease expired: {}{}",
                turns.len(),
                if turns.len() == usize::from(HELD_LIST_LIMIT) {
                    " (limit reached; release these to see more)"
                } else {
                    ""
                }
            );
            pool.close().await;
            return Ok(());
        }
        Operation::ReleaseTurn(args) => {
            let release = release_held_turn(
                &pool,
                &schema,
                &args.turn,
                args.generation,
                &actor,
                &args.reason,
            )
            .await?;
            pool.close().await;
            return match release {
                HeldTurnRelease::Released(receipt) => {
                    println!(
                        "Fleet turn {} generation {} released: provider={:?} model={:?} actor={} reason={}",
                        receipt.fence.reservation_id,
                        receipt.fence.generation,
                        receipt.provider,
                        receipt.model,
                        actor,
                        args.reason
                    );
                    Ok(())
                }
                HeldTurnRelease::LeaseLive {
                    lease_expires_at_ms,
                } => Err(format!(
                    "turn {} still has a live lease until {}; stop the run first",
                    args.turn,
                    lease_time(lease_expires_at_ms)
                )
                .into()),
                HeldTurnRelease::NotHeld => Err(format!(
                    "turn {} generation {} holds no fleet capacity",
                    args.turn, args.generation
                )
                .into()),
            };
        }
        Operation::Status => {
            let state = intake_pause(&pool, &schema).await?;
            let current = policy(&pool, &schema).await?;
            println!(
                "Fleet400 global status: generation={} globalCap={} solLowAutoRatio={} policyActor={} policyReason={} intake={} pauseActor={} pauseReason={} updatedAtMs={}",
                current.generation,
                current.policy.global_cap,
                current.policy.sol_low_auto_ratio,
                current.updated_by,
                current.reason,
                if state.paused { "paused" } else { "open" },
                state.actor.as_deref().unwrap_or("none"),
                state.reason.as_deref().unwrap_or("none"),
                state.updated_at_ms
            );
            pool.close().await;
            return Ok(());
        }
    };
    println!(
        "Fleet400 intake {} for global scope; actor={}; reason={}; updatedAtMs={}",
        if state.paused { "paused" } else { "resumed" },
        state.actor.as_deref().unwrap_or("none"),
        state.reason.as_deref().unwrap_or("none"),
        state.updated_at_ms
    );
    pool.close().await;
    Ok(())
}

fn validate(args: &ControlArgs, confirmation: &str) -> Result<(), &'static str> {
    if args.scope != SCOPE {
        return Err("scope must be fleet400-global");
    }
    validate_reason(&args.reason)?;
    if args.confirm != confirmation {
        return Err("confirmation does not match the requested action and scope");
    }
    Ok(())
}

fn validate_schema(schema: &str) -> Result<(), &'static str> {
    crate::fleet_schema::is_valid_schema_identifier(schema)
        .then_some(())
        .ok_or("schema must be a PostgreSQL identifier")
}

#[cfg(test)]
mod tests {
    use super::{
        CENSUS_MAX_BYTES, CensusCompleteness, ControlArgs, ReconcileArgs, ReleaseTurnArgs,
        SetPolicyArgs, parse_census, validate, validate_policy_args, validate_reconcile_args,
        validate_release_turn, validate_schema,
    };

    fn args(scope: &str, reason: &str, confirm: &str) -> ControlArgs {
        ControlArgs {
            scope: scope.to_owned(),
            reason: reason.to_owned(),
            confirm: confirm.to_owned(),
        }
    }

    #[test]
    fn accepts_only_explicit_scope_reason_and_matching_confirmation() {
        assert!(
            validate(
                &args(
                    "fleet400-global",
                    "incident response",
                    "PAUSE FLEET400 GLOBAL"
                ),
                "PAUSE FLEET400 GLOBAL"
            )
            .is_ok()
        );
        assert!(
            validate(
                &args("project-1", "incident response", "PAUSE FLEET400 GLOBAL"),
                "PAUSE FLEET400 GLOBAL"
            )
            .is_err()
        );
        assert!(
            validate(
                &args("fleet400-global", " ", "PAUSE FLEET400 GLOBAL"),
                "PAUSE FLEET400 GLOBAL"
            )
            .is_err()
        );
        assert!(
            validate(
                &args(
                    "fleet400-global",
                    "incident response",
                    "RESUME FLEET400 GLOBAL"
                ),
                "PAUSE FLEET400 GLOBAL"
            )
            .is_err()
        );
    }

    #[test]
    fn policy_change_confirmation_binds_ratio_and_generation() {
        let args = SetPolicyArgs {
            scope: "fleet400-global".to_owned(),
            expected_generation: 4,
            sol_low_auto_ratio: 20,
            reason: "capacity trial".to_owned(),
            confirm: "SET FLEET400 GLOBAL SOL_LOW_AUTO_RATIO 20 AT GENERATION 4 FOR capacity trial"
                .to_owned(),
        };
        assert!(validate_policy_args(&args).is_ok());
        let standard_ratio = SetPolicyArgs {
            expected_generation: 5,
            sol_low_auto_ratio: 99,
            confirm: "SET FLEET400 GLOBAL SOL_LOW_AUTO_RATIO 99 AT GENERATION 5 FOR capacity trial"
                .to_owned(),
            ..args.clone()
        };
        assert!(validate_policy_args(&standard_ratio).is_ok());
        let stale = SetPolicyArgs {
            scope: args.scope.clone(),
            expected_generation: args.expected_generation,
            sol_low_auto_ratio: args.sol_low_auto_ratio,
            reason: args.reason.clone(),
            confirm: "SET FLEET400 GLOBAL SOL_LOW_AUTO_RATIO 20 AT GENERATION 3 FOR capacity trial"
                .to_owned(),
        };
        assert!(validate_policy_args(&stale).is_err());
        let wrong_reason = SetPolicyArgs {
            reason: "emergency change".to_owned(),
            ..args
        };
        assert!(validate_policy_args(&wrong_reason).is_err());
        let missing_reason = SetPolicyArgs {
            reason: " ".to_owned(),
            ..stale
        };
        assert!(validate_policy_args(&missing_reason).is_err());
        let controlled_reason = SetPolicyArgs {
            reason: "capacity\ntrial".to_owned(),
            ..missing_reason
        };
        assert!(validate_policy_args(&controlled_reason).is_err());
    }

    #[test]
    fn turn_release_confirmation_binds_turn_and_generation() {
        let args = |generation, reason: &str| ReleaseTurnArgs {
            turn: "turn-1".to_owned(),
            generation,
            reason: reason.to_owned(),
            confirm: "RELEASE FLEET TURN turn-1 GENERATION 2".to_owned(),
        };
        assert!(validate_release_turn(&args(2, "provider shows no run")).is_ok());
        assert!(validate_release_turn(&args(3, "provider shows no run")).is_err());
        assert!(validate_release_turn(&args(2, " ")).is_err());
    }

    #[test]
    fn census_confirmation_binds_observation_and_explicit_completeness() {
        let args = ReconcileArgs {
            scope: "fleet400-global".to_owned(),
            observation_id: "census-1".to_owned(),
            completeness: CensusCompleteness::Complete,
            confirm: "RECONCILE FLEET400 GLOBAL census-1 complete".to_owned(),
        };
        assert!(validate_reconcile_args(&args).is_ok());
        let mismatch = ReconcileArgs {
            completeness: CensusCompleteness::Incomplete,
            ..args
        };
        assert!(validate_reconcile_args(&mismatch).is_err());
    }

    #[test]
    fn census_parser_rejects_unknown_malformed_and_oversized_input() {
        let unknown =
            br#"{"observation_id":"census-1","observed_at_ms":42,"workers":[],"complete":true}"#;
        assert!(parse_census(unknown).is_err());
        let unknown_worker = br#"{"observation_id":"census-1","observed_at_ms":42,"workers":[{"worker_id":"w","owner_id":"o","repo_id":"r","role":"builder","model_tier":"auto","resources":{"builds":0,"gpu_slots":0,"memory_bytes":0,"disk_bytes":0},"running":true}]}"#;
        assert!(parse_census(unknown_worker).is_err());
        let too_many = format!(
            "{{\"observation_id\":\"census-1\",\"observed_at_ms\":42,\"workers\":[{}]}}",
            vec!["null"; 401].join(",")
        );
        assert!(parse_census(too_many.as_bytes()).is_err());
        assert!(parse_census(b"{not-json").is_err());
        assert!(parse_census(&vec![b' '; CENSUS_MAX_BYTES + 1]).is_err());
    }

    #[test]
    fn schema_is_one_safe_postgres_identifier() {
        assert!(validate_schema("fleet_test_42").is_ok());
        assert!(validate_schema("").is_err());
        assert!(validate_schema("public; DROP SCHEMA public").is_err());
        assert!(validate_schema(&"x".repeat(64)).is_err());
    }
}
