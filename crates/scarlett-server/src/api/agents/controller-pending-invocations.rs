use scarlett_runtime::turn::{
    FactoryError,
    approval_park::ParkingApprovalGate,
    controller_chat::TurnFuture,
    controller_turn::{ApprovalDecision, AsyncApprovalGate, TurnCheckpoint, WaitAnswer, WaitKind},
};
use scarlett_runtime::turn_pg::{PgTurnRowSink, TurnStoreScope};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

const LOOKUP: &str = "SELECT session_id, resource_id, thread_id, run_id, call_id, tool_name, args, kind, \
    owner_id, dispatched, phase, answer, route_authorization FROM public.controller_pending_invocations \
    WHERE resource_id=$1 AND thread_id=$2";

#[derive(FromRow)]
pub(super) struct Wait {
    pub(super) session_id: String,
    pub(super) resource_id: String,
    pub(super) thread_id: String,
    pub(super) run_id: String,
    pub(super) call_id: String,
    pub(super) tool_name: String,
    pub(super) args: Value,
    pub(super) kind: sqlx::types::Json<WaitKind>,
    pub(super) owner_id: String,
    pub(super) dispatched: bool,
    pub(super) phase: String,
    pub(super) answer: Option<Value>,
    #[sqlx(rename = "route_authorization")]
    pub(super) authorization: Value,
}

impl Wait {
    pub(super) async fn load(
        pool: &PgPool,
        resource: &str,
        thread: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as(LOOKUP)
            .bind(resource)
            .bind(thread)
            .fetch_optional(pool)
            .await
    }

    pub(super) fn event(&self) -> Value {
        match &self.kind.0 {
            WaitKind::Approval => json!({"type":"tool_approval_required","threadId":self.thread_id,
                "toolCallId":self.call_id,"toolName":self.tool_name,"args":self.args}),
            WaitKind::Interactive(payload) | WaitKind::InteractiveSchema { payload, .. } => {
                json!({"type":"tool_suspended","threadId":self.thread_id,
                "runId":self.run_id,"toolCallId":self.call_id,"toolName":self.tool_name,
                "args":self.args,"suspendPayload":payload})
            }
        }
    }

    pub(super) async fn answer(
        &self,
        pool: &PgPool,
        answer: &WaitAnswer,
    ) -> Result<bool, sqlx::Error> {
        if self.phase != "waiting" {
            return Ok(false);
        }
        Ok(sqlx::query("UPDATE public.controller_pending_invocations SET phase='answered', answer=$6, updated_at=now() \
            WHERE session_id=$1 AND resource_id=$2 AND thread_id=$3 AND run_id=$4 AND call_id=$5 AND phase='waiting'")
            .bind(&self.session_id).bind(&self.resource_id).bind(&self.thread_id).bind(&self.run_id)
            .bind(&self.call_id).bind(sqlx::types::Json(answer)).execute(pool).await?.rows_affected() == 1)
    }

    pub(super) async fn checkpoint(&self, pool: &PgPool) -> Result<StoredTurn, sqlx::Error> {
        sqlx::query_scalar::<_, sqlx::types::Json<StoredTurn>>(
            "SELECT checkpoint FROM public.controller_pending_invocations WHERE thread_id=$1 AND run_id=$2 AND call_id=$3 AND session_id=$4 AND resource_id=$5 AND phase='answered'",
        ).bind(&self.thread_id).bind(&self.run_id).bind(&self.call_id).bind(&self.session_id).bind(&self.resource_id)
            .fetch_one(pool).await.map(|checkpoint| checkpoint.0)
    }
}

pub(super) async fn close(
    pool: &PgPool,
    session: &str,
    thread: &str,
    run: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.controller_pending_invocations WHERE session_id=$1 AND thread_id=$2 AND ($3::text IS NULL OR run_id=$3)")
        .bind(session).bind(thread).bind(run).execute(pool).await?;
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct StoredTurn {
    pub(super) state: TurnCheckpoint,
}

pub(super) struct Context {
    pub(super) session: String,
    pub(super) owner: String,
    pub(super) binding: std::sync::Arc<
        tokio::sync::Mutex<std::collections::HashMap<String, super::lifecycle::Session>>,
    >,
    pub(super) dispatched: bool,
    pub(super) saved: std::sync::atomic::AtomicBool,
    pub(super) authorization: Value,
}

pub(super) struct Gate<'a> {
    pub(super) grant: Option<&'a scarlett_runtime::pg::fleet::scheduler::Grant>,
    pub(super) live: ParkingApprovalGate,
    pub(super) pool: &'a PgPool,
    pub(super) ctx: &'a Context,
    pub(super) resource: &'a str,
    pub(super) thread: &'a str,
    pub(super) run: &'a str,
    pub(super) armed: bool,
    pub(super) executing: bool,
}

pub(super) async fn timeout(
    pool: &PgPool,
    thread: &str,
    run: &str,
    owner: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.controller_pending_invocations SET phase='interrupted', updated_at=now() WHERE thread_id=$1 AND run_id=$2 AND owner_id=$3")
        .bind(thread).bind(run).bind(owner).execute(pool).await?;
    Ok(())
}

pub(super) async fn close_owned<'a>(
    pool: impl sqlx::PgExecutor<'a>,
    thread: &str,
    run: &str,
    ctx: &Context,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.controller_pending_invocations WHERE thread_id=$1 AND run_id=$2 AND owner_id=$3")
        .bind(thread).bind(run).bind(&ctx.owner).execute(pool).await?;
    Ok(())
}

