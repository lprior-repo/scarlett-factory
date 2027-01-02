use std::{collections::BTreeMap, path::Path, process::Stdio, time::Duration};

use rustix::process::{Pid, Signal, kill_process};
use scarlett_flow::{Event, engine::Target};
use scarlett_runtime::flow::owner;
use serde_json::json;
use sqlx::{ConnectOptions, PgPool};
use tokio::{
    process::{Child, Command},
    time::{Instant, sleep},
};
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "parallel-limit";
const LIMIT: usize = 2;
const SAMPLE: Duration = Duration::from_millis(20);
const START: Duration = Duration::from_secs(45);
const FINISH: Duration = Duration::from_secs(90);
const KILL_OVERLAP: Duration = Duration::from_millis(500);
const SIGNAL_SEEN: Duration = Duration::from_secs(12);

fn spawn(pool: &PgPool, args: &[&str]) -> Test<Child> {
    Ok(Command::new(env!("CARGO_BIN_EXE_scarlett-flow"))
        .env_clear()
        .env(
            "DATABASE_URL",
            pool.connect_options().to_url_lossy().as_str(),
        )
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?)
}

fn server(pool: &PgPool, name: &str) -> Test<Child> {
    spawn(pool, &["serve", "--owner", name, "--machine", name])
}

fn worker(pool: &PgPool, root: &Path, machine: &str, name: &str) -> Test<Child> {
    let root = root.join(machine);
    let root = root.to_str().ok_or("root path")?;
    spawn(
        pool,
        &[
            "worker",
            "--owner",
            name,
            "--machine",
            machine,
            "--root",
            root,
            "--jobs",
            "16",
        ],
    )
}

fn nap(seconds: &str) -> String {
    format!("{seconds}{:07}", std::process::id())
}

fn source(items: usize, limit: usize, command: &str, node: &str, group: &str) -> String {
    let list: Vec<_> = (0..items).collect();
    format!(
        "entry: each\nfinish: joined\nnodes:\n  each:\n    run: '{command}'\n{node}    for_each: {{items: {list:?}, parallel: true, max_parallel: {limit}{group}, until: joined}}\n    next: joined\n  joined: {{step: noop}}\n"
    )
}

fn stubborn(nap: &str) -> String {
    format!("trap \"\" TERM; sleep {nap}; true")
}

fn sleeping(nap: &str) -> Test<usize> {
    let wanted = format!("sleep\0{nap}\0");
    let mut count = 0;
    for entry in std::fs::read_dir("/proc")? {
        let path = entry?.path().join("cmdline");
        if std::fs::read(path).is_ok_and(|line| line == wanted.as_bytes()) {
            count += 1;
        }
    }
    Ok(count)
}

async fn until_sleeping(nap: &str, wanted: usize, deadline: Duration) -> Test<Duration> {
    let begun = Instant::now();
    while sleeping(nap)? != wanted {
        if begun.elapsed() > deadline {
            return Err(format!("never reached {wanted} live processes").into());
        }
        sleep(SAMPLE).await;
    }
    Ok(begun.elapsed())
}

