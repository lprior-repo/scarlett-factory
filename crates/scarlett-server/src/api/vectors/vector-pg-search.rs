use super::{MAX_ID_BYTES, Checkout, IndexName, LockMode, Metric, VectorPgConfig, VectorPgError, VectorPgStore, index_name, positive_integer, qualified, quote_ident, within_budget};
use crate::units::contract::agent_api::stored_scope::StoredScope;
use crate::units::stored_judge_runtime::StoredJudgeConfig;
use rig_core::embeddings::Embedding;
use serde_json::Value;
use sqlx::PgConnection;

#[path = "vector-pg-filter.rs"]
mod filter;
#[path = "vector-graph.rs"]
mod graph;
#[path = "vector-reranking.rs"]
mod reranking;
use filter::{FilterBind, FilterPlan, build_filter_query, translate_filter};

pub(super) const MAX_RESULT_BYTES: usize = 2 * 1024 * 1024;
const RESULT_ITEM_OVERHEAD_BYTES: usize = 128;
const SCORE_FLOOR: f64 = -1.0;

impl Metric {
    fn score(self, extension: &str, rhs: &str) -> String {
        let schema = quote_ident(extension);
        match self {
            Self::Cosine => format!("1 - (embedding OPERATOR({schema}.<=>) {rhs})"),
            Self::Euclidean => format!("1.0 / (1.0 + (embedding OPERATOR({schema}.<->) {rhs}))"),
            Self::DotProduct => format!("- (embedding OPERATOR({schema}.<#>) {rhs})"),
        }
    }
}

impl VectorPgStore {
    pub(in crate::units) async fn query_scoped(
        &self,
        body: &Value,
        scope: &StoredScope,
        config: &StoredJudgeConfig,
    ) -> Result<String, VectorPgError> {
        let name = self.index_name(index_name(body)?)?;
        let mut input = QueryInput::parse(body, &self.config)?;
        let top_k = input.top_k;
        let graph = graph::Expansion::parse(body, top_k)?;
        let reranking = reranking::Reranking::parse(body, top_k, self.config.max_top_k)?;
        if graph.is_some() && reranking.is_some() {
            return Err(VectorPgError::new(400, "Graph expansion and candidate reranking cannot be combined"));
        }
        if let Some(options) = &reranking {
            input.top_k = options.candidates();
        }
        let response = within_budget(async {
            let mut conn = Checkout::start(&self.pool).await?;
            let mut tx = conn.begin().await?;
            let state = self.require_index(&mut tx, &name, LockMode::Read).await?;
            let dimension = input.embedding.vec.len();
            if dimension != state.dimension {
                return Err(VectorPgError::new(400, format!("expected {} dimensions, not {dimension}", state.dimension)));
            }
            let response = self.run_query(&mut tx, &name, state.metric, input, graph.as_ref()).await?;
            tx.commit().await?;
            conn.committed = true;
            Ok(response)
        }).await?;
        match reranking {
            Some(options) => options.apply(&response, top_k, &self.pool, scope, config).await,
            None => Ok(response),
        }
    }

    async fn run_query(
        &self,
        conn: &mut PgConnection,
        name: &IndexName<'_>,
        metric: Metric,
        input: QueryInput,
        graph: Option<&graph::Expansion>,
    ) -> Result<String, VectorPgError> {
        let ty = qualified(&self.extension, "vector");
        let sql = input.sql(&name.table, &self.extension, &ty, metric, graph);
        let mut query = sqlx::query_scalar::<_, Option<String>>(&sql)
            .bind(SCORE_FLOOR)
            .bind(input.top_k);
        for value in input.filter.values.into_iter().skip(2) {
            query = match value {
                FilterBind::String(value) => query.bind(value),
                FilterBind::Number(value) => query.bind(value),
                FilterBind::StringArray(values) => query.bind(values),
            };
        }
        let response = query
            .bind(&self.config.namespace)
            .bind(serde_json::to_string(&input.embedding.vec).map_err(|_| invalid_result())?)
            .bind(self.config.max_metadata_bytes)
            .bind(MAX_RESULT_BYTES as i64)
            .fetch_one(conn)
            .await?;
        response.filter(|body| body.len() <= MAX_RESULT_BYTES).ok_or_else(oversize)
    }
}

fn oversize() -> VectorPgError {
    VectorPgError::new(413, "Vector query result exceeds the metadata or response byte budget")
}

fn invalid_result() -> VectorPgError {
    VectorPgError::new(500, "Invalid vector query result")
}

struct QueryInput {
    embedding: Embedding,
    top_k: i64,
    filter: FilterPlan,
    include_vector: bool,
}

