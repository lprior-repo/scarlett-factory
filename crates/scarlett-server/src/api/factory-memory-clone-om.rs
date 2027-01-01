use serde_json::Value;
use sqlx::{Postgres, Row, Transaction};
use scarlett_runtime::pg::memory_api::MemoryScope;

const OM_TABLE: &str = "\"public\".\"scarlett_observational_memory\"";

#[derive(Clone, Debug)]
pub(super) struct ActiveThreadOmSnapshot {
    id: String,
    pub(super) last_observed_at_ms: Option<i64>,
}

pub(super) async fn active_thread_om_snapshot(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &MemoryScope,
    source_thread_id: &str,
    source_resource_id: &str,
) -> Result<Option<ActiveThreadOmSnapshot>, sqlx::Error> {
    let query = format!(
        r#"SELECT id,
             FLOOR(EXTRACT(EPOCH FROM "lastObservedAtZ") * 1000)::bigint AS last_observed_at_ms
           FROM {OM_TABLE}
           WHERE scope='thread' AND "threadId"=$1 AND "resourceId"=$2 AND org_id=$3 AND project_id=$4
             AND "supersededBy" IS NULL
           ORDER BY "generationCount" DESC, "createdAt" ASC, id ASC
           LIMIT 1 FOR SHARE"#
    );
    let row = sqlx::query(&query)
        .bind(source_thread_id)
        .bind(source_resource_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut **transaction)
        .await?;
    row.map(|row| {
        Ok(ActiveThreadOmSnapshot {
            id: row.try_get("id")?,
            last_observed_at_ms: row.try_get("last_observed_at_ms")?,
        })
    })
    .transpose()
}

pub(super) async fn clone_active_thread_om(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &MemoryScope,
    snapshot: &ActiveThreadOmSnapshot,
    target_thread_id: &str,
    target_resource_id: &str,
    message_id_map: &Value,
) -> Result<(), sqlx::Error> {
    let query = format!(
        r#"INSERT INTO {OM_TABLE} (
             id, "lookupKey", scope, "resourceId", "threadId",
              "activeObservations", "activeObservationsPendingUpdate",
             "originType", config, "generationCount", "supersededBy",
             "lastObservedAt", "lastObservedAtZ", "lastReflectionAt", "lastReflectionAtZ",
             "pendingMessageTokens", "totalTokensObserved", "observationTokenCount",
             "observedMessageIds", "observedTimezone", "bufferedObservations", "bufferedObservationTokens",
             "bufferedMessageIds", "bufferedReflection",
             "bufferedReflectionTokens", "bufferedReflectionInputTokens",
             "reflectedObservationLineCount", "bufferedObservationChunks",
             "isBufferingObservation", "isBufferingReflection", "isObserving", "isReflecting",
             "lastBufferedAtTokens", "lastBufferedAtTime", "lastBufferedAtTimeZ", metadata,
             "createdAt", "createdAtZ", "updatedAt", "updatedAtZ", org_id, project_id
           )
           SELECT gen_random_uuid()::text, 'thread:' || $2, 'thread', $3, $2,
             source."activeObservations", source."activeObservationsPendingUpdate",
             source."originType", source.config, source."generationCount", NULL,
             source."lastObservedAt", source."lastObservedAtZ", source."lastReflectionAt", source."lastReflectionAtZ",
             source."pendingMessageTokens", source."totalTokensObserved", source."observationTokenCount",
             CASE WHEN jsonb_typeof(source."observedMessageIds")='array' THEN (
               SELECT COALESCE(jsonb_agg(to_jsonb(mapped.new_id) ORDER BY old.ordinality), '[]'::jsonb)
               FROM jsonb_array_elements_text(source."observedMessageIds") WITH ORDINALITY AS old(old_id, ordinality)
               JOIN LATERAL (SELECT $4::jsonb ->> old.old_id AS new_id) AS mapped ON mapped.new_id IS NOT NULL
             ) ELSE NULL END,
             source."observedTimezone", source."bufferedObservations", source."bufferedObservationTokens",
             CASE WHEN jsonb_typeof(source."bufferedMessageIds")='array' THEN (
               SELECT COALESCE(jsonb_agg(to_jsonb(mapped.new_id) ORDER BY old.ordinality), '[]'::jsonb)
               FROM jsonb_array_elements_text(source."bufferedMessageIds") WITH ORDINALITY AS old(old_id, ordinality)
               JOIN LATERAL (SELECT $4::jsonb ->> old.old_id AS new_id) AS mapped ON mapped.new_id IS NOT NULL
             ) ELSE NULL END,
             source."bufferedReflection", source."bufferedReflectionTokens",
             source."bufferedReflectionInputTokens", source."reflectedObservationLineCount",
             CASE WHEN jsonb_typeof(source."bufferedObservationChunks")='array' THEN (
               SELECT jsonb_agg(
                 CASE WHEN jsonb_typeof(chunk.value -> 'messageIds')='array' THEN
                   jsonb_set(chunk.value, '{{messageIds}}', (
                     SELECT COALESCE(jsonb_agg(to_jsonb(mapped.new_id) ORDER BY old.ordinality), '[]'::jsonb)
                     FROM jsonb_array_elements_text(chunk.value -> 'messageIds') WITH ORDINALITY AS old(old_id, ordinality)
                     JOIN LATERAL (SELECT $4::jsonb ->> old.old_id AS new_id) AS mapped ON mapped.new_id IS NOT NULL
                   ), true)
                 ELSE chunk.value END ORDER BY chunk.ordinality
               )
               FROM jsonb_array_elements(source."bufferedObservationChunks") WITH ORDINALITY AS chunk(value, ordinality)
             ) ELSE NULL END,
             FALSE, FALSE, FALSE, FALSE,
             source."lastBufferedAtTokens", source."lastBufferedAtTime", source."lastBufferedAtTimeZ", source.metadata,
             NOW(), NOW(), NOW(), NOW(), $5, $6
           FROM {OM_TABLE} AS source
           WHERE source.id=$1 AND source.scope='thread' AND source."supersededBy" IS NULL AND source.org_id=$5 AND source.project_id=$6"#
    );
    sqlx::query(&query)
        .bind(&snapshot.id)
        .bind(target_thread_id)
        .bind(target_resource_id)
        .bind(message_id_map)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .execute(&mut **transaction)
        .await?;
    Ok(())
}
