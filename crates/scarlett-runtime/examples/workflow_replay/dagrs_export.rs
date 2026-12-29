use dagrs::graph::{EventCursor, RunEvent, RunEventKind, RunStatus};
use serde_json::Value;

pub(super) fn export(
    workflow: &str,
    run: &str,
    records: &[Value],
) -> Result<Vec<RunEvent>, String> {
    let inspection = scarlett_runtime::workflow::replay::inspect(records)?;
    let graph = records
        .first()
        .and_then(|r| r.get("graph"))
        .and_then(Value::as_array)
        .ok_or_else(|| "admitted graph must be an array".to_owned())?;
    let step_id = |index: usize| {
        graph
            .get(index)
            .and_then(Value::as_object)
            .and_then(|n| n.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("step-{index}"))
    };
    let mut events = Vec::with_capacity(records.len() + 1);
    let mut sequence = 0_u64;
    let mut revision = 0_u64;
    let mut failed_step = None;
    let mut push = |step: String, kind: RunEventKind| {
        sequence += 1;
        events.push(RunEvent::new(
            1,
            workflow,
            run,
            step,
            EventCursor::new(sequence),
            kind,
        ));
    };
    push(String::new(), RunEventKind::RunStarted);
    for record in records.iter().skip(1) {
        let kind = record
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| "journal record field type must be a string".to_owned())?;
        match kind {
            "started" => {
                let index = record
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "journal index must be a non-negative integer".to_owned())?;
                push(
                    step_id(
                        usize::try_from(index)
                            .map_err(|_| "journal index is too large".to_owned())?,
                    ),
                    RunEventKind::StepStarted { attempt: 1 },
                );
            }
            "completed" => {
                let index = record
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "journal index must be a non-negative integer".to_owned())?;
                revision += 1;
                push(
                    step_id(
                        usize::try_from(index)
                            .map_err(|_| "journal index is too large".to_owned())?,
                    ),
                    RunEventKind::StepCompleted {
                        state_revision: revision,
                    },
                );
            }
            "failed" => {
                let index = record
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "journal index must be a non-negative integer".to_owned())?;
                failed_step = Some(step_id(
                    usize::try_from(index).map_err(|_| "journal index is too large".to_owned())?,
                ));
            }
            "canceled" => push(String::new(), RunEventKind::RunCancelled),
            _ => return Err(format!("unknown journal event type {kind}")),
        }
    }
    match inspection.get("status").and_then(Value::as_str) {
        Some("success") => push(
            String::new(),
            RunEventKind::RunTerminated {
                status: RunStatus::Succeeded,
                error_code: None,
            },
        ),
        Some("failed") => push(
            failed_step.ok_or_else(|| "failed journal record has no step identity".to_owned())?,
            RunEventKind::RunTerminated {
                status: RunStatus::Failed,
                error_code: None,
            },
        ),
        Some("canceled") => push(
            String::new(),
            RunEventKind::RunTerminated {
                status: RunStatus::Cancelled,
                error_code: None,
            },
        ),
        Some("ready" | "in_flight") => {}
        Some(status) => return Err(format!("unsupported inspected status {status}")),
        None => return Err("inspection has no status".to_owned()),
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::export;
    use dagrs::graph::{RunEventKind, RunStatus};
    use serde_json::json;
    fn admitted() -> serde_json::Value {
        json!({"type":"admitted","version":"scarlett-v1","input":{"secret":1},"graph":[{"type":"sleep","id":"alpha","duration":0}]})
    }
    #[test]
    fn typed_roundtrip_and_redaction() {
        let events = export(
            "wf",
            "run",
            &[
                admitted(),
                json!({"type":"started","index":0,"prompt":"secret"}),
                json!({"type":"completed","index":0,"output":{"secret":true}}),
            ],
        )
        .unwrap();
        assert!(matches!(
            events[3].kind(),
            RunEventKind::RunTerminated {
                status: RunStatus::Succeeded,
                ..
            }
        ));
        let bytes = serde_json::to_vec(&events).unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<dagrs::graph::RunEvent>>(&bytes).unwrap(),
            events
        );
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("secret"));
        assert!(!text.contains("prompt"));
    }
    #[test]
    fn lifecycle_variants_and_malformed() {
        let failed = export(
            "wf",
            "f",
            &[
                admitted(),
                json!({"type":"started","index":0}),
                json!({"type":"failed","index":0,"error":"private"}),
            ],
        )
        .unwrap();
        assert!(matches!(
            failed[2].kind(),
            RunEventKind::RunTerminated {
                status: RunStatus::Failed,
                ..
            }
        ));
        let partial = export(
            "wf",
            "p",
            &[admitted(), json!({"type":"started","index":0})],
        )
        .unwrap();
        assert_eq!(partial.len(), 2);
        let canceled = export("wf", "c", &[admitted(), json!({"type":"canceled"})]).unwrap();
        assert!(matches!(canceled[1].kind(), RunEventKind::RunCancelled));
        assert!(export("wf", "x", &[json!({"type":"started","index":0})]).is_err());
    }
    #[test]
    fn failure_requires_index_and_preserves_nonzero_step_identity() {
        assert!(
            export(
                "wf",
                "bad",
                &[
                    admitted(),
                    json!({"type":"started","index":0}),
                    json!({"type":"failed","error":"private"})
                ]
            )
            .is_err()
        );
        let records = vec![
            json!({"type":"admitted","version":"scarlett-v1","input":null,"graph":[{"type":"sleep","id":"zero","duration":0},{"type":"sleep","id":"beta","duration":0}]}),
            json!({"type":"started","index":0}),
            json!({"type":"completed","index":0,"output":null}),
            json!({"type":"started","index":1}),
            json!({"type":"failed","index":1,"error":"private"}),
        ];
        let events = export("wf", "bad", &records).unwrap();
        assert_eq!(events[4].step_id(), "beta");
        assert!(!serde_json::to_string(&events).unwrap().contains("private"));
    }
}