impl Gate<'_> {
    async fn record_live(&self, call: &str, answer: WaitAnswer) -> Result<(), FactoryError> {
        let result = sqlx::query("UPDATE public.controller_pending_invocations SET phase='answered', answer=COALESCE(answer,$5), updated_at=now() \
            WHERE thread_id=$1 AND run_id=$2 AND call_id=$3 AND owner_id=$4 AND phase IN ('waiting','answered')")
            .bind(self.thread).bind(self.run).bind(call).bind(&self.ctx.owner).bind(sqlx::types::Json(answer))
            .execute(self.pool).await.map_err(storage_error)?;
        if result.rows_affected() == 1 {
            Ok(())
        } else {
            Err(FactoryError::new("durable controller wait was closed"))
        }
    }
}

impl AsyncApprovalGate for Gate<'_> {
    fn durable(&self) -> bool {
        true
    }

    fn checkpoint<'a>(
        &'a mut self,
        call: &'a str,
        tool: &'a str,
        args: &'a Value,
        kind: WaitKind,
        state: TurnCheckpoint,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            if let Some(grant) = self.grant {
                grant.enter(scarlett_runtime::pg::fleet::scheduler::Execution::Approval).await
                    .map_err(|_| FactoryError::new("Approval grant is no longer current"))?;
            }
            let binding = self.ctx.binding.lock().await;
            if self.live.cancelled()
                || !binding.get(&self.ctx.session).is_some_and(|session| {
                    session.thread == self.thread && session.resource == self.resource
                })
            {
                return Err(FactoryError::new(
                    "controller thread changed before tool suspension",
                ));
            }
            let mut tx = PgTurnRowSink::new(
                self.pool.clone(),
                TurnStoreScope::new(self.thread, self.resource),
            )
            .stage_terminal(state.rows())
            .await?;
            let checkpoint = StoredTurn { state };
            let affected = sqlx::query("INSERT INTO public.controller_pending_invocations AS pending \
                (thread_id,resource_id,session_id,run_id,call_id,tool_name,args,kind,checkpoint,route_authorization,owner_id,dispatched,phase) \
                VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'waiting') ON CONFLICT(thread_id) DO UPDATE SET \
                resource_id=EXCLUDED.resource_id,session_id=EXCLUDED.session_id,run_id=EXCLUDED.run_id,call_id=EXCLUDED.call_id, \
                tool_name=EXCLUDED.tool_name,args=EXCLUDED.args,kind=EXCLUDED.kind,checkpoint=EXCLUDED.checkpoint, \
                route_authorization=EXCLUDED.route_authorization,owner_id=EXCLUDED.owner_id,dispatched=EXCLUDED.dispatched,phase='waiting',answer=NULL,updated_at=now() \
                WHERE (pending.run_id=EXCLUDED.run_id AND pending.owner_id=EXCLUDED.owner_id) OR (pending.dispatched AND pending.owner_id<>EXCLUDED.owner_id)")
                .bind(self.thread).bind(self.resource).bind(&self.ctx.session).bind(self.run).bind(call).bind(tool).bind(args)
                .bind(sqlx::types::Json(kind)).bind(sqlx::types::Json(checkpoint)).bind(&self.ctx.authorization).bind(&self.ctx.owner)
                .bind(self.ctx.dispatched).execute(&mut *tx).await.map_err(storage_error)?.rows_affected();
            if affected != 1 {
                return Err(FactoryError::new("another controller turn is waiting"));
            }
            tx.commit().await.map_err(storage_error)?;
            self.ctx
                .saved
                .store(true, std::sync::atomic::Ordering::Release);
            self.armed = true;
            self.executing = false;
            Ok(())
        })
    }

    fn begin_effect(&mut self) -> TurnFuture<'_, Result<(), FactoryError>> {
        Box::pin(async move {
            if !self.armed || self.executing {
                return Ok(());
            }
            let changed = sqlx::query("UPDATE public.controller_pending_invocations SET phase='executing', owner_id=$4, updated_at=now() \
                WHERE session_id=$1 AND thread_id=$2 AND run_id=$3 AND phase='answered'")
                .bind(&self.ctx.session).bind(self.thread).bind(self.run).bind(&self.ctx.owner)
                .execute(self.pool).await.map_err(storage_error)?.rows_affected();
            if changed != 1 {
                return Err(FactoryError::new("controller wait already consumed"));
            }
            self.executing = true;
            Ok(())
        })
    }

    fn arm_interactive(&mut self, call: &str, name: &str) -> Result<String, FactoryError> {
        self.live.arm_interactive(call, name)
    }

    fn arm_interactive_schema(&mut self, call: &str, name: &str, schema: Option<&Value>) -> Result<String, FactoryError> {
        self.live.arm_interactive_schema(call, name, schema)
    }

    fn await_interactive<'a>(
        &'a mut self,
        call: &'a str,
    ) -> TurnFuture<'a, Result<Option<Value>, FactoryError>> {
        Box::pin(async move {
            let answer = self.live.await_interactive(call).await?;
            if let Some(answer) = &answer {
                self.record_live(call, WaitAnswer::Interactive(answer.clone()))
                    .await?;
            }
            Ok(answer)
        })
    }

    fn arm<'a>(
        &'a mut self,
        call: &'a str,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        self.live.arm(call, name, args)
    }

    fn decide<'a>(
        &'a mut self,
        call: &'a str,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
        Box::pin(async move {
            let decision = self.live.decide(call, name, args).await?;
            match &decision {
                ApprovalDecision::Approved => self.record_live(call, WaitAnswer::Approved).await?,
                ApprovalDecision::Denied { reason } if !self.live.cancelled() => {
                    self.record_live(call, WaitAnswer::Denied(reason.clone()))
                        .await?;
                }
                _ => {}
            }
            Ok(decision)
        })
    }
}

fn storage_error(error: sqlx::Error) -> FactoryError {
    tracing::error!(%error, "controller wait persistence failed");
    FactoryError::new("controller wait storage unavailable")
}
