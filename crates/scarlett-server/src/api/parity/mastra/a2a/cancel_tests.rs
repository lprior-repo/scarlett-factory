use std::error::Error;
use std::time::Duration;

use super::*;
use crate::units::factory_scarlett_api_agent_controller::test_support;
use crate::units::factory_scarlett_api_agent_subscribe as runs;
use axum::body::to_bytes;
use axum::http::HeaderMap;
use sqlx::postgres::PgPoolOptions;

struct Fixture {
    pool: PgPool,
    storage: ProjectReads,
    org_id: String,
    first: ProjectScope,
    second: ProjectScope,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let url = std::env::var("DATABASE_URL")?;
        if std::env::var("SCARLETT_PG_TEST_URL").is_err() {
            return Err("SCARLETT_PG_TEST_URL is required".into());
        }
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect(&url)
            .await?;
        sqlx::raw_sql(TASK_MIGRATION).execute(&pool).await?;
        let mut storage = test_support::storage_at("postgres://factory@localhost/scarlett_test");
        storage.pool = pool.clone();
        let org_id = format!("ma21-a2a-{}", Uuid::new_v4());
        Ok(Self {
            pool,
            storage,
            first: ProjectScope::new(org_id.clone(), Uuid::new_v4()),
            second: ProjectScope::new(org_id.clone(), Uuid::new_v4()),
            org_id,
        })
    }

    async fn insert_task(
        &self,
        scope: &ProjectScope,
        agent_id: &str,
        task_id: &str,
        state: &str,
    ) -> Result<Value, sqlx::Error> {
        let task = task_value(task_id, state);
        sqlx::query(
            "INSERT INTO public.scarlett_a2a_tasks \
             (org_id,project_id,agent_id,task_id,context_id,status,task) \
             VALUES ($1,$2,$3,$4,'shared-context',$5,$6)",
        )
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(agent_id)
        .bind(task_id)
        .bind(state)
        .bind(sqlx::types::Json(&task))
        .execute(&self.pool)
        .await?;
        Ok(task)
    }

    fn begin_run(
        &self,
        scope: &ProjectScope,
        agent_id: &str,
        task_id: &str,
    ) -> Result<runs::ThreadRunGuard, String> {
        let memory =
            scarlett_runtime::pg::memory_api::MemoryScope::new(scope.org_id(), scope.project_id());
        runs::begin_scoped_thread_run(
            runs::storage_instance_id(&self.storage),
            agent_id,
            Some("shared-resource"),
            "shared-thread",
            task_id,
            "model",
            &memory,
        )
        .map_err(|error| format!("{error:?}"))
    }

    async fn state(
        &self,
        scope: &ProjectScope,
        agent_id: &str,
        task_id: &str,
    ) -> Result<String, sqlx::Error> {
        let task = load_task(&self.pool, scope, agent_id, task_id)
            .await?
            .ok_or(sqlx::Error::RowNotFound)?;
        Ok(task["status"]["state"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let org_id = self.org_id.clone();
        let pool = self.pool.clone();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let _ = sqlx::query("DELETE FROM public.scarlett_a2a_tasks WHERE org_id=$1")
                    .bind(org_id)
                    .execute(&pool)
                    .await;
            });
        });
    }
}

fn task_value(task_id: &str, state: &str) -> Value {
    json!({
        "id":task_id,
        "contextId":"shared-context",
        "status":{"state":state,"timestamp":timestamp()},
        "artifacts":[],
        "history":[],
        "kind":"task"
    })
}

fn cancel_rpc(task_id: &str) -> RpcRequest {
    RpcRequest {
        id: json!(1),
        method: "tasks/cancel".to_owned(),
        params: json!({"id":task_id}),
    }
}

async fn cancel(
    fixture: &Fixture,
    scope: &ProjectScope,
    agent_id: &str,
    task_id: &str,
) -> Response {
    cancel_task(
        &fixture.storage,
        scope,
        agent_id,
        cancel_rpc(task_id),
        Version::V03,
        &HeaderMap::new(),
    )
    .await
}

