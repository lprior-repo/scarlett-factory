//! The run-audit bookkeeping of `session/run-audit.js`: run starts, run ends
//! and the usage each end records (held until the audit log accepts it, shared
//! across the runs one turn served), takeover of runs that died with their
//! worker, heartbeats, and the session's own end events.
//!
//! Synchronous port: each operation completes before it returns. The original
//! queues operations per session; here the queue is the call order, and the
//! one deviation (a turn's `lastTurn` is read when the queued end runs, not
//! when the end event fires) is recorded in rust/MAP.md.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::run_audit::{RunUsage, end_is_recorded, run_usage, usage_counts};
use crate::run_ledger::{
    AuditSink, Clock, OPEN_RUNS_SETTING, OpenRunLedger, Run, STALE_MS, ThreadPort, parse_legacy,
};

const LIFECYCLE_FAILED: &str = "[Factory run audit] Unable to record run lifecycle.";

/// A session event the audit observes.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    UsageUpdate(Value),
    AgentEnd { reason: Option<String> },
    Other,
}

/// A `console.warn` the original would have written.
#[derive(Debug, Clone, PartialEq)]
pub struct Warning {
    pub message: String,
    pub cause: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Turn {
    steps: Vec<Vec<(String, f64)>>,
    claimed: bool,
}

/// The fields of a run that never reach an audit entry's metadata.
const ROUTING_FIELDS: [&str; 6] = [
    "orgId",
    "factoryProjectId",
    "workItemId",
    "workItemName",
    "ownerId",
    "heartbeatAt",
];

/// `runAuditInput` plus the actor and action fields of one audit entry.
fn audit_entry(
    run: &Run,
    actor: (&str, &str),
    action: &str,
    ended: Option<(&str, Value)>,
) -> Value {
    let mut metadata = run.0.clone();
    for field in ROUTING_FIELDS {
        metadata.remove(field);
    }
    if let Some((reason, usage)) = ended {
        metadata.insert("reason".to_owned(), reason.into());
        metadata.insert("usage".to_owned(), usage);
    }
    let name = run.text("workItemName");
    let mut target = json!({"type": "work_item", "id": run.text("workItemId")});
    if !name.is_empty() {
        target["name"] = name.into();
    }
    json!({
        "orgId": run.text("orgId"),
        "factoryProjectId": run.text("factoryProjectId"),
        "idempotencyKey": run.kickoff_id(),
        "targets": [target],
        "metadata": metadata,
        "actorId": actor.0,
        "actorType": actor.1,
        "action": action,
    })
}

fn unreported() -> Value {
    RunUsage::Unreported.to_json()
}

pub struct RunAudit {
    ledger: Box<dyn OpenRunLedger>,
    audit: Box<dyn AuditSink>,
    thread: Box<dyn ThreadPort>,
    clock: Box<dyn Clock>,
    current: Vec<Vec<(String, f64)>>,
    last_turn: Option<Turn>,
    held: BTreeMap<String, Value>,
    warnings: Vec<Warning>,
}

impl RunAudit {
    pub fn new(
        ledger: Box<dyn OpenRunLedger>,
        audit: Box<dyn AuditSink>,
        thread: Box<dyn ThreadPort>,
        clock: Box<dyn Clock>,
    ) -> Self {
        Self {
            ledger,
            audit,
            thread,
            clock,
            current: Vec::new(),
            last_turn: None,
            held: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }

    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    fn warn(&mut self, message: &str, cause: Option<String>) {
        self.warnings.push(Warning {
            message: message.to_owned(),
            cause,
        });
    }

    /// The queued write of the original: a failure is warned, not raised.
    fn guarded(&mut self, op: impl FnOnce(&mut Self) -> Result<(), String>) {
        if let Err(error) = op(self) {
            self.warn(LIFECYCLE_FAILED, Some(error));
        }
    }

    /// `recordSessionRunStart`: open the row, audit the start, then record any
    /// end the session already observed for this run. `observed_end` is read
    /// after those writes, as the original's `observedEnd()` is.
    pub fn record_run_start(
        &mut self,
        run: Run,
        actor_type: &str,
        observed_end: impl FnOnce() -> Option<String>,
    ) {
        let now = self.clock.now();
        let kickoff = run.kickoff_id().to_owned();
        self.guarded(|s| {
            let mut row = serde_json::Map::new();
            row.insert("startedAt".to_owned(), now.into());
            row.extend(run.0.clone());
            s.ledger.open(&Run(row))?;
            let entry = audit_entry(
                &run,
                (run.text("startedBy"), actor_type),
                "factory.run.started",
                None,
            );
            s.audit.record(&entry)?;
            let observed = observed_end();
            s.record_run_ends(observed.as_deref(), Some(&kickoff))
        });
    }

    /// `recordRunEnds`: end the thread's open runs (all of them, or one) and
    /// audit each with the usage of the turn they share.
    fn record_run_ends(
        &mut self,
        reason: Option<&str>,
        kickoff: Option<&str>,
    ) -> Result<(), String> {
        let Some(reason) = reason.filter(|r| !r.is_empty() && end_is_recorded(r)) else {
            return Ok(());
        };
        let Some(thread) = self.thread.thread_id() else {
            return Ok(());
        };
        let runs = self.ledger_runs_on(&thread)?;
        if runs.is_empty() {
            return Ok(());
        }
        let ending: Vec<Run> = runs
            .into_iter()
            .filter(|r| kickoff.is_none_or(|k| r.kickoff_id() == k))
            .collect();
        self.hold_ended_elsewhere(&ending)?;
        let billing: Vec<String> = ending
            .iter()
            .map(|r| r.kickoff_id().to_owned())
            .filter(|k| !self.held.contains_key(k))
            .collect();
        self.bill_turn(&billing);
        self.end_and_audit(&ending, reason)
    }

    /// A run whose row already ended elsewhere is held as unreported.
    fn hold_ended_elsewhere(&mut self, ending: &[Run]) -> Result<(), String> {
        for run in ending {
            let key = run.kickoff_id();
            if self.held.contains_key(key) {
                continue;
            }
            if self.ledger.get(key)?.is_some_and(|row| row.end.is_some()) {
                self.held.insert(key.to_owned(), unreported());
            }
        }
        Ok(())
    }

    /// Record the turn's usage on each billable run, claiming the turn once.
    fn bill_turn(&mut self, billing: &[String]) {
        let steps = match self.last_turn.as_mut() {
            Some(turn) if !turn.claimed => {
                if !billing.is_empty() {
                    turn.claimed = true;
                }
                turn.steps.clone()
            }
            _ => Vec::new(),
        };
        let turn_usage = run_usage(&steps);
        for kickoff in billing {
            let shared: Vec<&String> = billing.iter().filter(|other| *other != kickoff).collect();
            let mut record = turn_usage.to_json();
            if matches!(turn_usage, RunUsage::Recorded { .. }) && !shared.is_empty() {
                record["sharedWithKickoffIds"] =
                    shared.into_iter().cloned().map(Value::from).collect();
            }
            self.held.insert(kickoff.clone(), record);
        }
    }

    /// Write each run's end row, then its audit entry; a run leaves the held
    /// set and the open ledger only once the audit log accepts it.
    fn end_and_audit(&mut self, ending: &[Run], reason: &str) -> Result<(), String> {
        let now = self.clock.now();
        let mut reasons = Vec::with_capacity(ending.len());
        for run in ending {
            reasons.push(self.end_row(run.kickoff_id(), reason, now)?);
        }
        for (run, run_reason) in ending.iter().zip(reasons) {
            let usage = self
                .held
                .get(run.kickoff_id())
                .cloned()
                .unwrap_or(Value::Null);
            let entry = audit_entry(
                run,
                (&format!("agent:{}", run.thread_id()), "agent"),
                "factory.run.ended",
                Some((&run_reason, usage.clone())),
            );
            if self.audit.record(&entry)? {
                self.held.remove(run.kickoff_id());
                self.ledger.close(run, now)?;
            } else {
                let message = format!(
                    "[Factory run audit] Token usage for run {} ({}) was not persisted; keeping it for the next attempt.",
                    run.kickoff_id(),
                    run.text("role")
                );
                self.warn(&message, None);
            }
        }
        Ok(())
    }

    /// Mark a run ended; the reason returned is the one the row holds.
    fn end_row(&mut self, kickoff: &str, reason: &str, now: i64) -> Result<String, String> {
        if self.ledger.end(kickoff, reason, now)? {
            return Ok(reason.to_owned());
        }
        Ok(self
            .ledger
            .get(kickoff)?
            .and_then(|row| row.end)
            .map_or_else(|| reason.to_owned(), |end| end.reason))
    }

    /// `ledgerRunsOn`: copy stale legacy runs to the ledger, then list the ledger.
    fn ledger_runs_on(&mut self, thread: &str) -> Result<Vec<Run>, String> {
        self.legacy_open_runs_on(thread)?;
        self.ledger.list_by_thread(thread)
    }

    /// `legacyOpenRunsOn`: a live legacy run is read in place; a stale one is
    /// copied to the ledger once and then counts only there.
    fn legacy_open_runs_on(&mut self, thread: &str) -> Result<Vec<Run>, String> {
        let stored = self
            .thread
            .setting(thread, OPEN_RUNS_SETTING)?
            .unwrap_or(Value::Null);
        let now = self.clock.now();
        let Some(parsed) = parse_legacy(&stored) else {
            return Ok(Vec::new());
        };
        let entries: Vec<Run> = parsed
            .into_iter()
            .filter(|run| {
                run.thread_id() == thread
                    && run.heartbeat_at().unwrap_or(0.0) <= now as f64 + STALE_MS as f64
            })
            .map(|run| match run.heartbeat_at() {
                Some(at) if at > now as f64 => run.with("heartbeatAt", now.into()),
                _ => run,
            })
            .collect();
        let (live, stale): (Vec<Run>, Vec<Run>) = entries.into_iter().partition(|run| {
            run.heartbeat_at()
                .is_some_and(|at| (now as f64) - at < STALE_MS as f64)
        });
        self.ledger.import_legacy(thread, &stale, now)?;
        let ids: Vec<String> = live.iter().map(|run| run.kickoff_id().to_owned()).collect();
        let known = self.ledger.known(&ids)?;
        Ok(live
            .into_iter()
            .filter(|run| !known.iter().any(|id| id == run.kickoff_id()))
            .collect())
    }

    /// `listSessionOpenRuns`: the open runs of the session's thread.
    pub fn list_session_open_runs(&mut self) -> Result<Vec<Run>, String> {
        match self.thread.thread_id() {
            Some(thread) => self.open_runs_on(&thread),
            None => Ok(Vec::new()),
        }
    }

    /// `listThreadOpenRuns`: the open runs of `thread`.
    pub fn list_thread_open_runs(&mut self, thread: &str) -> Result<Vec<Run>, String> {
        self.open_runs_on(thread)
    }

    /// The ledger's runs plus live legacy runs the ledger does not list.
    fn open_runs_on(&mut self, thread: &str) -> Result<Vec<Run>, String> {
        let live = self.legacy_open_runs_on(thread)?;
        let mut runs = self.ledger.list_by_thread(thread)?;
        let listed: Vec<String> = runs.iter().map(|run| run.kickoff_id().to_owned()).collect();
        runs.extend(
            live.into_iter()
                .filter(|run| !listed.iter().any(|id| id == run.kickoff_id())),
        );
        Ok(runs)
    }

    /// `takeOverInterruptedSessionRuns`: true once the takeover commits, even
    /// when a later audit or close fails (the failure is warned).
    pub fn take_over(&mut self, lost: &[Run], owner: &str, resume_kickoff: &str) -> bool {
        let Some(first) = lost.first() else {
            return false;
        };
        let mut took = false;
        if let Err(error) = self.take_over_inner(lost, first, owner, resume_kickoff, &mut took) {
            self.warn(LIFECYCLE_FAILED, Some(error));
        }
        took
    }

    fn take_over_inner(
        &mut self,
        lost: &[Run],
        first: &Run,
        owner: &str,
        resume_kickoff: &str,
        took: &mut bool,
    ) -> Result<(), String> {
        let now = self.clock.now();
        let resume = first
            .clone()
            .with("kickoffId", resume_kickoff.into())
            .with("ownerId", owner.into())
            .with("heartbeatAt", now.into())
            .with("startedAt", now.into());
        *took = self.ledger.take_over(lost, &resume, now)?;
        if !*took {
            return Ok(());
        }
        for run in lost {
            self.end_lost_run(run, now)?;
        }
        Ok(())
    }

    /// A lost run is audited as aborted; a refused or failed audit keeps it
    /// held (ended on its row) for a later end on the thread to record.
    fn end_lost_run(&mut self, run: &Run, now: i64) -> Result<(), String> {
        let actor = format!("agent:{}", run.thread_id());
        let entry = audit_entry(
            run,
            (&actor, "agent"),
            "factory.run.ended",
            Some(("aborted", unreported())),
        );
        let accepted = self.audit.record(&entry).unwrap_or(false);
        if accepted {
            return self.ledger.close(run, now);
        }
        self.held.insert(run.kickoff_id().to_owned(), unreported());
        let message = format!(
            "[Factory run audit] The end of lost run {} was not recorded; keeping it for the next attempt.",
            run.kickoff_id()
        );
        self.warn(&message, None);
        Ok(())
    }

    /// `heartbeatSessionOpenRun`: a failed renewal is warned, never raised.
    pub fn heartbeat(&mut self, kickoff: &str, owner: &str, at: i64) {
        if let Err(error) = self.ledger.heartbeat(kickoff, owner, at) {
            self.warn(
                "[Factory run audit] Unable to renew an open run.",
                Some(error),
            );
        }
    }

    /// `observeSessionRunEnd`'s subscriber: usage steps accumulate; each
    /// recorded `agent_end` closes the turn and records its runs' ends.
    pub fn observe_event(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::UsageUpdate(usage) => self.current.push(usage_counts(&usage)),
            SessionEvent::AgentEnd {
                reason: Some(reason),
            } if !reason.is_empty() && end_is_recorded(&reason) => {
                let steps = std::mem::take(&mut self.current);
                self.last_turn = Some(Turn {
                    steps,
                    claimed: false,
                });
                self.guarded(|s| s.record_run_ends(Some(reason.as_str()), None));
            }
            _ => {}
        }
    }
}
