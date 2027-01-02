use scarlett_flow::simulation::{Simulation, shrink_trace};
use serde::{Deserialize, Serialize};
use std::path::Path;

mod adapters;
mod oracle;
pub mod historical;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("expected 1 to 256 deliveries and a positive bounded provider price")]
    InvalidInput,
    #[error("cannot read or save replay evidence")]
    Io(#[from] std::io::Error),
    #[error("invalid replay evidence")]
    Json(#[from] serde_json::Error),
    #[error("invalid scheduler configuration: {0}")]
    Fleet(#[from] scarlett_core::fleet::FleetError),
    #[error("cannot load historical workload")]
    Storage(#[from] sqlx::Error),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    Duplicate,
    ExpiredLease,
    LostAcknowledgement,
    StaleParent,
    VerifierOutage,
    InterruptedWrite,
    SpentBudget,
    LostMachine,
    Clean,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    pub job: u16,
    pub advance_ms: u32,
    pub fault: Fault,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub seed: u64,
    pub price_microusd: u32,
    pub inputs: Vec<Delivery>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Decision {
    DuplicateBlocked,
    StaleClaim,
    LostWorker,
    StaleParent,
    Unverified,
    BudgetBlocked,
    NotCommitted,
    AwaitingReceipt,
    Reconciled,
    Published,
    AlreadyComplete,
    UnexpectedPlan,
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
struct Durable {
    sealed: bool,
    remote: Option<u16>,
    charges_microusd: u64,
    pushes: u16,
    result: Option<u16>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct Observation {
    decision: Decision,
    state: Durable,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct Divergence {
    index: usize,
    expected: Observation,
    actual: Observation,
    reproducer: Schedule,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    mode: &'static str,
    build: String,
    workflow_digest: String,
    schedule: Schedule,
    observations: Vec<Observation>,
    divergence: Option<Divergence>,
    pub claim_blocked: bool,
    live_evidence: &'static str,
}

const FAULTS: [Fault; 8] = [
    Fault::Duplicate, Fault::ExpiredLease, Fault::LostAcknowledgement, Fault::StaleParent,
    Fault::VerifierOutage, Fault::InterruptedWrite, Fault::SpentBudget, Fault::LostMachine,
];

pub fn seeded(seed: u64) -> Result<Schedule, Error> {
    let mut random = Simulation::new(seed);
    let mut inputs = Vec::with_capacity(48);
    let mut faults = FAULTS;
    for i in (1..faults.len()).rev() {
        let bound = u32::try_from(i + 1).map_err(|_| Error::InvalidInput)?;
        let pos = random.choose(bound).ok_or(Error::InvalidInput)?;
        faults.swap(i, usize::try_from(pos).map_err(|_| Error::InvalidInput)?);
    }
    for (i, fault) in faults.into_iter().enumerate() {
        let job = u16::try_from(i).map_err(|_| Error::InvalidInput)?;
        inputs.push(Delivery { job, advance_ms: random.choose(100).ok_or(Error::InvalidInput)?, fault });
    }
    for _ in 0..24 {
        let job = u16::try_from(random.choose(8).ok_or(Error::InvalidInput)?).map_err(|_| Error::InvalidInput)?;
        let index = usize::try_from(random.choose(8).ok_or(Error::InvalidInput)?).map_err(|_| Error::InvalidInput)?;
        let fault = *FAULTS.get(index).ok_or(Error::InvalidInput)?;
        inputs.push(Delivery { job, advance_ms: random.choose(200).ok_or(Error::InvalidInput)?, fault });
    }
    for job in 0..8 {
        for _ in 0..2 {
            inputs.push(Delivery { job, fault: Fault::Clean, advance_ms: 1000 });
        }
    }
    Ok(Schedule { seed, inputs, price_microusd: 1 + random.choose(1_000_000).ok_or(Error::InvalidInput)? })
}

type Mismatch = (usize, Observation, Observation);

fn execute(inputs: &[Delivery], price: u32, mut observe: impl FnMut(&Observation),
    mutate: fn(&mut Durable)) -> Option<Mismatch> {
    let mut adapter = adapters::World::default();
    let mut oracle = oracle::Model::default();
    for (index, delivery) in inputs.iter().enumerate() {
        let expected = oracle.predict(*delivery, price);
        let mut actual = adapter.deliver(*delivery, price);
        mutate(&mut actual.state);
        observe(&actual);
        if actual != expected {
            return Some((index, expected, actual));
        }
    }
    None
}

fn compare(schedule: Schedule, mode: &'static str, mutate: fn(&mut Durable)) -> Result<Report, Error> {
    let price = schedule.price_microusd;
    if !(1..=256).contains(&schedule.inputs.len()) || !(1..=1_000_000).contains(&price) {
        return Err(Error::InvalidInput);
    }
    let mut observations = Vec::with_capacity(schedule.inputs.len());
    let mismatch = execute(&schedule.inputs, price, |o| observations.push(Observation {
        decision: o.decision, state: o.state,
    }), mutate);
    let divergence = mismatch.map(|(index, expected, actual)| {
        let reduced = shrink_trace(&schedule.inputs[..=index], |inputs| {
            execute(inputs, price, |_| {}, mutate).is_some_and(|(_, left, right)| {
                left == expected && right == actual
            })
        });
        Divergence { index, expected, actual,
            reproducer: Schedule { seed: schedule.seed, price_microusd: price, inputs: reduced.trace } }
    });
    let workflow = concat!(include_str!("digital_twin/adapters.rs"), include_str!("digital_twin/oracle.rs"));
    let build = blake3::hash(concat!(include_str!("digital_twin.rs"),
        include_str!("../../scarlett-core/src/fleet/planner.rs"), include_str!("../../scarlett-core/src/guards.rs"),
        include_str!("../../scarlett-core/src/verification.rs"), include_str!("../../scarlett-core/src/fleet/model.rs"),
        include_str!("flow/store/decision_model.rs"), include_str!("run_start/checkout/lookup.rs")).as_bytes());
    Ok(Report { mode, build: format!("{}:{build}", env!("CARGO_PKG_VERSION")),
        workflow_digest: blake3::hash(workflow.as_bytes()).to_hex().to_string(),
        schedule, observations, claim_blocked: divergence.is_some(), divergence,
        live_evidence: "not_run" })
}

pub fn campaign(seed: u64) -> Result<Report, Error> {
    compare(seeded(seed)?, "simulation", |_| {})
}

pub fn replay(path: &Path) -> Result<Report, Error> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(262_145).read_to_end(&mut bytes)?;
    if bytes.len() > 262_144 { return Err(Error::InvalidInput); }
    #[derive(Deserialize)]
    struct Failure { reproducer: Schedule }
    #[derive(Deserialize)]
    struct Saved { schedule: Schedule, divergence: Option<Failure> }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Input { Full(Saved), Raw(Schedule) }
    let schedule = match serde_json::from_slice(&bytes)? {
        Input::Full(saved) => saved.divergence.map_or(saved.schedule, |failure| failure.reproducer),
        Input::Raw(schedule) => schedule,
    };
    compare(schedule, "replay", |_| {})
}

impl Report {
    pub fn save(&self, directory: &Path) -> Result<std::path::PathBuf, Error> {
        let bytes = serde_json::to_vec(self)?;
        let id = blake3::hash(&bytes);
        let path = directory.join(format!("twin-{}-{id}.json", self.schedule.seed));
        std::fs::create_dir_all(directory)?;
        let mut output = tempfile::NamedTempFile::new_in(directory)?;
        std::io::Write::write_all(&mut output, &bytes)?;
        output.as_file().sync_all()?;
        output.persist(&path).map_err(|error| Error::Io(error.error))?;
        std::fs::File::open(directory)?.sync_all()?;
        Ok(path)
    }
}

#[cfg(test)]
pub(crate) fn killed_publication_prediction() -> (u16, u64, Option<u16>, bool) {
    let mut model = oracle::Model::default();
    let mut adapter = adapters::World::default();
    let mut step = |fault| {
        let input = Delivery { job: 1, advance_ms: 1, fault };
        let expected = model.predict(input, 0);
        assert_eq!(expected, adapter.deliver(input, 0));
        expected.state
    };
    let pending = step(Fault::LostAcknowledgement);
    assert_eq!(pending.result, None);
    let recovered = step(Fault::Clean);
    (recovered.pushes, recovered.charges_microusd, recovered.result, pending.sealed)
}

#[cfg(test)]
mod tests;
