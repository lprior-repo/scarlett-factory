use std::error::Error;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use scarlett_runtime::stream::session_work::{
    AdmissionError, CancelFlag, DrainReport, JoinFailureKind, TurnSupervisorFailure,
    TurnWorkCompletion, TurnWorkConfig, bounded_turn_work,
};
use tokio::task::JoinHandle;

fn cancel_flag() -> CancelFlag {
    Arc::new(AtomicBool::new(false))
}

async fn pass_barrier(barrier: Arc<Barrier>) -> Result<(), Box<dyn Error>> {
    tokio::task::spawn_blocking(move || {
        barrier.wait();
    })
    .await
    .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(())
}

async fn join_supervisor(
    supervisor: JoinHandle<Result<DrainReport, TurnSupervisorFailure>>,
) -> Result<DrainReport, Box<dyn Error>> {
    let result = supervisor
        .await
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(result?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_capacity_counts_queued_and_running_work_when_closing_then_both_drain()
-> Result<(), Box<dyn Error>> {
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let worker_entered = Arc::clone(&entered);
    let worker_release = Arc::clone(&release);
    let config = TurnWorkConfig::new(2, 1)?;
    let (admission, supervisor) =
        bounded_turn_work(config, move |value: usize, cancellation: CancelFlag| {
            worker_entered.wait();
            worker_release.wait();
            if cancellation.load(Ordering::Acquire) {
                Err("cancelled")
            } else {
                Ok(value)
            }
        })?;
    let supervisor = tokio::spawn(supervisor.run());
    let running_cancellation = cancel_flag();
    let running = admission.try_submit(7, Arc::clone(&running_cancellation))?;
    pass_barrier(entered).await?;
    let queued_cancellation = cancel_flag();
    let queued = admission.try_submit(8, Arc::clone(&queued_cancellation))?;
    assert!(matches!(
        admission.try_submit(9, cancel_flag()),
        Err(AdmissionError::Full)
    ));
    admission.close();
    assert!(matches!(
        admission.try_submit(10, cancel_flag()),
        Err(AdmissionError::Closing)
    ));
    admission.wait_for_shutdown_started().await?;
    assert!(running_cancellation.load(Ordering::Acquire));
    assert!(queued_cancellation.load(Ordering::Acquire));
    pass_barrier(release).await?;
    assert_eq!(
        running.finished().await?,
        TurnWorkCompletion::Completed(Err("cancelled"))
    );
    assert_eq!(
        queued.finished().await?,
        TurnWorkCompletion::CancelledBeforeStart
    );
    let report = join_supervisor(supervisor).await?;
    assert_eq!(report.accepted, 2);
    assert_eq!(report.completed, 1);
    assert_eq!(report.failed, 1);
    assert_eq!(report.cancelled, 1);
    assert_eq!(report.remaining, 0);
    Ok(())
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_queued_work_when_shutdown_precedes_supervision_then_it_is_cancelled_without_running()
-> Result<(), Box<dyn Error>> {
    let executions = Arc::new(AtomicUsize::new(0));
    let worker_executions = Arc::clone(&executions);
    let config = TurnWorkConfig::new(2, 1)?;
    let (admission, supervisor) =
        bounded_turn_work(config, move |value: usize, _cancellation: CancelFlag| {
            worker_executions.fetch_add(1, Ordering::Relaxed);
            Ok::<usize, ()>(value)
        })?;
    let cancellation = cancel_flag();
    let accepted = admission.try_submit(11, Arc::clone(&cancellation))?;
    admission.close();
    assert!(matches!(
        admission.try_submit(12, cancel_flag()),
        Err(AdmissionError::Closing)
    ));
    let report = supervisor.run().await?;
    admission.wait_for_shutdown_started().await?;
    assert_eq!(
        accepted.finished().await?,
        TurnWorkCompletion::CancelledBeforeStart
    );
    assert!(cancellation.load(Ordering::Acquire));
    assert_eq!(executions.load(Ordering::Relaxed), 0);
    assert_eq!(report.accepted, 1);
    assert_eq!(report.cancelled, 1);
    assert_eq!(report.completed, 0);
    assert_eq!(report.remaining, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_two_worker_slots_when_two_finite_jobs_are_admitted_then_both_finish()
-> Result<(), Box<dyn Error>> {
    let rendezvous = Arc::new(Barrier::new(3));
    let worker_rendezvous = Arc::clone(&rendezvous);
    let config = TurnWorkConfig::new(2, 2)?;
    let (admission, supervisor) =
        bounded_turn_work(config, move |value: usize, _cancellation: CancelFlag| {
            worker_rendezvous.wait();
            Ok::<usize, ()>(value)
        })?;
    let supervisor = tokio::spawn(supervisor.run());
    let first = admission.try_submit(17, cancel_flag())?;
    let second = admission.try_submit(23, cancel_flag())?;
    pass_barrier(rendezvous).await?;
    let (first_finished, second_finished) = tokio::join!(first.finished(), second.finished());
    assert_eq!(first_finished?, TurnWorkCompletion::Completed(Ok(17)));
    assert_eq!(second_finished?, TurnWorkCompletion::Completed(Ok(23)));
    admission.close();
    let report = join_supervisor(supervisor).await?;
    admission.wait_for_shutdown_started().await?;
    assert_eq!(report.accepted, 2);
    assert_eq!(report.completed, 2);
    assert_eq!(report.failed, 0);
    assert_eq!(report.cancelled, 0);
    assert_eq!(report.remaining, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_panicking_worker_when_it_joins_then_siblings_are_cancelled_and_the_drain_fails()
-> Result<(), Box<dyn Error>> {
    let entered = Arc::new(Barrier::new(3));
    let release = Arc::new(Barrier::new(2));
    let worker_entered = Arc::clone(&entered);
    let sibling_release = Arc::clone(&release);
    let config = TurnWorkConfig::new(2, 2)?;
    let (admission, supervisor) = bounded_turn_work(config, move |value: usize, _: CancelFlag| {
        worker_entered.wait();
        if value == 1 {
            #[allow(clippy::panic)]
            {
                panic!("worker {value} failed");
            }
        }
        sibling_release.wait();
        Ok::<usize, ()>(value)
    })?;
    let supervisor = tokio::spawn(supervisor.run());
    let panicking = admission.try_submit(1, cancel_flag())?;
    let sibling_cancellation = cancel_flag();
    let sibling = admission.try_submit(2, Arc::clone(&sibling_cancellation))?;
    pass_barrier(entered).await?;
    assert_eq!(
        panicking.finished().await?,
        TurnWorkCompletion::JoinFailure(JoinFailureKind::Panicked)
    );
    admission.wait_for_shutdown_started().await?;
    assert!(sibling_cancellation.load(Ordering::Acquire));
    assert!(matches!(
        admission.try_submit(3, cancel_flag()),
        Err(AdmissionError::Closing)
    ));
    pass_barrier(release).await?;
    assert_eq!(
        sibling.finished().await?,
        TurnWorkCompletion::Completed(Ok(2))
    );
    let failure = match supervisor
        .await
        .map_err(|error| io::Error::other(error.to_string()))?
    {
        Ok(report) => {
            return Err(format!("a panicked worker must fail the drain, got {report:?}").into());
        }
        Err(failure) => failure,
    };
    assert_eq!(failure.join_errors.len(), 1);
    assert_eq!(failure.report.panicked, 1);
    assert_eq!(failure.report.completed, 1);
    assert_eq!(failure.report.remaining, 0);
    Ok(())
}
