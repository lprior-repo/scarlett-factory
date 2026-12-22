//! Reproducible batch benchmark for the production pure admission transition.
//!
//! Each sample times exactly 64 calls to `scarlett_core::admission::admission` on a
//! deterministic, balanced mix of real `AdmissionGate` inputs. Input generation and
//! correctness accounting are outside the timed region. `--k` controls measured batches;
//! checked command-count arithmetic and a hard K limit reject overflow and runaway work.
//! Output is one JSON object. No allocation metrics are collected.
//!
//! Run: `cargo run --release -p scarlett-core --example kernel_trial -- --seed 123 --k 1000`

use scarlett_core::admission::{
    Actor, Admission, AdmissionGate, GateDecision, ItemGate, admission,
};
use serde_json::{Value, json};
use std::hint::black_box;
use std::io::{self, Write};
use std::time::Instant;

const BATCH_COMMANDS: usize = 64;
const DEFAULT_K: usize = 1_000;
const DEFAULT_WARMUP: usize = 32;
const MAX_K: usize = 100_000;
const MAX_WARMUP: usize = 10_000;
const DEFAULT_SEED: u64 = 0x4B45_524E_454C_5452;
const SEED_STEP: u64 = 0x9E37_79B9_7F4A_7C15;

const PLAIN_ITEM: ItemGate<'static> = ItemGate {
    factory_authored: false,
    autonomy_armed: false,
    pull_request_review_stage: None,
    reviews_pull_request: false,
    starts_in_auto_phase: false,
};
const ARMED_ITEM: ItemGate<'static> = ItemGate {
    autonomy_armed: true,
    ..PLAIN_ITEM
};
const AUTO_START_ITEM: ItemGate<'static> = ItemGate {
    starts_in_auto_phase: true,
    ..PLAIN_ITEM
};
const AUTHORED_ITEM: ItemGate<'static> = ItemGate {
    factory_authored: true,
    ..PLAIN_ITEM
};
const PR_REVIEW_ITEM: ItemGate<'static> = ItemGate {
    factory_authored: true,
    pull_request_review_stage: Some("review"),
    reviews_pull_request: true,
    ..PLAIN_ITEM
};
const PR_NOT_REVIEWING_ITEM: ItemGate<'static> = ItemGate {
    reviews_pull_request: false,
    ..PR_REVIEW_ITEM
};

#[derive(Clone, Copy)]
struct Scenario {
    name: &'static str,
    gate: AdmissionGate<'static>,
    expected: Admission,
}

#[derive(Clone, Copy)]
struct Command {
    scenario_id: usize,
    scenario: Scenario,
}

const fn scenario(
    name: &'static str,
    decision: GateDecision<'static>,
    actor: Actor<'static>,
    target_phase_kind: Option<&'static str>,
    item: Option<ItemGate<'static>>,
    expected: Admission,
) -> Scenario {
    Scenario {
        name,
        gate: AdmissionGate {
            decision,
            actor,
            target_phase_kind,
            item,
        },
        expected,
    }
}

