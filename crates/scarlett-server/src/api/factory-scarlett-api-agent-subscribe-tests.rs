use super::*;
#[tokio::test]
async fn deferred_runs_are_fifo_and_stale_completion_cannot_clear_handoff() {
    let key = ThreadKey::new(
        9931,
        "agent-handoff",
        Some("resource-handoff"),
        "thread-handoff",
    );
    let first = begin_thread_run(
        9931,
        "agent-handoff",
        Some("resource-handoff"),
        "thread-handoff",
        "run-handoff-first",
        "model-inherited",
    )
    .unwrap();
    let stale_identity = (first.run_id.clone(), first.epoch);
    let before = reserve_thread_work(
        9931,
        "agent-handoff",
        Some("resource-handoff"),
        "thread-handoff",
        "run-handoff-first",
        None,
        Some("model-rejected"),
        "signal-rejected",
    );
    assert!(matches!(before, Err(ThreadRunError::DuplicateRunId)));
    let second = reserve_thread_work(
        9931,
        "agent-handoff",
        Some("resource-handoff"),
        "thread-handoff",
        "run-handoff-second",
        Some("run-handoff-first"),
        None,
        "signal-second",
    )
    .unwrap();
    let third = reserve_thread_work(
        9931,
        "agent-handoff",
        Some("resource-handoff"),
        "thread-handoff",
        "run-handoff-third",
        Some("run-handoff-first"),
        None,
        "signal-third",
    )
    .unwrap();
    let second_reservation = match second {
        ThreadWorkAdmission::Deferred(reservation) => reservation,
        ThreadWorkAdmission::Immediate(_) => panic!("active thread must defer work"),
    };
    let third_reservation = match third {
        ThreadWorkAdmission::Deferred(reservation) => reservation,
        ThreadWorkAdmission::Immediate(_) => panic!("active thread must defer work"),
    };
    assert_eq!(second_reservation.new_run_id(), "run-handoff-second");
    assert_eq!(second_reservation.model(), "model-inherited");
    let second_wait = tokio::spawn(second_reservation.wait());
    let third_wait = tokio::spawn(third_reservation.wait());
    first.finish("completed");
    let second_guard = second_wait.await.unwrap().unwrap();
    assert_eq!(
        active_run_id_for(&key).as_deref(),
        Some("run-handoff-second")
    );
    handoff::complete(&key, &stale_identity.0, stale_identity.1);
    assert_eq!(
        active_run_id_for(&key).as_deref(),
        Some("run-handoff-second")
    );
    second_guard.finish("failed");
    let third_guard = third_wait.await.unwrap().unwrap();
    assert_eq!(
        active_run_id_for(&key).as_deref(),
        Some("run-handoff-third")
    );
    third_guard.finish("completed");
}

#[tokio::test]
async fn cancel_signal_queue_scoped_fifo() {
    let ids_to_cancel = vec![
        "signal-cancel-2".to_owned(),
        "signal-cancel-1".to_owned(),
        "message-id".to_owned(),
    ];
    let first = begin_thread_run(
        9934,
        "agent-signal-cancel",
        None,
        "thread-signal-cancel",
        "run-signal-cancel-first",
        "model-cancel",
    )
    .unwrap();
    let _message = reserve_thread_work(
        9934,
        "agent-signal-cancel",
        None,
        "thread-signal-cancel",
        "run-message-preserved",
        None,
        None,
        "message-id",
    )
    .unwrap();
    let signal_reservations = [
        ("run-signal-1", "signal-cancel-1"),
        ("run-signal-2", "signal-cancel-2"),
    ]
    .map(|(run_id, signal_id)| {
        reserve_thread_work(
            9934,
            "agent-signal-cancel",
            None,
            "thread-signal-cancel",
            run_id,
            None,
            None,
            signal_id,
        )
        .unwrap()
    });
    let wake_reservation = match reserve_thread_work(
        9934,
        "agent-signal-cancel",
        None,
        "thread-signal-cancel",
        "run-signal-wake",
        None,
        None,
        "signal-wake",
    )
    .unwrap()
    {
        ThreadWorkAdmission::Deferred(reservation) => reservation,
        ThreadWorkAdmission::Immediate(_) => panic!("active thread must defer work"),
    };
    let wake_waiter = tokio::spawn(wake_reservation.wait());
    let mut cancel_ids = ids_to_cancel.clone();
    cancel_ids.push("signal-wake".to_owned());
    assert_eq!(
        cancel_queued(
            9934,
            "agent-signal-cancel",
            None,
            "thread-signal-cancel",
            &cancel_ids,
        ),
        vec![
            "message-id",
            "signal-cancel-1",
            "signal-cancel-2",
            "signal-wake"
        ]
    );
    assert!(matches!(
        wake_waiter.await.unwrap(),
        Err(ThreadRunError::ReservationCanceled)
    ));
    let other_thread = begin_thread_run(
        9934,
        "agent-signal-cancel",
        None,
        "thread-signal-other",
        "run-signal-other",
        "model-cancel",
    )
    .unwrap();
    let _other_signal = reserve_thread_work(
        9934,
        "agent-signal-cancel",
        None,
        "thread-signal-other",
        "run-signal-other-queued",
        None,
        None,
        "signal-cancel-1",
    )
    .unwrap();
    assert_eq!(
        cancel_queued(
            9934,
            "agent-signal-cancel",
            None,
            "thread-signal-other",
            &ids_to_cancel,
        ),
        vec!["signal-cancel-1"]
    );
    drop(signal_reservations);
    drop(other_thread);
    drop(first);
}

