//! In-memory open-run ledger, audit sink, thread settings and clock, mirroring
//! the fake `openRuns`, `audit`, `session.thread` and `Date.now` of the capture
//! harness (`/tmp/stream-capture/ledger.mjs`). Every port call is recorded as
//! `{call, args, result}` or `{call, args, error}`, the fixture's shape.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use factory_stream::run_ledger::{
    AuditSink, Clock, OpenRunLedger, RowView, Run, RunEnd, ThreadPort,
};
use serde_json::{Value, json};

use super::scenarios::{AuditAnswer, Harness, NOW};

#[derive(Clone)]
struct Row {
    run: Run,
    end: Option<RunEnd>,
    closed_at: Option<i64>,
}

#[derive(Default)]
pub struct World {
    thread: Option<String>,
    calls: Vec<Value>,
    rows: Vec<(String, Row)>,
    imports: BTreeSet<String>,
    settings: BTreeMap<(String, String), Value>,
    audit_queue: VecDeque<AuditAnswer>,
    fail_heartbeat: bool,
}

impl World {
    fn row(&self, id: &str) -> Option<&Row> {
        self.rows
            .iter()
            .find(|(key, _)| key.as_str() == id)
            .map(|(_, row)| row)
    }

    fn row_mut(&mut self, id: &str) -> Option<&mut Row> {
        self.rows
            .iter_mut()
            .find(|(key, _)| key.as_str() == id)
            .map(|(_, row)| row)
    }
}

/// Shared handle to one world; cloned into each port the audit holds.
#[derive(Clone, Default)]
pub struct Handle(Rc<RefCell<World>>);

fn runs_json(runs: &[Run]) -> Value {
    Value::Array(runs.iter().map(Run::to_json).collect())
}

impl Handle {
    fn new(thread: Option<&str>) -> Self {
        let world = World {
            thread: thread.map(str::to_owned),
            ..World::default()
        };
        Self(Rc::new(RefCell::new(world)))
    }

    fn set_setting_inner(&self, thread: &str, key: &str, value: Value) {
        self.0
            .borrow_mut()
            .settings
            .insert((thread.to_owned(), key.to_owned()), value);
    }

    fn queue_audit_inner(&self, answers: &[AuditAnswer]) {
        self.0
            .borrow_mut()
            .audit_queue
            .extend(answers.iter().copied());
    }

    fn fail_heartbeats_inner(&self) {
        self.0.borrow_mut().fail_heartbeat = true;
    }

    /// Seed an open row as the ledger holds it before the scenario starts.
    fn seed_row_inner(&self, run: Run, ended: Option<(&str, i64)>) {
        let mut world = self.0.borrow_mut();
        let id = run.kickoff_id().to_owned();
        let end = ended.map(|(reason, ended_at)| RunEnd {
            reason: reason.to_owned(),
            ended_at,
        });
        world.rows.push((
            id,
            Row {
                run,
                end,
                closed_at: None,
            },
        ));
    }

    /// Mark a seeded row as ended after the session starts (the ended-elsewhere case).
    fn end_row_inner(&self, kickoff: &str, reason: &str, ended_at: i64) {
        if let Some(row) = self.0.borrow_mut().row_mut(kickoff) {
            row.end = Some(RunEnd {
                reason: reason.to_owned(),
                ended_at,
            });
        }
    }

    fn calls_inner(&self) -> Value {
        Value::Array(self.0.borrow().calls.clone())
    }

    fn call(
        &self,
        name: &str,
        args: Value,
        op: impl FnOnce(&mut World) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let mut world = self.0.borrow_mut();
        let outcome = op(&mut world);
        let record = match &outcome {
            Ok(result) => json!({"call": name, "args": args, "result": result}),
            Err(error) => json!({"call": name, "args": args, "error": error}),
        };
        world.calls.push(record);
        outcome
    }
}

impl Clock for Handle {
    fn now(&self) -> i64 {
        NOW
    }
}

impl ThreadPort for Handle {
    fn thread_id(&self) -> Option<String> {
        self.0.borrow().thread.clone()
    }

