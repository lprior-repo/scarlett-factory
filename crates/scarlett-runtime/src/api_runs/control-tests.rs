use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::*;

const RUN_A: &str = "01JNQVR7M0EJ5GKAT2SC4ERS1Z";
const RUN_B: &str = "01JNQVR7M0EJ5GKAT2SC4ERS20";
const RUN_C: &str = "01JNQVR7M0EJ5GKAT2SC4ERS21";
const RUN_FOREIGN: &str = "01JNQVR7M0EJ5GKAT2SC4ERS22";

#[derive(Clone, Default)]
struct FakeStore {
    runs: Arc<Mutex<BTreeMap<(String, String, String), Run>>>,
    answers: Arc<AtomicUsize>,
    archive_error: Arc<Mutex<Option<String>>>,
}

#[tokio::test]
async fn budget_wait_accepts_cancel_but_rejects_retry() {
    let store = FakeStore::default();
    store.seed(&scope(), run(RUN_A, Status::WaitingBudget));
    let retry = Command::Retry { new_id: id(RUN_B) };
    let error = apply(&store, &id(RUN_A), retry).await.unwrap_err();
    assert!(detail(&error).contains("must be terminal"));
    let cancelled = apply(&store, &id(RUN_A), Command::Cancel).await.unwrap();
    assert_eq!(cancelled.result, ResultKind::Accepted);
    assert_eq!(cancelled.run.pending_control, Some(ControlKind::Cancel));
}
impl FakeStore {
    fn seed(&self, scope: &Scope, run: Run) {
        let key = (
            scope.org().to_owned(),
            scope.project().to_owned(),
            run.id.to_string(),
        );
        self.runs.lock().unwrap().insert(key, run);
    }

    fn get_sync(&self, scope: &Scope, id: &RunId) -> Result<Run, ControlError> {
        let key = (
            scope.org().to_owned(),
            scope.project().to_owned(),
            id.to_string(),
        );
        self.runs
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .ok_or(ControlError::NotFound)
    }

    fn fail_archive(&self, detail: &str) {
        *self.archive_error.lock().unwrap() = Some(detail.to_owned());
    }

    fn apply_sync(
        &self,
        scope: &Scope,
        id: &RunId,
        actor: &Actor,
        command: Command,
        expected_revision: Option<u64>,
    ) -> Result<Applied, ControlError> {
        let mut runs = self.runs.lock().unwrap();
        let key = (
            scope.org().to_owned(),
            scope.project().to_owned(),
            id.to_string(),
        );
        let run = runs.get(&key).cloned().ok_or(ControlError::NotFound)?;
        let applied = transition(&run, actor, &command, expected_revision)?;
        let rewinding = matches!(command, Command::Rewind { .. });
        let archive_error = if rewinding {
            self.archive_error.lock().unwrap().take()
        } else {
            None
        };
        if let Some(detail) = archive_error {
            if let Some(inserted) = &applied.inserted {
                let inserted_key = (
                    scope.org().to_owned(),
                    scope.project().to_owned(),
                    inserted.id.to_string(),
                );
                if runs.contains_key(&inserted_key) {
                    return Err(ControlError::Store("run id already exists".to_owned()));
                }
                runs.insert(inserted_key, inserted.clone());
            }
            return Err(ControlError::ArchiveFailed { applied, detail });
        }
        if let Some(inserted) = &applied.inserted {
            let inserted_key = (
                scope.org().to_owned(),
                scope.project().to_owned(),
                inserted.id.to_string(),
            );
            if runs.contains_key(&inserted_key) {
                return Err(ControlError::Store("run id already exists".to_owned()));
            }
            runs.insert(inserted_key, inserted.clone());
        }
        runs.insert(key, applied.run.clone());
        if applied.result == ResultKind::Answered {
            self.answers.fetch_add(1, Ordering::SeqCst);
        }
        Ok(applied)
    }
}

impl ControlStore for FakeStore {
    fn get<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
    ) -> Pin<Box<dyn Future<Output = Result<Run, ControlError>> + Send + 'a>> {
        Box::pin(async move { self.get_sync(scope, id) })
    }

    fn apply<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
        actor: &'a Actor,
        command: Command,
        expected_revision: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<Applied, ControlError>> + Send + 'a>> {
        Box::pin(async move { self.apply_sync(scope, id, actor, command, expected_revision) })
    }

    fn timeline<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
    ) -> Pin<Box<dyn Future<Output = Result<Timeline, ControlError>> + Send + 'a>> {
        Box::pin(async move { self.get_sync(scope, id).map(|run| run.timeline) })
    }
}