#[tokio::test]
async fn dropping_deferred_reservation_cancels_queued_work() {
    let first = begin_thread_run(
        9932,
        "agent-cancel",
        None,
        "thread-cancel",
        "run-cancel-first",
        "model-cancel",
    )
    .unwrap();
    let canceled = reserve_thread_work(
        9932,
        "agent-cancel",
        None,
        "thread-cancel",
        "run-cancel-drop",
        None,
        None,
        "signal-canceled",
    )
    .unwrap();
    let surviving = reserve_thread_work(
        9932,
        "agent-cancel",
        None,
        "thread-cancel",
        "run-cancel-survive",
        None,
        None,
        "signal-survive",
    )
    .unwrap();
    drop(canceled);
    let reservation = match surviving {
        ThreadWorkAdmission::Deferred(reservation) => reservation,
        ThreadWorkAdmission::Immediate(_) => panic!("active thread must defer work"),
    };
    let waiter = tokio::spawn(reservation.wait());
    first.finish("completed");
    let next = waiter.await.unwrap().unwrap();
    assert_eq!(next.run_id, "run-cancel-survive");
    next.finish("completed");
}

#[tokio::test]
async fn run_lookup_scopes_agents_instances_and_rejects_ambiguous_targets() {
    let first = begin_thread_run(
        9941,
        "agent-lookup",
        Some("resource-one"),
        "thread-one",
        "shared-run-id",
        "model-one",
    )
    .unwrap();
    let second = begin_thread_run(
        9941,
        "agent-lookup",
        Some("resource-two"),
        "thread-two",
        "shared-run-id",
        "model-two",
    )
    .unwrap();
    assert!(matches!(
        resolve_active_thread_run(9941, "agent-lookup", "shared-run-id", None, None),
        Err(ThreadRunError::AmbiguousRunTarget)
    ));
    let target = resolve_active_thread_run(
        9941,
        "agent-lookup",
        "shared-run-id",
        Some("resource-one"),
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(target.thread_id, "thread-one");
    assert_eq!(target.model, "model-one");
    assert!(
        resolve_active_thread_run(9942, "agent-lookup", "shared-run-id", None, None)
            .unwrap()
            .is_none()
    );
    drop(first);
    drop(second);
}

#[tokio::test]
async fn reserve_checks_target_run_atomically_and_bounds_fifo() {
    let first = begin_thread_run(
        9933,
        "agent-bound",
        None,
        "thread-bound",
        "run-bound-first",
        "model-bound",
    )
    .unwrap();
    assert!(matches!(
        reserve_thread_work(
            9933,
            "agent-bound",
            None,
            "thread-bound",
            "run-bound-mismatch",
            Some("stale-run"),
            None,
            "signal-mismatch",
        ),
        Err(ThreadRunError::TargetRunMismatch { .. })
    ));
    let mut reservations = Vec::new();
    for index in 0..64 {
        let run_id = format!("run-bound-{index}");
        let admission = reserve_thread_work(
            9933,
            "agent-bound",
            None,
            "thread-bound",
            &run_id,
            Some("run-bound-first"),
            None,
            &run_id,
        )
        .unwrap();
        if let ThreadWorkAdmission::Deferred(reservation) = admission {
            reservations.push(reservation);
        } else {
            panic!("active thread must defer work");
        }
    }
    assert!(matches!(
        reserve_thread_work(
            9933,
            "agent-bound",
            None,
            "thread-bound",
            "run-bound-overflow",
            Some("run-bound-first"),
            None,
            "signal-overflow",
        ),
        Err(ThreadRunError::QueueFull)
    ));
    drop(reservations);
    drop(first);
}
