use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::control::{Acknowledgement, Actor, ControlError, ControlOutcome, SteerError};
use super::pg_control::{coded_conflict, store_error};
use crate::flow::owner::{self, SignalKind, SignalMode, SignalOutcome, SignalRequest};
use crate::flow::steps::model::Model;
use crate::flow::steps::model::session::session_enabled;
use crate::flow::steps::{Job, StepKind as _};
use crate::flow::store::codec;
use crate::flow::store::types::StepKey;
use sha2::{Digest as _, Sha256};

#[derive(Clone, Copy)]
pub(super) struct LiveChannel {
    pub(super) worker: bool,
    pub(super) live_turn: bool,
    pub(super) steerable: bool,
}

pub(super) struct ModelTarget {
    pub(super) key: StepKey,
    pub(super) claim_no: i64,
    pub(super) node: String,
    pub(super) session: bool,
    pub(super) signalled: bool,
}

pub(super) async fn model_targets(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<Vec<ModelTarget>, ControlError> {
    let limit = i64::try_from(scarlett_flow::limits::MAX_RUNNING_STEPS)
        .map_err(|_| store_error("invalid model target bound"))?
        .saturating_add(1);
    let rows = sqlx::query_as::<_, (i32, i64, i32, i64, bool, Vec<u8>)>(
        "SELECT s.execution,s.firing,s.attempt,s.claim_no,s.signal IS NOT NULL,s.body
         FROM flow.step s
         JOIN flow.run r ON r.run_id=s.run_id AND r.shard=s.shard
         WHERE r.project_id=$1 AND r.run_id=$2 AND r.status='running'
           AND s.execution=r.execution AND s.state='running' AND s.queue='model'
           AND s.claimed_by IS NOT NULL AND s.claim_no>0
           AND s.claim_until>clock_timestamp()
         ORDER BY s.firing,s.attempt
         LIMIT $3",
    )
    .bind(project)
    .bind(run)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await
    .map_err(store_error)?;
    if rows.len() > scarlett_flow::limits::MAX_RUNNING_STEPS {
        return Err(store_error("too many live model targets"));
    }
    rows.into_iter()
        .map(|(execution, firing, attempt, claim_no, signalled, body)| {
            let job: Job = serde_json::from_str(&codec::unpack(&body).map_err(store_error)?)
                .map_err(store_error)?;
            if job.kind != Model::NAME {
                return Err(store_error("model queue contains a non-model job"));
            }
            let session = session_enabled(&job.config).map_err(store_error)?;
            Ok(ModelTarget {
                key: StepKey {
                    run_id: run,
                    execution,
                    firing,
                    attempt,
                },
                claim_no,
                node: job.node,
                session,
                signalled,
            })
        })
        .collect()
}

pub(super) async fn has_live_worker(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<bool, ControlError> {
    let worker = sqlx::query_scalar::<_, bool>(
        "SELECT COALESCE(h.lease_owner IS NOT NULL AND h.lease_until > clock_timestamp(), false)
         FROM flow.run r
         LEFT JOIN flow.shard h ON h.shard = r.shard AND h.engine_version = r.engine_version
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.status IN ('running','waiting-budget')",
    )
    .bind(project)
    .bind(run)
    .fetch_optional(&mut **tx)
    .await
    .map_err(store_error)?
    .unwrap_or(false);
    Ok(worker)
}

pub(super) async fn live_channel(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<LiveChannel, ControlError> {
    let worker = has_live_worker(tx, project, run).await?;
    let targets = model_targets(tx, project, run).await?;
    Ok(LiveChannel {
        worker,
        live_turn: targets.iter().any(|target| !target.signalled),
        steerable: targets
            .iter()
            .any(|target| !target.signalled && target.session),
    })
}

fn signal_stage(stage: Option<&str>) -> Result<Option<&str>, ControlError> {
    let Some(stage) = stage else {
        return Ok(None);
    };
    if stage.contains('@') {
        return Err(ControlError::Unsupported {
            detail: "Stage visits are not supported by the flow engine; use a live node name."
                .to_owned(),
            code: Some("engine_operation_unsupported"),
        });
    }
    if stage.is_empty()
        || stage.len() > 64
        || !stage.is_ascii()
        || stage.chars().any(char::is_control)
    {
        return Err(ControlError::Invalid {
            detail: "Stage must be a valid flow node name.".to_owned(),
        });
    }
    Ok(Some(stage))
}

fn field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn signal_identity(
    key: &StepKey,
    claim_no: i64,
    kind: SignalKind,
    mode: SignalMode,
    node: &str,
    text: Option<&str>,
) -> (Uuid, String) {
    let mut hasher = Sha256::new();
    field(&mut hasher, b"scarlett-signal-v1");
    field(&mut hasher, key.run_id.as_bytes());
    field(&mut hasher, &key.execution.to_be_bytes());
    field(&mut hasher, &key.firing.to_be_bytes());
    field(&mut hasher, &key.attempt.to_be_bytes());
    field(&mut hasher, &claim_no.to_be_bytes());
    field(&mut hasher, kind.as_str().as_bytes());
    field(&mut hasher, mode.as_str().as_bytes());
    field(&mut hasher, node.as_bytes());
    match text {
        Some(text) => {
            field(&mut hasher, b"some");
            field(&mut hasher, text.as_bytes());
        }
        None => field(&mut hasher, b"none"),
    }
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    (Uuid::from_bytes(bytes), format!("{digest:x}"))
}

fn ended(kind: SignalKind) -> ControlError {
    let code = if kind == SignalKind::Interrupt {
        "run_not_interruptible"
    } else {
        "run_not_steerable"
    };
    if kind == SignalKind::Steer {
        SteerError::Finished.conflict("Run is no longer running.")
    } else {
        coded_conflict("Run is no longer running.", code)
    }
}

fn stored_ack(
    outcome: Option<&str>,
    kind: SignalKind,
    node: &str,
) -> Result<Acknowledgement, ControlError> {
    match outcome {
        None => Ok(Acknowledgement {
            outcome: ControlOutcome::Pending,
            stage: None,
        }),
        Some("applied") | Some("duplicate") => Ok(Acknowledgement {
            outcome: ControlOutcome::Delivered,
            stage: Some(node.to_owned()),
        }),
        Some("stale") | Some("not_target") => Err(ControlError::RevisionConflict),
        Some("ended") => Err(ended(kind)),
        Some("unsupported") => {
            if kind == SignalKind::Steer {
                Err(coded_conflict(
                    "The selected agent stage uses a non-steerable backend.",
                    "agent_not_steerable",
                ))
            } else {
                Err(ControlError::Unsupported {
                    detail: "Interruption is not supported by this step.".to_owned(),
                    code: Some("engine_operation_unsupported"),
                })
            }
        }
        Some(other) => Err(store_error(format!("unknown signal outcome: {other}"))),
    }
}

async fn stored_outcome(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    command_id: Uuid,
) -> Result<Option<Option<String>>, ControlError> {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT outcome FROM flow.run_signal WHERE run_id=$1 AND command_id=$2",
    )
    .bind(run)
    .bind(command_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(store_error)
}

struct Candidate {
    command_id: Uuid,
    target: ModelTarget,
}

fn candidates(
    targets: Vec<ModelTarget>,
    stage: Option<&str>,
    kind: SignalKind,
    mode: SignalMode,
    text: Option<&str>,
) -> Result<Vec<Candidate>, ControlError> {
    if stage.is_some_and(|stage| targets.iter().all(|target| target.node != stage)) {
        return Err(SteerError::NoSuchStage.conflict("The selected stage is not live."));
    }
    if targets.is_empty() {
        return Err(if kind == SignalKind::Steer {
            SteerError::NoLiveAgent.conflict("Run has no live agent.")
        } else {
            SteerError::NoLiveTurn.conflict("Run has no live model turn.")
        });
    }
    Ok(targets
        .into_iter()
        .filter(|target| stage.is_none_or(|stage| target.node == stage))
        .map(|target| {
            let (command_id, _) =
                signal_identity(&target.key, target.claim_no, kind, mode, &target.node, text);
            Candidate { command_id, target }
        })
        .collect())
}

async fn find_stored(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    found: &[Candidate],
    kind: SignalKind,
) -> Result<Option<Acknowledgement>, ControlError> {
    if found.is_empty() {
        return Ok(None);
    }
    let ids: Vec<Uuid> = found.iter().map(|candidate| candidate.command_id).collect();
    let rows = sqlx::query_as::<_, (Uuid, Option<String>)>(
        "SELECT command_id,outcome FROM flow.run_signal
         WHERE run_id=$1 AND command_id = ANY($2)",
    )
    .bind(run)
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(store_error)?;
    if rows.is_empty() {
        return Ok(None);
    }
    if rows.len() > 1 {
        return Err(ambiguous(kind));
    }
    let (command_id, outcome) = rows
        .first()
        .ok_or_else(|| store_error("signal identity lookup returned no row"))?;
    let node = found
        .iter()
        .find(|candidate| candidate.command_id == *command_id)
        .map(|candidate| candidate.target.node.as_str())
        .ok_or_else(|| store_error("signal identity lookup mismatch"))?;
    stored_ack(outcome.as_deref(), kind, node).map(Some)
}

fn ambiguous(kind: SignalKind) -> ControlError {
    let detail = "Stage must identify exactly one live model turn.";
    if kind == SignalKind::Steer {
        SteerError::SeveralLiveAgents.conflict(detail)
    } else {
        coded_conflict(detail, "ambiguous_stage")
    }
}

fn select_target(
    candidates: Vec<Candidate>,
    kind: SignalKind,
) -> Result<ModelTarget, ControlError> {
    if candidates
        .iter()
        .all(|candidate| candidate.target.signalled)
    {
        return Err(SteerError::NoLiveTurn.conflict("Run has no live model turn."));
    }
    let mut matching = candidates.into_iter().filter(|candidate| {
        !candidate.target.signalled && (kind == SignalKind::Interrupt || candidate.target.session)
    });
    let Some(target) = matching.next().map(|candidate| candidate.target) else {
        return Err(coded_conflict(
            "The selected agent stage uses a non-steerable backend.",
            "agent_not_steerable",
        ));
    };
    if matching.next().is_some() {
        return Err(ambiguous(kind));
    }
    Ok(target)
}

pub(super) async fn record(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    kind: SignalKind,
    stage: Option<&str>,
    text: Option<String>,
    mode: SignalMode,
    actor: &Actor,
) -> Result<Acknowledgement, ControlError> {
    let stage = signal_stage(stage)?;
    let targets = model_targets(tx, project, run).await?;
    let found = candidates(targets, stage, kind, mode, text.as_deref())?;
    if let Some(ack) = find_stored(tx, run, &found, kind).await? {
        if found.len() > 1 {
            return Err(ambiguous(kind));
        }
        return Ok(ack);
    }
    let target = select_target(found, kind)?;
    let (command_id, dedupe_key) = signal_identity(
        &target.key,
        target.claim_no,
        kind,
        mode,
        &target.node,
        text.as_deref(),
    );
    let request = SignalRequest {
        command_id,
        key: target.key,
        claim_no: target.claim_no,
        kind,
        stage: Some(target.node.clone()),
        text,
        dedupe_key,
        mode,
    };
    match owner::request_signal_in(tx, project, &request, actor)
        .await
        .map_err(store_error)?
    {
        SignalOutcome::Accepted => Ok(Acknowledgement {
            outcome: ControlOutcome::Pending,
            stage: None,
        }),
        SignalOutcome::Duplicate { delivered: true } => Ok(Acknowledgement {
            outcome: ControlOutcome::Delivered,
            stage: request.stage,
        }),
        SignalOutcome::Duplicate { delivered: false } => {
            let outcome = stored_outcome(tx, run, command_id)
                .await?
                .ok_or_else(|| store_error("duplicate signal row missing"))?;
            stored_ack(
                outcome.as_deref(),
                kind,
                request.stage.as_deref().unwrap_or(""),
            )
        }
        SignalOutcome::Stale | SignalOutcome::NotTarget => Err(ControlError::RevisionConflict),
        SignalOutcome::Ended => Err(ended(kind)),
    }
}