fn id(value: &str) -> RunId {
    value.parse().unwrap()
}

fn scope() -> Scope {
    Scope::new("org", "project").unwrap()
}

fn actor() -> Actor {
    Actor::User("user".to_owned())
}

fn run(value: &str, status: Status) -> Run {
    Run::new(id(value), status)
}

fn live(value: &str) -> Run {
    let mut run = run(value, Status::Running);
    run.channel = ControlChannel::Available {
        steerable: true,
        live_turn: true,
    };
    run
}

fn question(kind: QuestionType) -> Question {
    Question {
        id: "q-001".parse().unwrap(),
        text: "Should we proceed?".to_owned(),
        stage: "gate".to_owned(),
        question_type: kind,
        options: vec![
            InterviewOption {
                key: "option_a".to_owned(),
                label: "A".to_owned(),
                description: None,
                preview: None,
            },
            InterviewOption {
                key: "option_b".to_owned(),
                label: "B".to_owned(),
                description: None,
                preview: None,
            },
        ],
        allow_freeform: false,
        timeout_seconds: None,
        context_display: None,
    }
}

fn entry(ordinal: u64, node: &str, visit: u32) -> TimelineEntry {
    TimelineEntry {
        ordinal,
        checkpoint_seq: ordinal + 10,
        execution: 3,
        firing: ordinal,
        attempt: 1,
        node_name: node.to_owned(),
        visit,
        stage: Some(format!("{node}@{visit}")),
        workspace: Some("workspace".to_owned()),
        run_commit_sha: Some(format!("sha-{ordinal}")),
        diff_summary: Some(DiffSummary {
            files_changed: 2,
            additions: 4,
            deletions: 1,
        }),
    }
}

fn checkpoints(value: &str, status: Status) -> Run {
    let mut run = run(value, status);
    run.checkpoint_push = true;
    run.timeline.entries = vec![
        entry(1, "build", 1),
        entry(2, "build", 2),
        entry(3, "test", 1),
    ];
    run
}

fn detail(error: &ControlError) -> &str {
    match error {
        ControlError::Conflict { detail, .. }
        | ControlError::Unavailable { detail, .. }
        | ControlError::Invalid { detail } => detail,
        _ => panic!("unexpected error: {error}"),
    }
}

fn code(error: &ControlError) -> Option<&'static str> {
    match error {
        ControlError::Conflict { code, .. } | ControlError::Unavailable { code, .. } => *code,
        _ => None,
    }
}

async fn apply(store: &FakeStore, run: &RunId, command: Command) -> Result<Applied, ControlError> {
    execute(store, &scope(), run, &actor(), command, None).await
}

#[test]
fn run_ids_accept_upper_and_lowercase_ulids() {
    assert_eq!(id(RUN_A).as_str(), RUN_A);
    assert_eq!(id(&RUN_A.to_ascii_lowercase()).as_str(), RUN_A);
    assert!(matches!(
        "not-a-ulid".parse::<RunId>(),
        Err(ControlError::InvalidRunId)
    ));
    assert!(matches!(
        "81JNQVR7M0EJ5GKAT2SC4ERS1Z".parse::<RunId>(),
        Err(ControlError::InvalidRunId)
    ));
}

#[tokio::test]
async fn cancel_distinguishes_synchronous_and_durable_results() {
    let store = FakeStore::default();
    store.seed(&scope(), run(RUN_A, Status::Submitted));
    let applied = apply(&store, &id(RUN_A), Command::Cancel).await.unwrap();
    assert_eq!(applied.result, ResultKind::Completed);
    assert_eq!(applied.run.status.kind(), "failed");

    store.seed(&scope(), live(RUN_A));
    let first = apply(&store, &id(RUN_A), Command::Cancel).await.unwrap();
    let second = apply(&store, &id(RUN_A), Command::Cancel).await.unwrap();
    assert_eq!(first.result, ResultKind::Accepted);
    assert_eq!(second.result, ResultKind::Accepted);
    assert_eq!(first.run.revision, second.run.revision);
    assert_eq!(second.run.pending_control, Some(ControlKind::Cancel));

    store.seed(&scope(), run(RUN_A, Status::Succeeded));
    let error = apply(&store, &id(RUN_A), Command::Cancel)
        .await
        .unwrap_err();
    assert_eq!(
        detail(&error),
        "Run is already terminal and cannot be cancelled."
    );
}