    fn setting(&mut self, thread_id: &str, key: &str) -> Result<Option<Value>, String> {
        let args = json!({"threadId": thread_id, "key": key});
        let thread = thread_id.to_owned();
        let name = key.to_owned();
        self.call("settings.get", args, move |world| {
            Ok(world
                .settings
                .get(&(thread, name))
                .cloned()
                .unwrap_or(Value::Null))
        })
        .map(|value| (!value.is_null()).then_some(value))
    }
}

impl AuditSink for Handle {
    fn record(&mut self, entry: &Value) -> Result<bool, String> {
        let entry = entry.clone();
        self.call("audit.record", json!({"entry": entry}), |world| match world
            .audit_queue
            .pop_front()
            .unwrap_or(AuditAnswer::Accept(true))
        {
            AuditAnswer::Accept(accepted) => Ok(Value::Bool(accepted)),
            AuditAnswer::Throw => Err("audit down".to_owned()),
        })
        .map(|value| matches!(value, Value::Bool(true)))
    }
}

impl OpenRunLedger for Handle {
    fn import_legacy(&mut self, thread_id: &str, runs: &[Run], now: i64) -> Result<(), String> {
        let args = json!({"threadId": thread_id, "runs": runs_json(runs), "now": now});
        self.call("ledger.importLegacy", args, |world| {
            let candidates = runs.iter().filter(|run| {
                run.thread_id() == thread_id && run.heartbeat_at().is_none_or(|at| at <= now as f64)
            });
            for run in candidates {
                let id = run.kickoff_id().to_owned();
                if world.imports.contains(&id) {
                    continue;
                }
                world.imports.insert(id.clone());
                if world.row(&id).is_none() {
                    world.rows.push((
                        id,
                        Row {
                            run: run.clone(),
                            end: None,
                            closed_at: None,
                        },
                    ));
                }
            }
            Ok(Value::Null)
        })
        .map(|_| ())
    }

    fn known(&mut self, kickoff_ids: &[String]) -> Result<Vec<String>, String> {
        let args = json!({"kickoffIds": kickoff_ids});
        self.call("ledger.known", args, |world| {
            let known: Vec<&String> = kickoff_ids
                .iter()
                .filter(|id| world.row(id).is_some() || world.imports.contains(id.as_str()))
                .collect();
            Ok(json!(known))
        })
        .and_then(|value| serde_json::from_value(value).map_err(|error| error.to_string()))
    }

    fn list_by_thread(&mut self, thread_id: &str) -> Result<Vec<Run>, String> {
        self.call(
            "ledger.listByThread",
            json!({"threadId": thread_id}),
            |world| {
                let open: Vec<&Run> = world
                    .rows
                    .iter()
                    .map(|(_, row)| row)
                    .filter(|row| row.run.thread_id() == thread_id && row.closed_at.is_none())
                    .map(|row| &row.run)
                    .collect();
                Ok(Value::Array(open.into_iter().map(Run::to_json).collect()))
            },
        )
        .and_then(|value| runs_from(&value))
    }

    fn open(&mut self, run: &Run) -> Result<bool, String> {
        self.call("ledger.open", json!({"run": run.to_json()}), |world| {
            if world.row(run.kickoff_id()).is_some() {
                return Ok(Value::Bool(false));
            }
            let row = Row {
                run: run.clone(),
                end: None,
                closed_at: None,
            };
            world.rows.push((run.kickoff_id().to_owned(), row));
            Ok(Value::Bool(true))
        })
        .map(|value| matches!(value, Value::Bool(true)))
    }

    fn heartbeat(&mut self, kickoff_id: &str, owner_id: &str, at: i64) -> Result<bool, String> {
        let args = json!({"kickoffId": kickoff_id, "ownerId": owner_id, "at": at});
        self.call("ledger.heartbeat", args, |world| {
            if world.fail_heartbeat {
                return Err("store down".to_owned());
            }
            let Some(row) = world.row_mut(kickoff_id) else {
                return Ok(Value::Bool(false));
            };
            if row.run.owner_id() != Some(owner_id) || row.end.is_some() {
                return Ok(Value::Bool(false));
            }
            row.run = row.run.clone().with("heartbeatAt", at.into());
            Ok(Value::Bool(true))
        })
        .map(|value| matches!(value, Value::Bool(true)))
    }

