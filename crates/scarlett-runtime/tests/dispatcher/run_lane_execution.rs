#[allow(dead_code)]
#[path = "../pg/support/factory_schema.rs"]
mod factory_schema;

use std::{future::Future, sync::Arc, time::Duration};

use scarlett_core::contracts::{
    factory_dispatch_cycle::MaintenanceLane, factory_dispatch_settle::AttemptError,
};
use scarlett_runtime::{
    dispatcher::{
        Dispatcher,
        serve::{self, MaintenanceHandler, PendingHandler, PendingStartDisposition, Serve},
    },
    feed::memory_broker::MemoryBroker,
    pg::{
        factory_dispatch_leases::DeferredDecisionRow,
        factory_dispatch_settle::{Admission, DecisionEffects},
    },
    run_start::{StartError, pending_start::PendingStart},
};
use tokio::sync::{Notify, mpsc, watch};

const PROJECT: &str = "project-lane";
const START: &str = "00000000-0000-4000-8000-000000000001";

#[derive(Clone)]
struct Handler(mpsc::Sender<PendingStart>);

impl PendingHandler for Handler {
    fn run(
        &self,
        record: PendingStart,
        _owner: &str,
    ) -> impl Future<Output = Result<PendingStartDisposition, StartError>> + Send {
        let sender = self.0.clone();
        async move {
            sender.send(record).await.map_err(|_| StartError::Stopped)?;
            Ok(PendingStartDisposition::Complete)
        }
    }
}

#[derive(Clone)]
struct Effects;

impl DecisionEffects for Effects {
    fn admit(
        &self,
        _: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<Admission, AttemptError>> + Send {
        std::future::ready(Ok(Admission::Execute))
    }

    fn prepare(
        &self,
        _: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send {
        std::future::ready(Ok(()))
    }

    fn execute(
        &self,
        _: &DeferredDecisionRow,
        _: i64,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send {
        std::future::ready(Ok(()))
    }
}

#[derive(Clone)]
struct NoMaintenance;

impl MaintenanceHandler for NoMaintenance {
    fn enabled(&self, _: MaintenanceLane) -> bool {
        false
    }

    fn step(&self, _: MaintenanceLane) -> impl Future<Output = Result<u64, String>> + Send {
        std::future::ready(Ok(0))
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn ready_start_reaches_run_handler_and_is_settled() -> Result<(), Box<dyn std::error::Error>>
{
    factory_schema::with_factory_pool("lane", |pool, _| async move {
        sqlx::raw_sql(include_str!("../pg/support/dispatch_capacity_schema.sql")).execute(&pool).await?;
        sqlx::query("INSERT INTO factory_pending_starts (id, org_id, factory_project_id, binding_id, kickoff_key, message, status, attempts, available_at, created_at, updated_at) VALUES ($1::uuid, 'org-lane', $2, 'binding-lane', 'kick-lane', 'start work', 'pending', 0, now(), now(), now())")
            .bind(START)
            .bind(PROJECT)
            .execute(&pool)
            .await?;
        let (sender, mut receiver) = mpsc::channel(1);
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let mut dispatcher = Dispatcher::new("lane-worker", pool.clone());
        let broker = MemoryBroker::new();
        let effects = Effects;
        let handler = Handler(sender);
        let serve = serve::serve(Serve {
            dispatcher: &mut dispatcher,
            broker: &broker,
            origin: "lane-test",
            wake: Arc::new(Notify::new()),
            shutdown: &mut shutdown_rx,
            decision_effects: &effects,
            pending_handler: &handler,
            maintenance: NoMaintenance,
        });
        let observed = async {
            let record = receiver.recv().await.ok_or("handler closed before dispatch")?;
            assert_eq!(record.id, START);
            assert_eq!(record.factory_project_id, PROJECT);
            assert_eq!(record.binding_id, "binding-lane");
            loop {
                let status: String = sqlx::query_scalar("SELECT status FROM factory_pending_starts WHERE id=$1::uuid AND factory_project_id=$2")
                    .bind(START)
                    .bind(PROJECT)
                    .fetch_one(&pool)
                    .await?;
                if status == "sent" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<(), Box<dyn std::error::Error>>(())
        };
        let run = async {
            let result = tokio::time::timeout(Duration::from_secs(5), observed).await;
            let _ = shutdown_tx.send(true);
            result
        };
        let (_, result) = tokio::join!(serve, run);
        result??;
        Ok(())
    })
    .await
}