async fn response_body(response: Response) -> Result<Value, Box<dyn Error>> {
    let bytes = to_bytes(response.into_body(), 4096).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn canceling_a_running_task_aborts_its_scoped_run() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let agent_id = "code-agent";
    let task_id = "running-task";
    fixture
        .insert_task(&fixture.first, agent_id, task_id, "working")
        .await?;
    let active = fixture.begin_run(&fixture.first, agent_id, task_id)?;
    let acknowledgement = tokio::spawn(async move {
        active.cancelled().await;
        active.finish("aborted");
    });

    let response = cancel(&fixture, &fixture.first, agent_id, task_id).await;
    assert_eq!(response.status(), StatusCode::OK);
    acknowledgement.await?;
    assert_eq!(
        response_body(response)
            .await?
            .pointer("/result/status/state"),
        Some(&json!("canceled"))
    );
    assert_eq!(
        fixture.state(&fixture.first, agent_id, task_id).await?,
        "canceled"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_and_completion_are_single_conditional_writes() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let agent_id = "code-agent";
    let finished_id = "finished-first";
    let canceled_id = "canceled-first";
    fixture
        .insert_task(&fixture.first, agent_id, finished_id, "working")
        .await?;
    fixture
        .insert_task(&fixture.first, agent_id, canceled_id, "working")
        .await?;
    let completed = task_value(finished_id, "completed");
    let completed_write = sqlx::query_scalar::<_, Value>(TASK_COMPLETE)
        .bind(fixture.first.org_id())
        .bind(fixture.first.project_id())
        .bind(agent_id)
        .bind(finished_id)
        .bind(sqlx::types::Json(&completed))
        .bind("completed")
        .fetch_optional(&fixture.pool)
        .await?;
    assert!(completed_write.is_some());
    let late_cancel = sqlx::query_scalar::<_, Value>(TASK_CANCEL)
        .bind(fixture.first.org_id())
        .bind(fixture.first.project_id())
        .bind(agent_id)
        .bind(finished_id)
        .bind(sqlx::types::Json(json!({"state":"canceled"})))
        .fetch_optional(&fixture.pool)
        .await?;
    assert!(late_cancel.is_none());
    assert_eq!(
        fixture.state(&fixture.first, agent_id, finished_id).await?,
        "completed"
    );

    let canceled = cancel(&fixture, &fixture.first, agent_id, canceled_id).await;
    assert_eq!(canceled.status(), StatusCode::OK);
    let late_completion = sqlx::query_scalar::<_, Value>(TASK_COMPLETE)
        .bind(fixture.first.org_id())
        .bind(fixture.first.project_id())
        .bind(agent_id)
        .bind(canceled_id)
        .bind(sqlx::types::Json(task_value(canceled_id, "completed")))
        .bind("completed")
        .fetch_optional(&fixture.pool)
        .await?;
    assert!(late_completion.is_none());
    assert_eq!(
        fixture.state(&fixture.first, agent_id, canceled_id).await?,
        "canceled"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_completion_and_cancellation_preserve_the_winning_state()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let agent_id = "code-agent";
    let task_id = "simultaneous-finish";
    fixture
        .insert_task(&fixture.first, agent_id, task_id, "working")
        .await?;
    let completion = sqlx::query_scalar::<_, Value>(TASK_COMPLETE)
        .bind(fixture.first.org_id())
        .bind(fixture.first.project_id())
        .bind(agent_id)
        .bind(task_id)
        .bind(sqlx::types::Json(task_value(task_id, "completed")))
        .bind("completed")
        .fetch_optional(&fixture.pool);
    let (completed, response) = tokio::join!(
        completion,
        cancel(&fixture, &fixture.first, agent_id, task_id)
    );
    let completed = completed?;
    match fixture
        .state(&fixture.first, agent_id, task_id)
        .await?
        .as_str()
    {
        "completed" => {
            assert!(completed.is_some());
            assert_eq!(
                response_body(response).await?.pointer("/error/code"),
                Some(&json!(-32002))
            );
        }
        "canceled" => {
            assert!(completed.is_none());
            assert_eq!(response.status(), StatusCode::OK);
        }
        state => return Err(format!("unexpected raced task state: {state}").into()),
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn canceling_twice_is_safe_and_rejects_the_terminal_task() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let agent_id = "code-agent";
    let task_id = "cancel-twice";
    fixture
        .insert_task(&fixture.first, agent_id, task_id, "working")
        .await?;
    assert_eq!(
        cancel(&fixture, &fixture.first, agent_id, task_id)
            .await
            .status(),
        StatusCode::OK
    );
    let second = cancel(&fixture, &fixture.first, agent_id, task_id).await;
    assert_eq!(second.status(), StatusCode::OK);
    assert_eq!(
        response_body(second).await?.pointer("/error/code"),
        Some(&json!(-32002))
    );
    assert_eq!(
        fixture.state(&fixture.first, agent_id, task_id).await?,
        "canceled"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_projects_task_is_missing_and_its_run_is_untouched() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let agent_id = "code-agent";
    let task_id = "foreign-task";
    fixture
        .insert_task(&fixture.second, agent_id, task_id, "working")
        .await?;
    let foreign = fixture.begin_run(&fixture.second, agent_id, task_id)?;

    let response = cancel(&fixture, &fixture.first, agent_id, task_id).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_body(response).await?.pointer("/error/code"),
        Some(&json!(-32001))
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(25), foreign.cancelled())
            .await
            .is_err()
    );
    assert_eq!(
        fixture.state(&fixture.second, agent_id, task_id).await?,
        "working"
    );
    foreign.finish("completed");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn canceling_after_restart_and_streaming_terminal_once() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let agent_id = "code-agent";
    let task_id = "after-restart";
    let task = fixture
        .insert_task(&fixture.first, agent_id, task_id, "working")
        .await?;
    let stream = task_subscription(
        &fixture.pool,
        &fixture.first,
        agent_id,
        task_id,
        json!(7),
        Version::V03,
        &HeaderMap::new(),
        task,
    );
    let body = to_bytes(stream.into_body(), 64 * 1024);
    let (bytes, response) = tokio::join!(body, async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel(&fixture, &fixture.first, agent_id, task_id).await
    });
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = tokio::time::timeout(Duration::from_secs(2), bytes).await??;
    let text = std::str::from_utf8(&bytes)?;
    assert_eq!(text.matches("\"state\":\"canceled\"").count(), 1);
    assert_eq!(text.matches("data: [DONE]").count(), 1);
    assert_eq!(
        fixture.state(&fixture.first, agent_id, task_id).await?,
        "canceled"
    );
    Ok(())
}
