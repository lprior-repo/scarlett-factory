use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use std::time::Duration;

use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{projects, steps};
use scarlett_runtime::flow::steps::results;
use serde_json::json;
use sqlx::{PgPool, postgres::{PgConnectOptions, PgPoolOptions, PgSslMode}};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

const PROJECT: &str = "commit-ack-recovery";

async fn proxy_connection(client: TcpStream, upstream: String, cut: Arc<AtomicBool>, signal: Arc<tokio::sync::Mutex<Option<oneshot::Sender<()>>>>) {
    let Ok(server) = TcpStream::connect(&upstream).await else { return };
    let (mut client_read, mut client_write) = client.into_split();
    let (mut server_read, mut server_write) = server.into_split();
    let writes_record = Arc::new(AtomicBool::new(false));
    let marker = Arc::clone(&writes_record);
    let send = tokio::spawn(async move {
        let mut buf = [0u8; 8192];
        let mut tail = Vec::new();
        loop {
            let Ok(n) = client_read.read(&mut buf).await else { break };
            if n == 0 { break }
            tail.extend_from_slice(&buf[..n]);
            if tail.windows(b"INSERT INTO flow.record".len()).any(|w| w == b"INSERT INTO flow.record") {
                marker.store(true, Ordering::SeqCst);
            }
            if tail.len() > 64 { tail.drain(..tail.len() - 64); }
            if server_write.write_all(&buf[..n]).await.is_err() { break }
        }
        let _ = server_write.shutdown().await;
    });
    let mut header = [0u8; 5];
    while server_read.read_exact(&mut header).await.is_ok() {
        let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if !(4..=16 * 1024 * 1024).contains(&len) { break }
        let mut payload = vec![0; len - 4];
        if server_read.read_exact(&mut payload).await.is_err() { break }
        if header[0] == b'C' && payload == b"COMMIT\0" && writes_record.load(Ordering::SeqCst)
            && !cut.swap(true, Ordering::SeqCst) {
            if let Some(sender) = signal.lock().await.take() { let _ = sender.send(()); }
            let _ = client_write.shutdown().await;
            break;
        }
        if client_write.write_all(&header).await.is_err() || client_write.write_all(&payload).await.is_err() { break }
    }
    send.abort();
}

async fn fault_pool(db: &super::Db) -> Result<(PgPool, oneshot::Receiver<()>, tokio::task::JoinHandle<()>), sqlx::Error> {
    let base = db.admin_options.clone().database(&db.database);
    let upstream = format!("{}:{}", base.get_host(), base.get_port());
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(sqlx::Error::Io)?;
    let port = listener.local_addr().map_err(sqlx::Error::Io)?.port();
    let (tx, rx) = oneshot::channel();
    let signal = Arc::new(tokio::sync::Mutex::new(Some(tx)));
    let cut = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(proxy_connection(client, upstream.clone(), Arc::clone(&cut), Arc::clone(&signal)));
        }
    });
    let options: PgConnectOptions = base.host("127.0.0.1").port(port).ssl_mode(PgSslMode::Disable);
    let pool = PgPoolOptions::new().max_connections(2).acquire_timeout(Duration::from_secs(5)).connect_with(options).await?;
    Ok((pool, rx, task))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn committed_admission_with_lost_ack_recovers_without_duplicate_charge_or_dispatch() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, 7, 0)")
        .bind(PROJECT).execute(pool).await?;
    let source = "nodes:\n  score: {step: model, config: {prompt: score}, next: deliver}\n  deliver: {step: publish, config: {branch: release}}";
    let run = owner::start_yaml(pool, PROJECT, "paid", source, json!({})).await?;
    let (faulty, cut, proxy) = fault_pool(&db).await?;
    let mut first = Owner::new(faulty.clone(), "first".into(), "station".into(), StandardPolicy { model_cost: 7, approve_publish: true });
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE project_id=$1 AND run_id=$2")
        .bind(PROJECT).bind(run).fetch_one(pool).await?;
    assert!(first.claim(shard).await?);
    assert!(first.tick().await.is_err());
    tokio::time::timeout(Duration::from_secs(5), cut).await
        .map_err(|_| sqlx::Error::Protocol("commit acknowledgement was not intercepted".into()))?
        .map_err(|_| sqlx::Error::Protocol("proxy stopped before commit".into()))?;
    let balance = "SELECT reserved, (SELECT count(*) FROM flow.step WHERE run_id=$2) FROM flow.budget WHERE project_id=$1";
    let actual: (i64, i64) = sqlx::query_as(balance).bind(PROJECT).bind(run).fetch_one(pool).await?;
    assert_eq!(actual, (7, 1));
    drop(first);
    let mut successor = Owner::new(pool.clone(), "successor".into(), "station".into(), StandardPolicy { model_cost: 7, approve_publish: true });
    assert!(successor.claim(shard).await?);
    successor.tick().await?;
    let actual: (i64, i64) = sqlx::query_as(balance).bind(PROJECT).bind(run).fetch_one(pool).await?;
    assert_eq!(actual, (7, 1));
    let claim = steps::claim(pool, "model", "station", "worker", 30_000).await?
        .ok_or_else(|| sqlx::Error::Protocol("model step not queued".into()))?;
    assert_eq!(claim.key.run_id, run);
    let result = results::finish(claim.key, Outcome::new(Status::Success, json!("done")))?;
    assert!(steps::complete(pool, &claim, &result).await?);
    let mut publication = None;
    for _ in 0..24 {
        successor.tick().await?;
        publication = steps::claim(pool, "publish", "station", "publisher", 30_000).await?;
        if publication.is_some() { break }
    }
    let publication = publication.ok_or_else(|| sqlx::Error::Protocol("publication not queued".into()))?;
    let forged = results::finish(publication.key, Outcome::new(Status::Success, json!({"commit": "stale"})))?;
    assert!(!steps::complete(pool, &publication, &forged).await?);
    sqlx::query("UPDATE flow.step SET claim_until=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4")
        .bind(run).bind(publication.key.execution).bind(publication.key.firing).bind(publication.key.attempt)
        .execute(pool).await?;
    assert!(!steps::complete(pool, &publication, &forged).await?);
    scarlett_runtime::flow::store::expiry::sweep(pool, 10).await?;
    assert!(steps::claim(pool, "publish", "station", "replacement", 30_000).await?.is_none());
    for _ in 0..24 {
        successor.tick().await?;
        if projects::status(pool, PROJECT, run).await?.as_deref() == Some("failed") { break }
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "failed", "{report}");
    assert_eq!(report["outcomes"][0]["output"], "done", "{report}");
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM flow.step WHERE run_id=$2 AND queue='model'), (SELECT count(*) FROM flow.step WHERE run_id=$2 AND queue='publish'), (SELECT count(*) FROM flow.effect_receipt WHERE project_id=$1 AND run_id=$2)")
        .bind(PROJECT).bind(run).fetch_one(pool).await?;
    assert_eq!(counts, (1, 1, 0));
    faulty.close().await;
    proxy.abort();
    Ok(())
}