#[tokio::test]
async fn unknown_and_foreign_runs_are_not_found_without_mutation() {
    let store = FakeStore::default();
    store.seed(&scope(), run(RUN_A, Status::Submitted));
    let error = apply(&store, &id(RUN_FOREIGN), Command::Cancel)
        .await
        .unwrap_err();
    assert_eq!(error, ControlError::NotFound);
    let foreign = Scope::new("org", "other").unwrap();
    let error = execute(
        &store,
        &foreign,
        &id(RUN_A),
        &actor(),
        Command::Cancel,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(error, ControlError::NotFound);
    assert_eq!(
        store.get_sync(&scope(), &id(RUN_A)).unwrap().status,
        Status::Submitted
    );
}

#[tokio::test]
async fn steer_and_interrupt_validate_and_report_control_codes() {
    let store = FakeStore::default();
    store.seed(&scope(), run(RUN_A, Status::Submitted));
    let error = apply(
        &store,
        &id(RUN_A),
        Command::Steer {
            text: "try another approach".to_owned(),
            stage: None,
            interrupt: false,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), Some("run_not_steerable"));
    assert_eq!(detail(&error), "Run is not currently running.");

    let error = apply(
        &store,
        &id(RUN_A),
        Command::Steer {
            text: "   ".to_owned(),
            stage: Some("  ".to_owned()),
            interrupt: false,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(detail(&error), "Steer text must not be empty.");

    store.seed(&scope(), run(RUN_A, Status::Removing));
    let error = apply(
        &store,
        &id(RUN_A),
        Command::Interrupt {
            text: None,
            stage: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), Some("run_not_interruptible"));
    assert_eq!(detail(&error), "Run no longer accepts a interrupt.");

    store.seed(&scope(), run(RUN_A, Status::Submitted));
    let error = apply(
        &store,
        &id(RUN_A),
        Command::Steer {
            text: "   ".to_owned(),
            stage: None,
            interrupt: false,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(detail(&error), "Steer text must not be empty.");

    let error = apply(
        &store,
        &id(RUN_A),
        Command::Steer {
            text: "stop".to_owned(),
            stage: Some("  ".to_owned()),
            interrupt: true,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(detail(&error), "Steer stage must not be empty.");

    let error = apply(
        &store,
        &id(RUN_A),
        Command::Steer {
            text: "stop".to_owned(),
            stage: None,
            interrupt: true,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), Some("run_not_interruptible"));

    let error = apply(
        &store,
        &id(RUN_A),
        Command::Interrupt {
            text: None,
            stage: Some("  ".to_owned()),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(detail(&error), "Interrupt stage must not be empty.");

    store.seed(&scope(), run(RUN_A, Status::Running));
    let error = apply(
        &store,
        &id(RUN_A),
        Command::Interrupt {
            text: None,
            stage: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), Some("worker_control_unavailable"));

    let mut blocked = run(RUN_A, Status::Blocked);
    blocked.channel = ControlChannel::Available {
        steerable: true,
        live_turn: false,
    };
    store.seed(&scope(), blocked);
    let error = apply(
        &store,
        &id(RUN_A),
        Command::Steer {
            text: "hello".to_owned(),
            stage: None,
            interrupt: false,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), Some("use_answer_endpoint"));
    let error = apply(
        &store,
        &id(RUN_A),
        Command::Interrupt {
            text: None,
            stage: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), Some("no_live_turn"));
    let error = apply(
        &store,
        &id(RUN_A),
        Command::Steer {
            text: "hello".to_owned(),
            stage: None,
            interrupt: false,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(&error), Some("use_answer_endpoint"));

    let mut idle = run(RUN_A, Status::Running);
    idle.channel = ControlChannel::Available {
        steerable: true,
        live_turn: false,
    };
    store.seed(&scope(), idle);
    let pending = apply(
        &store,
        &id(RUN_A),
        Command::Steer {
            text: "hello".to_owned(),
            stage: None,
            interrupt: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        pending.result,
        ResultKind::Control(Acknowledgement {
            outcome: ControlOutcome::Pending,
            stage: None,
        })
    );

    store.seed(&scope(), live(RUN_A));
    let delivered = apply(
        &store,
        &id(RUN_A),
        Command::Steer {
            text: "hello".to_owned(),
            stage: Some("build@1".to_owned()),
            interrupt: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        delivered.result,
        ResultKind::Control(Acknowledgement {
            outcome: ControlOutcome::Delivered,
            stage: Some("build@1".to_owned()),
        })
    );
}

#[tokio::test]
async fn start_approve_and_deny_enforce_state_and_actor_rules() {
    let store = FakeStore::default();
    store.seed(&scope(), run(RUN_A, Status::Submitted));
    let started = apply(&store, &id(RUN_A), Command::Start { resume: false })
        .await
        .unwrap();
    assert_eq!(started.run.status, Status::Runnable);
    let error = apply(&store, &id(RUN_A), Command::Start { resume: false })
        .await
        .unwrap_err();
    assert_eq!(
        detail(&error),
        "start has already been requested for this run"
    );
    let error = apply(&store, &id(RUN_A), Command::Approve)
        .await
        .unwrap_err();
    assert_eq!(detail(&error), "Run is not pending approval.");

    let mut child = run(RUN_B, Status::Submitted);
    child.parent_id = Some(id(RUN_A));
    store.seed(&scope(), child);
    let worker = Actor::worker(id(RUN_A));
    let pending = execute(
        &store,
        &scope(),
        &id(RUN_B),
        &worker,
        Command::Start { resume: false },
        None,
    )
    .await
    .unwrap();
    assert_eq!(pending.run.status, Status::PendingApproval);
    let approved = apply(&store, &id(RUN_B), Command::Approve).await.unwrap();
    assert_eq!(approved.run.status, Status::Runnable);

    store.seed(&scope(), run(RUN_C, Status::PendingApproval));
    let denied = apply(
        &store,
        &id(RUN_C),
        Command::Deny {
            reason: Some("  Not approved for execution  ".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(denied.run.status.kind(), "failed");
    assert_eq!(
        denied.run.failure_reason.as_deref(),
        Some("Not approved for execution")
    );
    let error = apply(&store, &id(RUN_C), Command::Deny { reason: None })
        .await
        .unwrap_err();
    assert_eq!(detail(&error), "Run is not pending approval.");

    store.seed(&scope(), run(RUN_FOREIGN, Status::Succeeded));
    let error = apply(&store, &id(RUN_FOREIGN), Command::Start { resume: true })
        .await
        .unwrap_err();
    assert_eq!(detail(&error), "cannot resume run: status is succeeded");
}

#[tokio::test]
async fn pause_and_unpause_restore_prior_status_after_restart() {
    let store = FakeStore::default();
    store.seed(&scope(), live(RUN_A));
    let paused = apply(&store, &id(RUN_A), Command::Pause).await.unwrap();
    assert_eq!(paused.run.status.kind(), "paused");
    let restored = FakeStore {
        runs: Arc::clone(&store.runs),
        ..FakeStore::default()
    };
    let persisted = restored.get_sync(&scope(), &id(RUN_A)).unwrap();
    assert_eq!(persisted.status.kind(), "paused");
    let unpaused = apply(&restored, &id(RUN_A), Command::Unpause)
        .await
        .unwrap();
    assert_eq!(unpaused.run.status, Status::Running);
    let error = apply(&restored, &id(RUN_A), Command::Unpause)
        .await
        .unwrap_err();
    assert_eq!(detail(&error), "Run is not paused.");

    restored.seed(&scope(), run(RUN_B, Status::Submitted));
    let error = apply(&restored, &id(RUN_B), Command::Pause)
        .await
        .unwrap_err();
    assert_eq!(detail(&error), "Run is not pausable.");
}

#[tokio::test]
async fn retry_copies_terminal_source_without_changing_it() {
    let store = FakeStore::default();
    store.seed(
        &scope(),
        run(
            RUN_A,
            Status::Failed {
                reason: Some("failed".to_owned()),
            },
        ),
    );
    let applied = apply(&store, &id(RUN_A), Command::Retry { new_id: id(RUN_B) })
        .await
        .unwrap();
    let inserted = applied.inserted.unwrap();
    assert_eq!(inserted.retried_from, Some(id(RUN_A)));
    assert_eq!(inserted.status, Status::Runnable);
    assert_eq!(
        store.get_sync(&scope(), &id(RUN_A)).unwrap().status.kind(),
        "failed"
    );
    assert_eq!(
        store.get_sync(&scope(), &id(RUN_B)).unwrap().retried_from,
        Some(id(RUN_A))
    );

    store.seed(&scope(), live(RUN_C));
    let error = apply(&store, &id(RUN_C), Command::Retry { new_id: id(RUN_B) })
        .await
        .unwrap_err();
    assert!(detail(&error).contains("must be terminal"));
}

#[tokio::test]
async fn fork_preserves_source_and_rewind_supersedes_it() {
    let store = FakeStore::default();
    store.seed(&scope(), checkpoints(RUN_A, Status::Running));
    let forked = apply(
        &store,
        &id(RUN_A),
        Command::Fork {
            new_id: id(RUN_B),
            target: Some(ForkTarget::SpecificVisit("build".to_owned(), 1)),
        },
    )
    .await
    .unwrap();
    let inserted = forked.inserted.unwrap();
    assert_eq!(inserted.timeline.entries.len(), 1);
    assert_eq!(
        inserted.timeline.forked_from.unwrap().source_run_id,
        id(RUN_A)
    );
    assert_eq!(
        store
            .get_sync(&scope(), &id(RUN_A))
            .unwrap()
            .timeline
            .entries
            .len(),
        3
    );
    let ResultKind::Lineage(lineage) = forked.result else {
        panic!("expected lineage")
    };
    assert_eq!(lineage.target, "@1");
    assert_eq!(lineage.checkpoint_sha, "sha-1");
    assert_eq!(lineage.archived, None);

    store.seed(&scope(), checkpoints(RUN_C, Status::Succeeded));
    let rewound = apply(
        &store,
        &id(RUN_C),
        Command::Rewind {
            new_id: id(RUN_FOREIGN),
            target: None,
        },
    )
    .await
    .unwrap();
    assert!(rewound.run.archived);
    assert_eq!(rewound.run.superseded_by, Some(id(RUN_FOREIGN)));
    let ResultKind::Lineage(lineage) = rewound.result else {
        panic!("expected lineage")
    };
    assert_eq!(lineage.archived, Some(true));
    let error = apply(
        &store,
        &id(RUN_C),
        Command::Fork {
            new_id: id(RUN_B),
            target: None,
        },
    )
    .await
    .unwrap_err();
    assert!(detail(&error).contains("is archived"));
}

#[tokio::test]
async fn rewind_archive_failure_keeps_new_run_and_reports_partial_success() {
    let store = FakeStore::default();
    store.seed(&scope(), checkpoints(RUN_A, Status::Succeeded));
    store.fail_archive("archive unavailable");
    let error = apply(
        &store,
        &id(RUN_A),
        Command::Rewind {
            new_id: id(RUN_B),
            target: None,
        },
    )
    .await
    .unwrap_err();
    let ControlError::ArchiveFailed { applied, detail } = error else {
        panic!("expected archive failure")
    };
    assert_eq!(detail, "archive unavailable");
    assert!(applied.inserted.is_some());
    assert!(!store.get_sync(&scope(), &id(RUN_A)).unwrap().archived);
    assert!(store.get_sync(&scope(), &id(RUN_B)).is_ok());
}

#[tokio::test]
async fn timeline_and_question_reads_are_scoped_and_paginated() {
    let store = FakeStore::default();
    let mut seeded = checkpoints(RUN_A, Status::Blocked);
    seeded.questions = vec![
        question(QuestionType::YesNo),
        question(QuestionType::Freeform),
    ];
    seeded.questions[1].id = "q-002".parse().unwrap();
    store.seed(&scope(), seeded);
    let timeline = get_timeline(&store, &scope(), &id(RUN_A), &actor())
        .await
        .unwrap();
    assert_eq!(timeline.entries.len(), 3);
    assert_eq!(timeline.entries[1].ordinal, 2);
    let page = list_questions(&store, &scope(), &id(RUN_A), &actor(), 1, 1)
        .await
        .unwrap();
    assert_eq!(page.data.len(), 1);
    assert_eq!(page.data[0].id.as_str(), "q-002");
    assert!(!page.has_more);
    let clamped = list_questions(&store, &scope(), &id(RUN_A), &actor(), 500, 0)
        .await
        .unwrap();
    assert_eq!(clamped.data.len(), 2);
    let error = get_timeline(
        &store,
        &Scope::new("org", "other").unwrap(),
        &id(RUN_A),
        &actor(),
    )
    .await
    .unwrap_err();
    assert_eq!(error, ControlError::NotFound);
}

#[test]
fn answer_validation_matches_question_type_and_options() {
    let yes_no = question(QuestionType::YesNo);
    assert!(validate_answer(&yes_no, &Answer::Yes).is_ok());
    assert!(validate_answer(&yes_no, &Answer::No).is_ok());
    assert_eq!(
        validate_answer(&yes_no, &Answer::Text("yes".to_owned()))
            .unwrap_err()
            .to_string(),
        "Answer does not match question type."
    );
    let multiple = question(QuestionType::MultipleChoice);
    assert!(validate_answer(&multiple, &Answer::Selected("option_a".to_owned())).is_ok());
    assert_eq!(
        validate_answer(&multiple, &Answer::Selected("bogus".to_owned()))
            .unwrap_err()
            .to_string(),
        "Invalid option key."
    );
    let multi = question(QuestionType::MultiSelect);
    assert!(
        validate_answer(
            &multi,
            &Answer::MultiSelected(vec!["option_a".to_owned(), "option_b".to_owned()])
        )
        .is_ok()
    );
    assert!(validate_answer(&multi, &Answer::MultiSelected(vec!["bogus".to_owned()])).is_err());
    let freeform = question(QuestionType::Freeform);
    assert!(validate_answer(&freeform, &Answer::Text("answer".to_owned())).is_ok());
    assert!(validate_answer(&freeform, &Answer::Text("  ".to_owned())).is_err());
    assert!(validate_answer(&yes_no, &Answer::Timeout).is_ok());
    assert_eq!(
        validate_answer(&yes_no, &Answer::Selected("bogus".to_owned()))
            .unwrap_err()
            .to_string(),
        "Invalid option key."
    );
}

#[tokio::test]
async fn duplicate_answers_fan_in_to_one_application() {
    let store = FakeStore::default();
    let mut seeded = run(RUN_A, Status::Blocked);
    seeded.questions = vec![question(QuestionType::YesNo)];
    store.seed(&scope(), seeded);
    let command = || Command::Answer {
        question: "q-001".parse().unwrap(),
        answer: Answer::Yes,
    };
    let run_id = id(RUN_A);
    let (first, second) = tokio::join!(
        apply(&store, &run_id, command()),
        apply(&store, &run_id, command())
    );
    assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
    let error = first.err().or_else(|| second.err()).unwrap();
    assert_eq!(
        detail(&error),
        "Question no longer exists or was already answered."
    );
    assert_eq!(store.answers.load(Ordering::SeqCst), 1);
    assert!(
        store
            .get_sync(&scope(), &id(RUN_A))
            .unwrap()
            .questions
            .is_empty()
    );
}

#[tokio::test]
async fn archived_answer_is_rejected_before_question_lookup() {
    let store = FakeStore::default();
    let mut seeded = run(RUN_A, Status::Blocked);
    seeded.archived = true;
    store.seed(&scope(), seeded);
    let error = apply(
        &store,
        &id(RUN_A),
        Command::Answer {
            question: "missing".parse().unwrap(),
            answer: Answer::Yes,
        },
    )
    .await
    .unwrap_err();
    assert!(detail(&error).contains("is archived"));
}

#[tokio::test]
async fn worker_tokens_cannot_control_an_unrelated_run() {
    let store = FakeStore::default();
    store.seed(&scope(), live(RUN_A));
    store.seed(&scope(), live(RUN_B));
    let worker = Actor::worker(id(RUN_A));
    let error = execute(&store, &scope(), &id(RUN_B), &worker, Command::Cancel, None)
        .await
        .unwrap_err();
    assert_eq!(error, ControlError::NotFound);
    assert_eq!(
        store.get_sync(&scope(), &id(RUN_B)).unwrap().status,
        Status::Running
    );

    let mut child = run(RUN_C, Status::Submitted);
    child.parent_id = Some(id(RUN_A));
    store.seed(&scope(), child);
    let started = execute(
        &store,
        &scope(),
        &id(RUN_C),
        &worker,
        Command::Start { resume: false },
        None,
    )
    .await
    .unwrap();
    assert_eq!(started.run.status, Status::PendingApproval);
}

#[tokio::test]
async fn competing_pauses_fan_in_to_one_commit() {
    let store = FakeStore::default();
    let mut seeded = live(RUN_A);
    seeded.status = Status::Blocked;
    store.seed(&scope(), seeded);
    let run_id = id(RUN_A);
    let (first, second) = tokio::join!(
        apply(&store, &run_id, Command::Pause),
        apply(&store, &run_id, Command::Pause)
    );
    assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
    let error = first.err().or_else(|| second.err()).unwrap();
    assert_eq!(detail(&error), "Run is not pausable.");
    assert_eq!(
        store.get_sync(&scope(), &run_id).unwrap().status.kind(),
        "paused"
    );
}

#[tokio::test]
async fn worker_tokens_cannot_use_user_only_operations_on_their_own_run() {
    let worker = Actor::worker(id(RUN_A));
    let cases = [
        (Status::PendingApproval, Command::Approve),
        (Status::PendingApproval, Command::Deny { reason: None }),
        (Status::Blocked, Command::Pause),
        (
            Status::Paused {
                prior: Box::new(Status::Blocked),
            },
            Command::Unpause,
        ),
    ];
    for (status, command) in cases {
        let store = FakeStore::default();
        store.seed(&scope(), run(RUN_A, status.clone()));
        let error = execute(&store, &scope(), &id(RUN_A), &worker, command.clone(), None)
            .await
            .unwrap_err();
        assert_eq!(error, ControlError::UserRequired, "{command:?}");
        assert_eq!(store.get_sync(&scope(), &id(RUN_A)).unwrap().status, status);
        assert!(apply(&store, &id(RUN_A), command).await.is_ok());
    }
    let store = FakeStore::default();
    store.seed(&scope(), checkpoints(RUN_A, Status::Running));
    let error = get_timeline(&store, &scope(), &id(RUN_A), &worker)
        .await
        .unwrap_err();
    assert_eq!(error, ControlError::UserRequired);
}

#[tokio::test]
async fn cancel_refuses_removal_and_supersedes_a_pending_pause() {
    let store = FakeStore::default();
    store.seed(&scope(), run(RUN_A, Status::Removing));
    let error = apply(&store, &id(RUN_A), Command::Cancel)
        .await
        .unwrap_err();
    assert_eq!(detail(&error), "Run is not cancellable.");

    let mut pausing = live(RUN_A);
    pausing.pending_control = Some(ControlKind::Pause);
    store.seed(&scope(), pausing);
    let applied = apply(&store, &id(RUN_A), Command::Cancel).await.unwrap();
    assert_eq!(applied.result, ResultKind::Accepted);
    assert_eq!(applied.run.pending_control, Some(ControlKind::Cancel));
}

#[tokio::test]
async fn control_input_is_validated_before_the_run_is_loaded() {
    let store = FakeStore::default();
    let refused = |command| {
        let store = store.clone();
        async move { apply(&store, &id(RUN_A), command).await.unwrap_err() }
    };
    let steer = |text: &str, interrupt| Command::Steer {
        text: text.to_owned(),
        stage: None,
        interrupt,
    };
    assert_eq!(
        detail(&refused(steer(" ", false)).await),
        "Steer text must not be empty."
    );
    assert_eq!(
        detail(&refused(steer(" ", true)).await),
        "Steer text must not be empty."
    );
    let both = Command::Interrupt {
        text: Some(" ".to_owned()),
        stage: Some(" ".to_owned()),
    };
    assert_eq!(
        detail(&refused(both).await),
        "Interrupt stage must not be empty."
    );
    assert_eq!(
        refused(steer(&"é".repeat(MAX_TEXT_CHARS), false)).await,
        ControlError::NotFound
    );
    assert!(matches!(
        refused(steer(&"é".repeat(MAX_TEXT_CHARS + 1), false)).await,
        ControlError::Invalid { .. }
    ));
}