async fn live_steps(pool: &PgPool) -> Test<BTreeMap<Uuid, i64>> {
    let rows: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT run_id, count(*) FROM flow.step
         WHERE queue='sandbox' AND state IN ('queued','running') GROUP BY run_id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

async fn status(pool: &PgPool, run: Uuid) -> Test<String> {
    Ok(
        sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id=$1")
            .bind(run)
            .fetch_one(pool)
            .await?,
    )
}

async fn until_closed(pool: &PgPool, run: Uuid) -> Test<String> {
    let begun = Instant::now();
    loop {
        let status = status(pool, run).await?;
        if status != "running" {
            return Ok(status);
        }
        if begun.elapsed() > FINISH {
            return Err("run did not finish".into());
        }
        sleep(SAMPLE).await;
    }
}

#[derive(Clone, Copy, Default)]
struct Peak {
    steps: i64,
    processes: usize,
    over: Duration,
}

async fn observe(pool: &PgPool, runs: &[(Uuid, String)]) -> Test<Vec<Peak>> {
    let mut peaks = vec![Peak::default(); runs.len()];
    let mut exceeded: Vec<Option<Instant>> = vec![None; runs.len()];
    let begun = Instant::now();
    loop {
        let open: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE status='running'")
            .fetch_one(pool)
            .await?;
        let live = live_steps(pool).await?;
        for ((peak, since), (run, nap)) in peaks.iter_mut().zip(&mut exceeded).zip(runs) {
            let processes = sleeping(nap)?;
            peak.steps = peak.steps.max(live.get(run).copied().unwrap_or(0));
            peak.processes = peak.processes.max(processes);
            if processes > LIMIT {
                peak.over = peak
                    .over
                    .max(since.get_or_insert_with(Instant::now).elapsed());
            } else {
                *since = None;
            }
        }
        if open == 0 {
            return Ok(peaks);
        }
        if begun.elapsed() > FINISH {
            return Err("runs did not finish".into());
        }
        sleep(SAMPLE).await;
    }
}

fn signal(process: &Child, signal: Signal) -> Test {
    let raw = i32::try_from(process.id().ok_or("worker exited")?)?;
    kill_process(Pid::from_raw(raw).ok_or("worker pid")?, signal)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn two_servers_and_two_workers_keep_every_run_at_its_max_parallel() -> Test {
    let db = super::blank_fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let files = tempfile::tempdir()?;
    let starts = (0..9).map(|index| async move {
        let limit = if index == 8 { 6 } else { LIMIT };
        let nap = nap(&format!("1.5{index}"));
        let text = source(6, limit, &format!("exec sleep {nap}"), "", "");
        owner::start_yaml(pool, PROJECT, &nap, &text, json!({}))
            .await
            .map(|run| (run, nap))
    });
    let runs = futures::future::try_join_all(starts).await?;
    let _children = [
        server(pool, "server-a")?,
        server(pool, "server-b")?,
        worker(pool, files.path(), "machine-a", "worker-a")?,
        worker(pool, files.path(), "machine-b", "worker-b")?,
    ];
    let peaks = observe(pool, &runs).await?;
    let (wide, limited) = peaks.split_last().ok_or("no runs")?;
    for peak in limited {
        assert_eq!((peak.steps, peak.processes), (2, LIMIT));
    }
    assert!(wide.processes > LIMIT, "the workers had no spare capacity");
    for (run, _) in &runs {
        assert_eq!(status(pool, *run).await?, "success");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn killed_worker_keeps_both_places_until_its_lease_expires() -> Test {
    let db = super::blank_fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let files = tempfile::tempdir()?;
    let nap = nap("4.6");
    let text = source(4, LIMIT, &format!("exec sleep {nap}"), "", "");
    let run = owner::start_yaml(pool, PROJECT, "crash", &text, json!({})).await?;
    let _servers = [server(pool, "server-a")?, server(pool, "server-b")?];
    let mut first = worker(pool, files.path(), "machine-a", "first")?;
    until_sleeping(&nap, LIMIT, START).await?;
    first.kill().await?;
    sqlx::query(
        "UPDATE flow.step SET claim_until=clock_timestamp()+interval '5 seconds'
         WHERE run_id=$1 AND claimed_by='first'",
    )
    .bind(run)
    .execute(pool)
    .await?;
    let _second = worker(pool, files.path(), "machine-a", "second")?;
    let mut held = 0;
    loop {
        let (owned, others, expired): (i64, i64, bool) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE claimed_by='first'),
                    count(*) FILTER (WHERE claimed_by IS DISTINCT FROM 'first'),
                    coalesce(bool_or(claim_until <= clock_timestamp()), true)
             FROM flow.step WHERE run_id=$1 AND queue='sandbox'",
        )
        .bind(run)
        .fetch_one(pool)
        .await?;
        if expired {
            break;
        }
        assert_eq!((owned, others), (2, 0));
        held += 1;
        sleep(SAMPLE).await;
    }
    assert!(held > 20, "the lease was sampled only {held} times");
    let peaks = observe(pool, &[(run, nap)]).await?;
    for peak in &peaks {
        assert_eq!((peak.steps, peak.processes), (2, LIMIT));
    }
    let mut claims: Vec<i64> =
        sqlx::query_scalar("SELECT claim_no FROM flow.step WHERE run_id=$1 AND queue='sandbox'")
            .bind(run)
            .fetch_all(pool)
            .await?;
    claims.sort_unstable();
    assert_eq!(claims, [1, 1, 2, 2]);
    assert_eq!(status(pool, run).await?, "success");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_by_the_second_server_keeps_the_limit() -> Test {
    let db = super::blank_fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let files = tempfile::tempdir()?;
    let nap = nap("1.8");
    let text = source(8, LIMIT, &format!("exec sleep {nap}"), "", "");
    let run = owner::start_yaml(pool, PROJECT, "takeover", &text, json!({})).await?;
    let mut first = server(pool, "server-a")?;
    let _worker = worker(pool, files.path(), "machine-a", "worker-a")?;
    until_sleeping(&nap, LIMIT, START).await?;
    let _second = server(pool, "server-b")?;
    first.kill().await?;
    for peak in observe(pool, &[(run, nap)]).await? {
        assert_eq!((peak.steps, peak.processes), (2, LIMIT));
    }
    let state: (String, Option<String>, i64) = sqlx::query_as(
        "SELECT r.status, h.lease_owner, (SELECT count(*) FROM flow.step s
                WHERE s.run_id=r.run_id AND s.queue='sandbox' AND s.claim_no=1)
         FROM flow.run r JOIN flow.shard h USING (shard) WHERE r.run_id=$1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(state, ("success".into(), Some("server-b".into()), 8));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn timed_out_items_stop_before_their_places_are_reused() -> Test {
    let db = super::blank_fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let files = tempfile::tempdir()?;
    let nap = nap("25.7");
    let node = "    budget: {timeout: 3s}\n    tolerates_failure: true\n";
    let text = source(6, LIMIT, &stubborn(&nap), node, ", fail_fast: false");
    let run = owner::start_yaml(pool, PROJECT, "timeout", &text, json!({})).await?;
    let _children = [
        server(pool, "server-a")?,
        server(pool, "server-b")?,
        worker(pool, files.path(), "machine-a", "worker-a")?,
    ];
    let peaks = observe(pool, &[(run, nap.clone())]).await?;
    let gone = until_sleeping(&nap, 0, START).await?;
    for peak in &peaks {
        eprintln!(
            "timeout: steps {} processes {} over the limit for {:?}, all gone {gone:?} after the run closed",
            peak.steps, peak.processes, peak.over
        );
        assert_eq!(peak.steps, 2);
        assert!(peak.processes >= LIMIT);
        assert!(peak.over <= KILL_OVERLAP);
    }
    assert!(gone <= KILL_OVERLAP);
    let steps: Vec<(String, i64)> =
        sqlx::query_as("SELECT state,claim_no FROM flow.step WHERE run_id=$1 AND queue='sandbox'")
            .bind(run)
            .fetch_all(pool)
            .await?;
    assert_eq!(steps, vec![("dropped".to_owned(), 1); 6]);
    Ok(())
}

async fn stopped_by(event: Event, seconds: &str) -> Test {
    let db = super::blank_fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let files = tempfile::tempdir()?;
    let nap = nap(seconds);
    let text = source(6, LIMIT, &stubborn(&nap), "", "");
    let run = owner::start_yaml(pool, PROJECT, "stop", &text, json!({})).await?;
    let _children = [
        server(pool, "server-a")?,
        worker(pool, files.path(), "machine-a", "worker-a")?,
    ];
    until_sleeping(&nap, LIMIT, START).await?;
    let begun = Instant::now();
    assert!(owner::control(pool, PROJECT, run, "stop", &event).await?);
    assert_eq!(until_closed(pool, run).await?, "cancelled");
    let closing = begun.elapsed();
    let gone = until_sleeping(&nap, 0, START).await?;
    eprintln!("stop: closed after {closing:?}, processes gone {gone:?} later");
    assert!(closing <= SIGNAL_SEEN);
    assert!(gone <= KILL_OVERLAP);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancelled_run_closes_only_after_its_processes_stop() -> Test {
    stopped_by(Event::Cancel(Target::Root), "45.1").await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn killed_run_closes_only_after_its_processes_stop() -> Test {
    stopped_by(Event::Kill(Target::Root), "45.2").await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn frozen_worker_stops_its_processes_when_it_resumes_after_cancel_grace() -> Test {
    let db = super::blank_fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let files = tempfile::tempdir()?;
    let nap = nap("95.3");
    let text = source(2, LIMIT, &stubborn(&nap), "", "");
    let run = owner::start_yaml(pool, PROJECT, "grace", &text, json!({})).await?;
    let _server = server(pool, "server-a")?;
    let worker = worker(pool, files.path(), "machine-a", "worker-a")?;
    until_sleeping(&nap, LIMIT, START).await?;
    signal(&worker, Signal::STOP)?;
    sqlx::query(
        "UPDATE flow.step SET claim_until=clock_timestamp()+interval '5 minutes'
         WHERE run_id=$1 AND state='running'",
    )
    .bind(run)
    .execute(pool)
    .await?;
    let event = Event::Cancel(Target::Root);
    assert!(owner::control(pool, PROJECT, run, "stop", &event).await?);
    assert_eq!(until_closed(pool, run).await?, "cancelled");
    let frozen = sleeping(&nap)?;
    signal(&worker, Signal::CONT)?;
    let gone = until_sleeping(&nap, 0, START).await?;
    eprintln!("grace: {frozen} processes behind the frozen worker, gone {gone:?} after it resumed");
    assert_eq!(frozen, LIMIT);
    assert!(gone <= KILL_OVERLAP);
    Ok(())
}
