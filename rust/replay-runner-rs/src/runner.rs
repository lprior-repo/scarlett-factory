use std::time::Instant;

use reqwest::{Client, Response};
use serde_json::Value;

use crate::effects::{AssertRow, PgRowStore, RowStore, ServerControl, StdServerControl};
use crate::error::ReplayError;
use crate::http;
use crate::plan::ReplayPlan;
use crate::report::{ALL_STEPS, Receipt, ReplayReport, StepKind, StepOutcome, StepRecord};
use crate::sse::SseEvent;

pub struct ReplayHooks {
    pub server: Box<dyn ServerControl>,
    pub rows: Box<dyn RowStore>,
    pub assert_row: AssertRow,
}

pub fn production_hooks() -> ReplayHooks {
    ReplayHooks {
        server: Box::new(StdServerControl::new()),
        rows: Box::new(PgRowStore),
        assert_row: Box::new(default_row_assertion),
    }
}

fn default_row_assertion(row: &Value) -> Result<(), ReplayError> {
    match row {
        Value::Object(map) if !map.is_empty() => Ok(()),
        other => Err(ReplayError::RowDiverged {
            message: format!("durable row is not a non-empty JSON object: {other}"),
        }),
    }
}

pub async fn run(plan: &ReplayPlan) -> ReplayReport {
    run_with(plan, &mut production_hooks()).await
}

pub async fn run_with(plan: &ReplayPlan, hooks: &mut ReplayHooks) -> ReplayReport {
    let started = Instant::now();
    let client = http::build_client().ok();
    let mut context = RunContext {
        plan,
        hooks,
        client,
        events: Vec::new(),
        intake: None,
        durable_rows: None,
    };
    let mut steps: Vec<StepRecord> = Vec::with_capacity(ALL_STEPS.len());
    for kind in ALL_STEPS {
        let mut receipts: Vec<Receipt> = Vec::new();
        let dispatched = dispatch(&mut context, *kind, &mut receipts).await;
        let error = dispatched.err();
        steps.push(StepRecord {
            step: *kind,
            outcome: if error.is_some() {
                StepOutcome::Failed
            } else {
                StepOutcome::Passed
            },
            receipts,
            error,
        });
    }
    let passed = steps
        .iter()
        .all(|record| record.outcome == StepOutcome::Passed);
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    ReplayReport {
        plan: plan.clone(),
        steps,
        passed,
        elapsed_ms,
    }
}

struct RunContext<'a> {
    plan: &'a ReplayPlan,
    hooks: &'a mut ReplayHooks,
    client: Option<Client>,
    events: Vec<SseEvent>,
    intake: Option<Response>,
    durable_rows: Option<Vec<Value>>,
}

async fn dispatch(
    context: &mut RunContext<'_>,
    kind: StepKind,
    receipts: &mut Vec<Receipt>,
) -> Result<(), ReplayError> {
    match kind {
        StepKind::StartServer => start_server(context, receipts).await,
        StepKind::WaitReady => wait_ready(context, receipts).await,
        StepKind::PostIntake => post_intake(context, receipts).await,
        StepKind::ReadSse => read_sse(context, receipts).await,
        StepKind::AssertToolCallEvent => {
            let name = context.plan.tool_call_event.clone();
            assert_event(context, receipts, &name)
        }
        StepKind::AssertApprovalDecisionEvent => {
            let name = context.plan.approval_event.clone();
            assert_event(context, receipts, &name)
        }
        StepKind::AssertDurableRow => assert_durable_row(context, receipts, false).await,
        StepKind::RestartServer => restart_server(context, receipts).await,
        StepKind::WaitReadyAfterRestart => wait_ready(context, receipts).await,
        StepKind::AssertRowAfterRestart => assert_durable_row(context, receipts, true).await,
    }
}

fn client_ref(client: &Option<Client>) -> Result<&Client, ReplayError> {
    client.as_ref().ok_or_else(|| ReplayError::Client {
        message: String::from("http client is unavailable"),
    })
}