    fn get(&mut self, kickoff_id: &str) -> Result<Option<RowView>, String> {
        self.call("ledger.get", json!({"kickoffId": kickoff_id}), |world| {
            Ok(world
                .row(kickoff_id)
                .map_or(Value::Null, |row| view_of(row).to_json()))
        })
        .map(|value| (!value.is_null()).then(|| view_from(&value)))
    }

    fn end(&mut self, kickoff_id: &str, reason: &str, ended_at: i64) -> Result<bool, String> {
        let args = json!({"kickoffId": kickoff_id, "reason": reason, "endedAt": ended_at});
        self.call("ledger.end", args, |world| {
            let ended = match world.row_mut(kickoff_id) {
                Some(row) if row.end.is_none() && row.closed_at.is_none() => {
                    row.end = Some(RunEnd {
                        reason: reason.to_owned(),
                        ended_at,
                    });
                    true
                }
                _ => false,
            };
            Ok(Value::Bool(ended))
        })
        .map(|value| matches!(value, Value::Bool(true)))
    }

    fn close(&mut self, run: &Run, at: i64) -> Result<(), String> {
        self.call(
            "ledger.close",
            json!({"run": run.to_json(), "at": at}),
            |world| {
                if let Some(row) = world.row_mut(run.kickoff_id())
                    && row.closed_at.is_none()
                {
                    row.closed_at = Some(at);
                }
                Ok(Value::Null)
            },
        )
        .map(|_| ())
    }

    fn take_over(&mut self, lost: &[Run], resume: &Run, at: i64) -> Result<bool, String> {
        let args = json!({"lost": runs_json(lost), "resume": resume.to_json()});
        self.call("ledger.takeOver", args, |world| {
            let still_held = lost.iter().all(|run| {
                world.row(run.kickoff_id()).is_some_and(|row| {
                    row.end.is_none()
                        && row.closed_at.is_none()
                        && row.run.owner_id() == run.owner_id()
                        && row.run.heartbeat_at() == run.heartbeat_at()
                })
            });
            if !still_held || world.row(resume.kickoff_id()).is_some() {
                return Ok(Value::Bool(false));
            }
            for run in lost {
                if let Some(row) = world.row_mut(run.kickoff_id()) {
                    row.end = Some(RunEnd {
                        reason: "aborted".to_owned(),
                        ended_at: at,
                    });
                }
            }
            world.rows.push((
                resume.kickoff_id().to_owned(),
                Row {
                    run: resume.clone(),
                    end: None,
                    closed_at: None,
                },
            ));
            Ok(Value::Bool(true))
        })
        .map(|value| matches!(value, Value::Bool(true)))
    }
}

fn view_of(row: &Row) -> RowView {
    RowView {
        run: row.run.clone(),
        end: row.end.clone(),
    }
}

/// Reads back a view the double just produced; its shape is fixed by `RowView::to_json`.
fn view_from(value: &Value) -> RowView {
    let run = value["run"].as_object().cloned().unwrap_or_default();
    let end = value.get("end").map(|end| RunEnd {
        reason: end["reason"].as_str().unwrap_or_default().to_owned(),
        ended_at: end["endedAt"].as_i64().unwrap_or_default(),
    });
    RowView { run: Run(run), end }
}

fn runs_from(value: &Value) -> Result<Vec<Run>, String> {
    value
        .as_array()
        .ok_or_else(|| "expected an array of runs".to_owned())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_object().cloned().map(Run))
                .collect()
        })
}

impl Harness for Handle {
    fn fresh(thread: Option<&str>) -> Self {
        Self::new(thread)
    }

    fn set_setting(&self, thread: &str, key: &str, value: Value) {
        self.set_setting_inner(thread, key, value);
    }

    fn queue_audit(&self, answers: &[AuditAnswer]) {
        self.queue_audit_inner(answers);
    }

    fn fail_heartbeats(&self) {
        self.fail_heartbeats_inner();
    }

    fn seed_row(&self, run: Run, ended: Option<(&str, i64)>) -> Result<(), String> {
        self.seed_row_inner(run, ended);
        Ok(())
    }

    fn end_row_elsewhere(&self, kickoff: &str, reason: &str, ended_at: i64) -> Result<(), String> {
        self.end_row_inner(kickoff, reason, ended_at);
        Ok(())
    }

    fn calls(&self) -> Value {
        self.calls_inner()
    }
}
