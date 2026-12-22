use serde_json::value::RawValue;
use sqlx::PgPool;

use super::factory_projects::is_uuid;

const DEFAULT_BODY: &str = r#"{"thresholds":[14400,86400,259200]}"#;

const THRESHOLDS_SQL: &str = "\
SELECT \
  EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid) AS project_exists, \
  (SELECT (s.config->'thresholdsSeconds')::text FROM queue_health_settings AS s \
     WHERE s.org_id = $1 AND s.factory_project_id = $3::text) AS thresholds";

pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    id: &str,
) -> Result<Option<String>, sqlx::Error> {
    if !is_uuid(id) {
        return Ok(None);
    }
    let (exists, thresholds) = sqlx::query_as::<_, (bool, Option<String>)>(THRESHOLDS_SQL)
        .bind(org_id)
        .bind(id)
        .bind(id)
        .fetch_one(pool)
        .await?;
    if !exists {
        return Ok(None);
    }
    Ok(Some(
        thresholds
            .as_deref()
            .and_then(encode_thresholds)
            .unwrap_or_else(|| DEFAULT_BODY.to_owned()),
    ))
}

fn encode_thresholds(raw: &str) -> Option<String> {
    let values: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
    if values.is_empty() {
        return None;
    }

    let mut body = String::from("{\"thresholds\":[");
    let mut previous = None;
    let mut buffer = ryu_js::Buffer::new();
    for value in values {
        let value = value.get().parse::<f64>().ok()?;
        if !value.is_finite() || previous.is_some_and(|previous| value <= previous) {
            return None;
        }
        if previous.is_some() {
            body.push(',');
        }
        body.push_str(buffer.format_finite(value));
        previous = Some(value);
    }
    body.push_str("]}");
    Some(body)
}