async fn start_server(
    context: &mut RunContext<'_>,
    receipts: &mut Vec<Receipt>,
) -> Result<(), ReplayError> {
    let pid = context.hooks.server.start(context.plan).await?;
    receipts.push(Receipt::ServerStarted {
        pid,
        command: context.plan.server_command.clone(),
    });
    Ok(())
}

async fn wait_ready(
    context: &mut RunContext<'_>,
    receipts: &mut Vec<Receipt>,
) -> Result<(), ReplayError> {
    let client = client_ref(&context.client)?;
    http::wait_ready(client, context.plan, receipts).await
}

async fn post_intake(
    context: &mut RunContext<'_>,
    receipts: &mut Vec<Receipt>,
) -> Result<(), ReplayError> {
    let client = client_ref(&context.client)?;
    let response = http::post_intake(client, context.plan, receipts).await?;
    context.intake = Some(response);
    Ok(())
}

async fn read_sse(
    context: &mut RunContext<'_>,
    receipts: &mut Vec<Receipt>,
) -> Result<(), ReplayError> {
    http::read_sse(
        &mut context.intake,
        context.plan,
        receipts,
        &mut context.events,
    )
    .await
}

fn assert_event(
    context: &RunContext<'_>,
    receipts: &mut Vec<Receipt>,
    name: &str,
) -> Result<(), ReplayError> {
    match context.events.iter().find(|event| event.name == name) {
        Some(event) => {
            receipts.push(Receipt::SseEvent {
                name: event.name.clone(),
                data: event.data.clone(),
            });
            Ok(())
        }
        None => Err(ReplayError::EventMissing {
            event: name.to_owned(),
        }),
    }
}

async fn assert_durable_row(
    context: &mut RunContext<'_>,
    receipts: &mut Vec<Receipt>,
    after_restart: bool,
) -> Result<(), ReplayError> {
    let rows = context.hooks.rows.fetch_rows(context.plan).await?;
    receipts.push(Receipt::DurableRow {
        sql: context.plan.result_sql.clone(),
        rows: rows.clone(),
    });
    if rows.is_empty() {
        return Err(ReplayError::RowMissing {
            sql: context.plan.result_sql.clone(),
        });
    }
    if after_restart {
        match context.durable_rows.as_ref() {
            Some(before) if before == &rows => {}
            Some(before) => {
                return Err(ReplayError::RowDiverged {
                    message: format!(
                        "durable rows changed across restart: before={before:?} after={rows:?}"
                    ),
                });
            }
            None => {
                return Err(ReplayError::RowDiverged {
                    message: String::from("no durable row was read before restart"),
                });
            }
        }
    } else {
        context.durable_rows = Some(rows.clone());
    }
    rows.iter()
        .try_for_each(|row| (context.hooks.assert_row)(row))?;
    Ok(())
}