impl QueryInput {
    fn parse(body: &Value, config: &VectorPgConfig) -> Result<Self, VectorPgError> {
        let top_k = match body.get("topK") {
            Some(value) => positive_integer(value, "topK")?,
            None => 10,
        };
        if top_k > config.max_top_k {
            return Err(VectorPgError::new(400, format!("Query topK {top_k} exceeds configured maximum {}.", config.max_top_k)));
        }
        let invalid = || VectorPgError::new(400, "Invalid query vector: expected finite numbers within the configured dimension limit");
        let values = body["queryVector"].as_array().filter(|values| {
            !values.is_empty() && i64::try_from(values.len()).is_ok_and(|n| n <= config.max_dimension)
        }).ok_or_else(invalid)?;
        let vec = values.iter().map(|value| value.as_f64().filter(|n| (*n as f32).is_finite()).ok_or_else(invalid))
            .collect::<Result<Vec<_>, _>>()?;
        let filter = &body["filter"];
        bound_filter(filter)?;
        let filter = build_filter_query(&translate_filter(filter)?, SCORE_FLOOR, top_k)?;
        Ok(Self {
            embedding: Embedding { document: String::new(), vec },
            top_k,
            filter,
            include_vector: body["includeVector"].as_bool() == Some(true),
        })
    }

    fn sql(&self, table: &str, extension: &str, ty: &str, metric: Metric, graph: Option<&graph::Expansion>) -> String {
        let ns = self.filter.values.len() + 1;
        let vector = ns + 1;
        let metadata_cap = ns + 2;
        let response_cap = ns + 3;
        let score = metric.score(extension, &format!("${vector}::text::{ty}"));
        let condition = self
            .filter
            .sql
            .strip_prefix("WHERE ")
            .map_or_else(String::new, |sql| format!(" AND ({sql})"));
        let embedding = if self.include_vector {
            ", 'vector', v.embedding::text::json"
        } else {
            ""
        };
        let embedding_bytes = if self.include_vector {
            " + octet_length(v.embedding::text)"
        } else {
            ""
        };
        let (seed_name, expansion, provenance, order) = match graph {
            Some(graph) => ("seeds", graph.ctes(table, ns, &condition), ", 'graphDepth', r.depth, 'seedId', r.seed", "r.depth, r.score DESC, r.vector_id"),
            None => ("ranked", String::new(), "", "r.score DESC, r.vector_id"),
        };
        format!("WITH RECURSIVE {seed_name} AS MATERIALIZED (
            SELECT vector_id, score FROM (SELECT vector_id, {score} AS score FROM ONLY {table}
              WHERE namespace = ${ns}{condition}) s
            WHERE score > $1 ORDER BY score DESC, vector_id LIMIT $2
        ), {expansion} sizes AS (
            SELECT octet_length(convert_to(v.metadata::text, 'UTF8')) AS metadata_bytes,
                   octet_length(convert_to(to_json(r.vector_id)::text, 'UTF8')) + {RESULT_ITEM_OVERHEAD_BYTES} {embedding_bytes} AS other_bytes
            FROM ranked r JOIN ONLY {table} v ON v.namespace = ${ns} AND v.vector_id = r.vector_id
        ), budget AS (
            SELECT COALESCE(max(metadata_bytes), 0) <= ${metadata_cap}
                AND 2 + COALESCE(sum(metadata_bytes::bigint + other_bytes), 0) <= ${response_cap} AS fits
            FROM sizes
        ), response AS MATERIALIZED (
            SELECT CASE WHEN fits THEN '[' || COALESCE((
                SELECT string_agg(json_build_object('id', r.vector_id,
                    'score', CASE WHEN r.score < 'Infinity'::float8 AND r.score > '-Infinity'::float8 THEN r.score END,
                    'metadata', v.metadata{embedding}{provenance})::text, ',' ORDER BY {order})
                FROM ranked r JOIN ONLY {table} v ON v.namespace = ${ns} AND v.vector_id = r.vector_id
            ), '') || ']' END AS body FROM budget
        ) SELECT CASE WHEN octet_length(convert_to(body, 'UTF8')) <= ${response_cap} THEN body END FROM response")
    }
}

fn bound_filter(filter: &Value) -> Result<(), VectorPgError> {
    const MAX_NODES: usize = 1024;
    const MAX_DEPTH: usize = 24;
    const MAX_STRING: usize = 8192;
    let too_large = || VectorPgError::new(413, "Vector filter exceeds its complexity budget");
    let mut pending = vec![(filter, 0)];
    let mut remaining = MAX_NODES;
    while let Some((value, depth)) = pending.pop() {
        if depth > MAX_DEPTH || remaining == 0 {
            return Err(too_large());
        }
        remaining -= 1;
        let available = remaining.saturating_sub(pending.len());
        match value {
            Value::Array(items) if items.len() <= available => {
                pending.extend(items.iter().map(|value| (value, depth + 1)))
            }
            Value::Object(items)
                if items.len() <= available && items.keys().all(|key| key.len() <= MAX_STRING) =>
            {
                pending.extend(items.values().map(|value| (value, depth + 1)));
            }
            Value::Array(_) | Value::Object(_) => return Err(too_large()),
            Value::String(text) if text.len() > MAX_STRING => return Err(too_large()),
            _ => (),
        }
    }
    Ok(())
}