const SCENARIOS: [Scenario; 19] = [
    scenario(
        "run_without_item",
        GateDecision::InvokeSkill { role: "qa" },
        Actor::Agent,
        None,
        None,
        Admission::NeedsApproval,
    ),
    scenario(
        "message_without_item",
        GateDecision::SendMessage,
        Actor::Agent,
        None,
        None,
        Admission::Execute,
    ),
    scenario(
        "other_without_item",
        GateDecision::Other,
        Actor::Other("github"),
        None,
        None,
        Admission::Execute,
    ),
    scenario(
        "run_plain_item",
        GateDecision::InvokeSkill { role: "qa" },
        Actor::Agent,
        None,
        Some(PLAIN_ITEM),
        Admission::NeedsApproval,
    ),
    scenario(
        "run_armed_item",
        GateDecision::InvokeSkill { role: "qa" },
        Actor::Agent,
        None,
        Some(ARMED_ITEM),
        Admission::Execute,
    ),
    scenario(
        "run_auto_start_item",
        GateDecision::InvokeSkill { role: "qa" },
        Actor::Agent,
        None,
        Some(AUTO_START_ITEM),
        Admission::Execute,
    ),
    scenario(
        "authored_review_run",
        GateDecision::InvokeSkill { role: "review" },
        Actor::Agent,
        None,
        Some(AUTHORED_ITEM),
        Admission::Execute,
    ),
    scenario(
        "non_authored_review_run",
        GateDecision::InvokeSkill { role: "review" },
        Actor::Agent,
        None,
        Some(PLAIN_ITEM),
        Admission::NeedsApproval,
    ),
    scenario(
        "external_working_without_item",
        GateDecision::Transition {
            board: "work",
            stage: "doing",
        },
        Actor::Other("github"),
        Some("working"),
        None,
        Admission::NeedsApproval,
    ),
    scenario(
        "external_resting_without_item",
        GateDecision::Transition {
            board: "work",
            stage: "done",
        },
        Actor::Other("github"),
        Some("resting"),
        None,
        Admission::Execute,
    ),
    scenario(
        "external_default_phase_without_item",
        GateDecision::Transition {
            board: "work",
            stage: "doing",
        },
        Actor::Other("github"),
        None,
        None,
        Admission::NeedsApproval,
    ),
    scenario(
        "external_working_armed_item",
        GateDecision::Transition {
            board: "work",
            stage: "doing",
        },
        Actor::Other("github"),
        Some("working"),
        Some(ARMED_ITEM),
        Admission::Execute,
    ),
    scenario(
        "external_working_auto_start_item",
        GateDecision::Transition {
            board: "work",
            stage: "doing",
        },
        Actor::Other("github"),
        Some("working"),
        Some(AUTO_START_ITEM),
        Admission::Execute,
    ),
    scenario(
        "authored_pr_review_transition",
        GateDecision::Transition {
            board: "work",
            stage: "review",
        },
        Actor::Other("github"),
        Some("working"),
        Some(PR_REVIEW_ITEM),
        Admission::Execute,
    ),
    scenario(
        "authored_wrong_review_stage",
        GateDecision::Transition {
            board: "work",
            stage: "doing",
        },
        Actor::Other("github"),
        Some("working"),
        Some(PR_REVIEW_ITEM),
        Admission::NeedsApproval,
    ),
    scenario(
        "authored_not_reviewing_pr",
        GateDecision::Transition {
            board: "work",
            stage: "review",
        },
        Actor::Other("github"),
        Some("working"),
        Some(PR_NOT_REVIEWING_ITEM),
        Admission::NeedsApproval,
    ),
    scenario(
        "absent_actor_transition",
        GateDecision::Transition {
            board: "work",
            stage: "doing",
        },
        Actor::Absent,
        Some("working"),
        None,
        Admission::Execute,
    ),
    scenario(
        "human_actor_transition",
        GateDecision::Transition {
            board: "work",
            stage: "doing",
        },
        Actor::Human,
        Some("working"),
        None,
        Admission::Execute,
    ),
    scenario(
        "agent_actor_transition",
        GateDecision::Transition {
            board: "work",
            stage: "doing",
        },
        Actor::Agent,
        Some("working"),
        None,
        Admission::Execute,
    ),
];

struct Args {
    seed: u64,
    k: usize,
    warmup: usize,
}

struct Counters {
    processed: u64,
    execute: u64,
    needs_approval: u64,
    mismatches: u64,
    by_scenario: [u64; SCENARIOS.len()],
}

impl Counters {
    fn new() -> Self {
        Self {
            processed: 0,
            execute: 0,
            needs_approval: 0,
            mismatches: 0,
            by_scenario: [0; SCENARIOS.len()],
        }
    }