async fn restart_server(
    context: &mut RunContext<'_>,
    receipts: &mut Vec<Receipt>,
) -> Result<(), ReplayError> {
    let stopped_pid = context.hooks.server.stop().await?;
    let pid = context.hooks.server.start(context.plan).await?;
    receipts.push(Receipt::ServerRestarted { stopped_pid, pid });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::path::PathBuf;

    use serde_json::{Value, json};

    use super::*;
    use crate::report::{Receipt, ReplayReport, StepKind, StepOutcome, StepRecord};
    use crate::stub::{StubRowStore, StubServer, StubServerControl};

    type TestResult = Result<(), Box<dyn Error>>;

    fn stub_events() -> Vec<(String, String)> {
        vec![
            (
                String::from("tool_call"),
                String::from("{\"tool\":\"write_file\"}"),
            ),
            (
                String::from("approval_decision"),
                String::from("{\"approved\":true}"),
            ),
        ]
    }

    fn plan_for(base_url: &str) -> Result<ReplayPlan, Box<dyn Error>> {
        Ok(ReplayPlan::new(
            String::from(base_url),
            String::from("postgres://replay@localhost/replay"),
            vec![String::from("true")],
            PathBuf::from("/tmp"),
            String::from("SELECT 1"),
        )?)
    }

    fn fast_plan(base_url: &str) -> Result<ReplayPlan, Box<dyn Error>> {
        let mut plan = plan_for(base_url)?;
        plan.ready_timeout_ms = 5_000;
        plan.ready_poll_ms = 25;
        plan.stream_timeout_ms = 5_000;
        Ok(plan)
    }

    fn permissive_assertion() -> AssertRow {
        Box::new(|_: &Value| Ok(()))
    }

    fn hooks_for(stub: &StubServer, rows: StubRowStore, assert_row: AssertRow) -> ReplayHooks {
        ReplayHooks {
            server: Box::new(StubServerControl::new(stub.shared_state())),
            rows: Box::new(rows),
            assert_row,
        }
    }

    #[tokio::test]
    async fn happy_path_passes_every_step() -> TestResult {
        let mut stub = StubServer::start(stub_events())?;
        let shared = stub.shared_state();
        let plan = fast_plan(stub.base_url())?;
        let rows = StubRowStore::new(vec![json!({"id": 1})], vec![json!({"id": 1})]);
        let row_calls = rows.call_counter();
        let mut hooks = hooks_for(&stub, rows, permissive_assertion());
        let report = run_with(&plan, &mut hooks).await;
        assert!(report.passed, "report: {}", serde_json::to_string(&report)?);
        assert_eq!(report.steps.len(), ALL_STEPS.len());
        let kinds: Vec<StepKind> = report.steps.iter().map(|record| record.step).collect();
        assert_eq!(
            kinds,
            vec![
                StepKind::StartServer,
                StepKind::WaitReady,
                StepKind::PostIntake,
                StepKind::ReadSse,
                StepKind::AssertToolCallEvent,
                StepKind::AssertApprovalDecisionEvent,
                StepKind::AssertDurableRow,
                StepKind::RestartServer,
                StepKind::WaitReadyAfterRestart,
                StepKind::AssertRowAfterRestart,
            ]
        );
        assert_eq!(
            row_calls.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "both durable reads must reach storage"
        );
        for record in &report.steps {
            assert_eq!(
                record.outcome,
                StepOutcome::Passed,
                "{} failed: {:?}",
                record.step,
                record.error
            );
        }
        let start = report.step(StepKind::StartServer).ok_or("start record")?;
        assert!(start.receipts.iter().any(|receipt| matches!(
            receipt,
            Receipt::ServerStarted { pid, .. } if *pid > 0
        )));
        let intake = report.step(StepKind::PostIntake).ok_or("intake record")?;
        assert!(
            intake
                .receipts
                .iter()
                .any(|receipt| matches!(receipt, Receipt::IntakePost { status: 200, .. }))
        );
        let sse = report.step(StepKind::ReadSse).ok_or("sse record")?;
        assert!(sse.receipts.iter().any(|receipt| matches!(
            receipt,
            Receipt::SseEvent { name, .. } if name == "tool_call"
        )));
        let restart = report
            .step(StepKind::RestartServer)
            .ok_or("restart record")?;
        assert!(restart.receipts.iter().any(|receipt| matches!(
            receipt,
            Receipt::ServerRestarted { stopped_pid, pid, .. } if *stopped_pid > 0 && *pid > 0
        )));
        assert_eq!(stub.intake_requests()?.len(), 1);
        assert_eq!(shared.generations()?, vec![1, 2]);
        stub.shutdown();
        Ok(())
    }

    #[tokio::test]
    async fn missing_approval_event_fails_only_that_step() -> TestResult {
        let mut stub = StubServer::start(vec![(
            String::from("tool_call"),
            String::from("{\"tool\":\"write_file\"}"),
        )])?;
        let plan = fast_plan(stub.base_url())?;
        let mut hooks = hooks_for(
            &stub,
            StubRowStore::new(vec![json!({"id": 1})], vec![json!({"id": 1})]),
            permissive_assertion(),
        );
        let report = run_with(&plan, &mut hooks).await;
        assert!(!report.passed);
        let tool = report
            .step(StepKind::AssertToolCallEvent)
            .ok_or("tool record")?;
        assert_eq!(tool.outcome, StepOutcome::Passed);
        let approval = report
            .step(StepKind::AssertApprovalDecisionEvent)
            .ok_or("approval record")?;
        assert_eq!(approval.outcome, StepOutcome::Failed);
        assert!(matches!(
            &approval.error,
            Some(ReplayError::EventMissing { event }) if event == "approval_decision"
        ));
        let later = report
            .step(StepKind::AssertDurableRow)
            .ok_or("row record")?;
        assert_eq!(later.outcome, StepOutcome::Passed);
        let after = report
            .step(StepKind::AssertRowAfterRestart)
            .ok_or("post row record")?;
        assert_eq!(after.outcome, StepOutcome::Passed);
        stub.shutdown();
        Ok(())
    }

    #[tokio::test]
    async fn changed_row_after_restart_diverges() -> TestResult {
        let mut stub = StubServer::start(stub_events())?;
        let plan = fast_plan(stub.base_url())?;
        let diverging = Box::new(|row: &Value| {
            if row.get("changed").is_some() {
                Err(ReplayError::RowDiverged {
                    message: String::from("row changed after restart"),
                })
            } else {
                Ok(())
            }
        });
        let mut hooks = hooks_for(
            &stub,
            StubRowStore::new(
                vec![json!({"id": 1})],
                vec![json!({"id": 1, "changed": true})],
            ),
            diverging,
        );
        let report = run_with(&plan, &mut hooks).await;
        assert!(!report.passed);
        let first = report.step(StepKind::AssertDurableRow).ok_or("first row")?;
        assert_eq!(first.outcome, StepOutcome::Passed);
        let second = report
            .step(StepKind::AssertRowAfterRestart)
            .ok_or("second row")?;
        assert_eq!(second.outcome, StepOutcome::Failed);
        assert!(matches!(
            &second.error,
            Some(ReplayError::RowDiverged { .. })
        ));
        stub.shutdown();
        Ok(())
    }

    #[tokio::test]
    async fn divergent_rows_fail_the_restart_check_without_a_custom_hook() -> TestResult {
        let mut stub = StubServer::start(stub_events())?;
        let plan = fast_plan(stub.base_url())?;
        let mut hooks = hooks_for(
            &stub,
            StubRowStore::new(
                vec![json!({"id": 1})],
                vec![json!({"id": 1, "changed": true})],
            ),
            permissive_assertion(),
        );
        let report = run_with(&plan, &mut hooks).await;
        assert!(!report.passed);
        let first = report.step(StepKind::AssertDurableRow).ok_or("first row")?;
        assert_eq!(first.outcome, StepOutcome::Passed);
        let second = report
            .step(StepKind::AssertRowAfterRestart)
            .ok_or("second row")?;
        assert_eq!(second.outcome, StepOutcome::Failed);
        assert!(matches!(
            &second.error,
            Some(ReplayError::RowDiverged { .. })
        ));
        stub.shutdown();
        Ok(())
    }

    #[tokio::test]
    async fn empty_rows_fail_durable_assertions_but_never_skip() -> TestResult {
        let mut stub = StubServer::start(stub_events())?;
        let plan = fast_plan(stub.base_url())?;
        let mut hooks = hooks_for(
            &stub,
            StubRowStore::new(Vec::new(), Vec::new()),
            permissive_assertion(),
        );
        let report = run_with(&plan, &mut hooks).await;
        assert!(!report.passed);
        for kind in [StepKind::AssertDurableRow, StepKind::AssertRowAfterRestart] {
            let record = report.step(kind).ok_or("row record")?;
            assert_eq!(record.outcome, StepOutcome::Failed, "{kind}");
            assert!(matches!(
                &record.error,
                Some(ReplayError::RowMissing { .. })
            ));
        }
        let restart = report
            .step(StepKind::RestartServer)
            .ok_or("restart record")?;
        assert_eq!(restart.outcome, StepOutcome::Passed);
        stub.shutdown();
        Ok(())
    }

    #[tokio::test]
    async fn readiness_timeout_fails_ready_steps_and_continues() -> TestResult {
        let mut stub = StubServer::start(stub_events())?;
        stub.set_ready_fails_first(10_000);
        let mut plan = fast_plan(stub.base_url())?;
        plan.ready_timeout_ms = 400;
        plan.ready_poll_ms = 50;
        let mut hooks = hooks_for(
            &stub,
            StubRowStore::new(vec![json!({"id": 1})], vec![json!({"id": 1})]),
            permissive_assertion(),
        );
        let report = run_with(&plan, &mut hooks).await;
        assert!(!report.passed);
        for kind in [StepKind::WaitReady, StepKind::WaitReadyAfterRestart] {
            let record = report.step(kind).ok_or("ready record")?;
            assert_eq!(record.outcome, StepOutcome::Failed, "{kind}");
            assert!(matches!(
                &record.error,
                Some(ReplayError::ReadinessTimeout { .. })
            ));
        }
        let intake = report.step(StepKind::PostIntake).ok_or("intake record")?;
        assert_eq!(intake.outcome, StepOutcome::Passed);
        stub.shutdown();
        Ok(())
    }

    #[tokio::test]
    async fn intake_503_fails_intake_and_stream() -> TestResult {
        let mut stub = StubServer::start(stub_events())?;
        stub.set_intake_status(503);
        let plan = fast_plan(stub.base_url())?;
        let mut hooks = hooks_for(
            &stub,
            StubRowStore::new(vec![json!({"id": 1})], vec![json!({"id": 1})]),
            permissive_assertion(),
        );
        let report = run_with(&plan, &mut hooks).await;
        assert!(!report.passed);
        let intake = report.step(StepKind::PostIntake).ok_or("intake record")?;
        assert_eq!(intake.outcome, StepOutcome::Failed);
        assert!(matches!(
            &intake.error,
            Some(ReplayError::IntakeStatus { status }) if *status == 503
        ));
        let stream = report.step(StepKind::ReadSse).ok_or("stream record")?;
        assert_eq!(stream.outcome, StepOutcome::Failed);
        assert!(matches!(
            &stream.error,
            Some(ReplayError::StreamUnavailable { .. })
        ));
        let tool = report
            .step(StepKind::AssertToolCallEvent)
            .ok_or("tool record")?;
        assert_eq!(tool.outcome, StepOutcome::Failed);
        assert!(matches!(
            &tool.error,
            Some(ReplayError::EventMissing { .. })
        ));
        stub.shutdown();
        Ok(())
    }

    #[test]
    fn invalid_plans_are_rejected() {
        let bad_scheme = ReplayPlan::new(
            String::from("ftp://example"),
            String::from("postgres://x/y"),
            vec![String::from("true")],
            PathBuf::from("/tmp"),
            String::from("SELECT 1"),
        );
        assert!(matches!(bad_scheme, Err(ReplayError::InvalidPlan { .. })));
        let empty_command = ReplayPlan::new(
            String::from("http://127.0.0.1:1"),
            String::from("postgres://x/y"),
            Vec::new(),
            PathBuf::from("/tmp"),
            String::from("SELECT 1"),
        );
        assert!(matches!(
            empty_command,
            Err(ReplayError::InvalidPlan { .. })
        ));
        let empty_sql = ReplayPlan::new(
            String::from("http://127.0.0.1:1"),
            String::from("postgres://x/y"),
            vec![String::from("true")],
            PathBuf::from("/tmp"),
            String::new(),
        );
        assert!(matches!(empty_sql, Err(ReplayError::InvalidPlan { .. })));
    }

    #[test]
    fn report_serializes_with_snake_case_steps() -> TestResult {
        let report = ReplayReport {
            plan: plan_for("http://127.0.0.1:9")?,
            steps: vec![StepRecord {
                step: StepKind::StartServer,
                outcome: StepOutcome::Passed,
                receipts: vec![Receipt::ServerStarted {
                    pid: 7,
                    command: vec![String::from("true")],
                }],
                error: None,
            }],
            passed: true,
            elapsed_ms: 1,
        };
        let text = serde_json::to_string(&report)?;
        assert!(text.contains("\"start_server\""));
        assert!(text.contains("\"passed\""));
        Ok(())
    }
}
