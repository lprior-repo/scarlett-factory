use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};

use super::{Definition, JudgeOutput, RequestAuth};

#[derive(sqlx::FromRow)]
pub(super) struct TraceSpan {
    pub trace_id: String,
    pub span_id: String,
    pub span_type: String,
    pub entity_type: Option<String>,
    pub entity_id: Option<String>,
    pub entity_name: Option<String>,
    pub input: Value,
    pub output: Value,
}

pub(super) struct TraceScoreWrite<'a> {
    pub auth: &'a RequestAuth,
    pub project_id: &'a str,
    pub span: &'a TraceSpan,
    pub definition: &'a Definition,
    pub judged: &'a JudgeOutput,
    pub usage: Option<Value>,
}

fn span_entity_type(span_type: &str) -> Option<&'static str> {
    match span_type {
        "agent_run" => Some("agent"),
        "workflow_run" => Some("workflow_run"),
        "workflow_step" => Some("workflow_step"),
        "scorer_run" | "scorer_step" => Some("scorer"),
        "tool_call" | "mcp_tool_call" | "provider_tool_call" => Some("tool"),
        "rag_ingestion" => Some("rag_ingestion"),
        "processor_run" => Some("output_processor"),
        "classifier_evaluation" => Some("classifier"),
        "mcp_server_request" => Some("mcp_server"),
        _ => None,
    }
}

pub(super) async fn persist_trace_score(
    connection: &mut PgConnection,
    id: &str,
    run_id: &str,
    write: TraceScoreWrite<'_>,
) -> Result<(), sqlx::Error> {
    let now = chrono::Utc::now();
    let mut metadata = serde_json::Map::new();
    if let Some(usage) = write.usage {
        metadata.insert("judgeUsage".into(), usage);
    }
    let evidence = json!({"score":write.judged.score,"reason":write.judged.reason.trim()});
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorers
           (id,"userId","organizationId","scorerId","entityId","entityType","runId","traceId","spanId",
            scorer,score,reason,input,output,entity,source,"projectId", "analyzeStepResult",metadata,
            "createdAt","updatedAt","createdAtZ","updatedAtZ")
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,'TEST',$16,$17,$18,$19,$19,$20,$20)"#,
    )
    .bind(id)
    .bind(&write.auth.user_id)
    .bind(&write.auth.org_id)
    .bind(&write.definition.id)
    .bind(write.span.entity_id.as_deref().or(write.span.entity_name.as_deref()).unwrap_or("unknown"))
    .bind(write.span.entity_type.as_deref().or_else(|| span_entity_type(&write.span.span_type)))
    .bind(run_id)
    .bind(&write.span.trace_id)
    .bind(&write.span.span_id)
    .bind(write.definition.score_metadata())
    .bind(write.judged.score)
    .bind(write.judged.reason.trim())
    .bind(Json(&write.span.input))
    .bind(Json(&write.span.output))
    .bind(json!({"traceId":write.span.trace_id,"spanId":write.span.span_id}))
    .bind(write.project_id)
    .bind(evidence)
    .bind((!metadata.is_empty()).then_some(Value::Object(metadata)))
    .bind(now.naive_utc())
    .bind(now)
    .execute(&mut *connection)
    .await?;
    let attached = sqlx::query(
        r#"UPDATE public.scarlett_ai_spans
           SET links = COALESCE(links, '[]'::jsonb) || jsonb_build_array(
               jsonb_build_object('type','score','scoreId',$3,'scorerId',$4,'score',$5,'createdAt',$6::timestamptz))
           WHERE "traceId"=$1 AND "spanId"=$2
             AND "organizationId"=$7
             AND "userId"=$8
             AND "projectId"=$9"#,
    )
    .bind(&write.span.trace_id)
    .bind(&write.span.span_id)
    .bind(id)
    .bind(&write.definition.id)
    .bind(write.judged.score)
    .bind(now)
    .bind(&write.auth.org_id)
    .bind(&write.auth.user_id)
    .bind(write.project_id)
    .execute(connection)
    .await?;
    if attached.rows_affected() != 1 {
        return Err(sqlx::Error::RowNotFound);
    }
    Ok(())
}