    fn record(
        &mut self,
        commands: &[Command; BATCH_COMMANDS],
        results: &[Admission; BATCH_COMMANDS],
    ) {
        for (command, result) in commands.iter().zip(results) {
            self.processed += 1;
            self.by_scenario[command.scenario_id] += 1;
            match result {
                Admission::Execute => self.execute += 1,
                Admission::NeedsApproval => self.needs_approval += 1,
            }
            if *result != command.scenario.expected {
                self.mismatches += 1;
            }
        }
    }

    fn to_json(&self) -> Value {
        let scenarios: Vec<Value> = SCENARIOS
            .iter()
            .enumerate()
            .map(|(index, scenario)| {
                json!({
                    "name": scenario.name,
                    "expected": outcome_name(scenario.expected),
                    "commands": self.by_scenario[index],
                })
            })
            .collect();
        json!({
            "commands_processed": self.processed,
            "execute": self.execute,
            "needs_approval": self.needs_approval,
            "mismatches": self.mismatches,
            "passed": self.mismatches == 0,
            "scenario_coverage": scenarios,
        })
    }
}

fn outcome_name(outcome: Admission) -> &'static str {
    match outcome {
        Admission::Execute => "execute",
        Admission::NeedsApproval => "needs_approval",
    }
}

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(SEED_STEP);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() % upper as u64) as usize
    }
}

fn next_batch(rng: &mut Rng) -> [Command; BATCH_COMMANDS] {
    let mut ids = [0usize; BATCH_COMMANDS];
    for (index, id) in ids.iter_mut().enumerate() {
        *id = index % SCENARIOS.len();
    }
    for index in (1..BATCH_COMMANDS).rev() {
        let other = rng.range(index + 1);
        ids.swap(index, other);
    }

    let mut commands = [Command {
        scenario_id: 0,
        scenario: SCENARIOS[0],
    }; BATCH_COMMANDS];
    for (command, scenario_id) in commands.iter_mut().zip(ids) {
        *command = Command {
            scenario_id,
            scenario: SCENARIOS[scenario_id],
        };
    }
    commands
}

fn measure_batch(
    commands: &[Command; BATCH_COMMANDS],
) -> Result<(u64, [Admission; BATCH_COMMANDS]), Box<dyn std::error::Error>> {
    let mut results = [Admission::Execute; BATCH_COMMANDS];
    let started = Instant::now();
    for (command, result) in commands.iter().zip(results.iter_mut()) {
        *result = black_box(admission(black_box(&command.scenario.gate)));
    }
    let elapsed_ns = u64::try_from(started.elapsed().as_nanos())?;
    Ok((elapsed_ns, results))
}

fn percentile(sorted: &[u64], percent: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (sorted.len() * percent).div_ceil(100);
    sorted
        .get(rank.saturating_sub(1))
        .copied()
        .unwrap_or_default()
}

fn latency_stats(sorted: &[u64]) -> Value {
    let sum: u128 = sorted.iter().map(|&sample| u128::from(sample)).sum();
    let mean_ns = u64::try_from(sum / sorted.len() as u128).unwrap_or_default();
    json!({
        "unit": "nanoseconds",
        "samples": sorted.len(),
        "mean": mean_ns,
        "p50": percentile(sorted, 50),
        "p95": percentile(sorted, 95),
        "p99": percentile(sorted, 99),
    })
}

fn parse_u64(value: &str) -> Result<u64, Box<dyn std::error::Error>> {
    if let Some(hex) = value.strip_prefix("0x") {
        Ok(u64::from_str_radix(hex, 16)?)
    } else {
        Ok(value.parse()?)
    }
}

fn parse_usize(value: &str) -> Result<usize, Box<dyn std::error::Error>> {
    Ok(value.parse()?)
}

fn checked_command_count(batches: usize) -> Result<u64, Box<dyn std::error::Error>> {
    let commands = batches
        .checked_mul(BATCH_COMMANDS)
        .ok_or("batch count multiplied by batch size overflows usize")?;
    Ok(u64::try_from(commands)?)
}

