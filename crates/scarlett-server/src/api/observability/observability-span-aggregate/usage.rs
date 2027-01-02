use std::fmt::Write as _;

use super::super::observability_scope::ObservabilityScope;

const INPUT_METRIC: &str = "scarlett_model_total_input_tokens";
const OUTPUT_METRIC: &str = "scarlett_model_total_output_tokens";
const REASONING_METRIC: &str = "scarlett_model_output_reasoning_tokens";
const CACHED_METRIC: &str = "scarlett_model_input_cache_read_tokens";
const COST_METRICS: &str =
    "'scarlett_model_total_input_tokens', 'scarlett_model_total_output_tokens'";
const USAGE_METRICS: &str = "'scarlett_model_total_input_tokens', 'scarlett_model_total_output_tokens', 'scarlett_model_output_reasoning_tokens', 'scarlett_model_input_cache_read_tokens'";

pub(super) fn append(sql: &mut String, scope: &ObservabilityScope) {
    let event_scope = scope.event_predicate("m.");
    sql.push_str(r#"), metric_rows AS MATERIALIZED (
        SELECT DISTINCT ON ((m.payload->>'metricId') COLLATE "C")
            m.payload->>'traceId' AS trace_id,m.payload->>'spanId' AS span_id,
            m.payload->>'name' AS metric_name,m.payload,
            CASE WHEN jsonb_typeof(m.payload->'value')='number' THEN (m.payload->>'value')::float8 END AS sample
        FROM public.scarlett_observability_events m
        WHERE m.kind='metric' AND m."timestamp">=$1::timestamptz
          AND "#);
    let _ = write!(sql, "{event_scope}");
    sql.push_str(
        r#"
          AND jsonb_typeof(m.payload->'metricId')='string'
          AND jsonb_typeof(m.payload->'value')='number'
          AND m.payload->>'name' IN ("#,
    );
    sql.push_str(USAGE_METRICS);
    sql.push_str(r#")
          AND EXISTS (SELECT 1 FROM selected x WHERE x."traceId"=m.payload->>'traceId' AND x."spanId"=m.payload->>'spanId')
        ORDER BY (m.payload->>'metricId') COLLATE "C",m."timestamp",m.id COLLATE "C"
    ), metric_fields AS MATERIALIZED (
        SELECT *,CASE WHEN metric_name IN ("#);
    sql.push_str(COST_METRICS);
    sql.push_str(r#") AND jsonb_typeof(payload->'estimatedCost')='number' THEN (payload->>'estimatedCost')::float8 END AS amount,
            CASE WHEN jsonb_typeof(payload->'costUnit')='string' THEN payload->>'costUnit' END AS unit,
            COALESCE(jsonb_typeof(payload->'costMetadata'->'error'),'null') <> 'null' AS has_error,
            COALESCE(payload->'costMetadata'->'error'='"partial_cost"'::jsonb,false) AS partial_cost
        FROM metric_rows
    ), priced AS MATERIALIZED (
        SELECT *,metric_name IN ("#);
    sql.push_str(COST_METRICS);
    sql.push_str(r#") AND amount IS NOT NULL AND unit IS NOT NULL AND (NOT has_error OR partial_cost) AS is_priced,
            metric_name IN ("#);
    sql.push_str(COST_METRICS);
    sql.push_str(
        r#") AND (has_error OR (amount IS NOT NULL AND unit IS NULL)) AS price_failed
        FROM metric_fields
    ), usage AS (
        SELECT trace_id,span_id,
            COALESCE(SUM(sample) FILTER (WHERE metric_name='"#,
    );
    sql.push_str(INPUT_METRIC);
    sql.push_str(
        r#"'),0)::float8 AS tokens_input,
            COALESCE(SUM(sample) FILTER (WHERE metric_name='"#,
    );
    sql.push_str(OUTPUT_METRIC);
    sql.push_str(
        r#"'),0)::float8 AS tokens_output,
            COALESCE(SUM(sample) FILTER (WHERE metric_name='"#,
    );
    sql.push_str(REASONING_METRIC);
    sql.push_str(
        r#"'),0)::float8 AS tokens_reasoning,
            COALESCE(SUM(sample) FILTER (WHERE metric_name='"#,
    );
    sql.push_str(CACHED_METRIC);
    sql.push_str(r#"'),0)::float8 AS tokens_cached,
            BOOL_OR(is_priced) AS has_priced_cost,SUM(amount) FILTER (WHERE is_priced) AS span_cost,
            BOOL_OR(is_priced) AND NOT BOOL_OR(price_failed) AS covered,TRUE AS usage_bearing,
            MIN(unit COLLATE "C") FILTER (WHERE is_priced) AS unit_min,MAX(unit COLLATE "C") FILTER (WHERE is_priced) AS unit_max
        FROM priced GROUP BY trace_id,span_id
    ), facts AS MATERIALIZED (
        SELECT s.*,COALESCE(u.tokens_input,0) AS tokens_input,COALESCE(u.tokens_output,0) AS tokens_output,
            COALESCE(u.tokens_reasoning,0) AS tokens_reasoning,COALESCE(u.tokens_cached,0) AS tokens_cached,
            COALESCE(u.has_priced_cost,false) AS has_priced_cost,u.span_cost,COALESCE(u.covered,false) AS covered,
            COALESCE(u.usage_bearing,false) AS usage_bearing,u.unit_min,u.unit_max
        FROM selected s LEFT JOIN usage u ON u.trace_id=s."traceId" AND u.span_id=s."spanId"
    )"#);
}