fn validate_counters(
    counters: &Counters,
    expected_commands: u64,
    label: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if counters.mismatches != 0 {
        return Err(format!(
            "{label} admission correctness mismatches: {}",
            counters.mismatches
        )
        .into());
    }
    if counters.processed != expected_commands
        || counters.execute + counters.needs_approval != counters.processed
        || counters.by_scenario.iter().sum::<u64>() != counters.processed
    {
        return Err(
            format!("{label} admission correctness counters do not conserve commands").into(),
        );
    }
    Ok(())
}

fn parse_args() -> Result<Args, Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let mut parsed = Args {
        seed: DEFAULT_SEED,
        k: DEFAULT_K,
        warmup: DEFAULT_WARMUP,
    };
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Err(
                "usage: kernel_trial [--seed U64|0xHEX] [--k BATCHES] [--warmup BATCHES]".into(),
            );
        }
        let option = arg.to_string_lossy();
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {option}"))?;
        let value = value
            .to_str()
            .ok_or_else(|| format!("{option} value is not valid UTF-8"))?;
        match option.as_ref() {
            "--seed" => parsed.seed = parse_u64(value)?,
            "--k" => parsed.k = parse_usize(value)?,
            "--warmup" => parsed.warmup = parse_usize(value)?,
            _ => return Err(format!("unknown option: {option}").into()),
        }
    }
    if !(1..=MAX_K).contains(&parsed.k) {
        return Err(format!("--k must be between 1 and {MAX_K}").into());
    }
    if parsed.warmup > MAX_WARMUP {
        return Err(format!("--warmup must not exceed {MAX_WARMUP}").into());
    }
    checked_command_count(parsed.k)?;
    Ok(parsed)
}

fn run(args: Args) -> Result<Value, Box<dyn std::error::Error>> {
    let mut rng = Rng(args.seed);
    let mut warmup_counters = Counters::new();
    for _ in 0..args.warmup {
        let commands = next_batch(&mut rng);
        let (_, results) = measure_batch(&commands)?;
        warmup_counters.record(&commands, &results);
    }
    validate_counters(
        &warmup_counters,
        checked_command_count(args.warmup)?,
        "warmup",
    )?;

    let mut samples = Vec::with_capacity(args.k);
    let mut counters = Counters::new();
    for _ in 0..args.k {
        let commands = next_batch(&mut rng);
        let (elapsed_ns, results) = measure_batch(&commands)?;
        samples.push(elapsed_ns);
        counters.record(&commands, &results);
    }
    samples.sort_unstable();
    if counters.mismatches != 0 {
        return Err(format!("admission correctness mismatches: {}", counters.mismatches).into());
    }
    validate_counters(&counters, checked_command_count(args.k)?, "measured")?;

    Ok(json!({
        "trial": "kernel_trial",
        "version": 1,
        "kernel": "scarlett_core::admission::admission",
        "workload": "64 deterministic, shuffled AdmissionGate inputs per measured batch",
        "seed": args.seed,
        "seed_format": "u64",
        "batches": args.k,
        "batch_commands": BATCH_COMMANDS,
        "commands_per_batch_checked": true,
        "warmup_batches_dropped": args.warmup,
        "warmup_correctness": warmup_counters.to_json(),
        "latency": latency_stats(&samples),
        "correctness": counters.to_json(),
        "percentile_method": "nearest-rank on sorted batch wall-clock samples",
        "timer": "std::time::Instant monotonic elapsed nanoseconds around 64 admission calls; excludes input generation and counters",
        "controls": {
            "max_k": MAX_K,
            "max_warmup": MAX_WARMUP,
            "batch_commands": BATCH_COMMANDS,
            "overflow_behavior": "checked K * batch_commands, rejects zero and out-of-range K",
        },
        "scope": "pure admission decision only; excludes runtime, I/O and allocation accounting",
    }))
}

fn main() {
    if let Err(error) = execute() {
        eprintln!("kernel_trial: {error}");
        std::process::exit(2);
    }
}

fn execute() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args()?;
    let report = run(args)?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    serde_json::to_writer(&mut output, &report)?;
    output.write_all(b"\n")?;
    Ok(())
}
