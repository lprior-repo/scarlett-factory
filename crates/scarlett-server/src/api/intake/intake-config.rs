use serde_json::{Map, Value, json};
use sqlx::PgPool;

const CONFIG_SQL: &str = "SELECT config::text FROM intake_org_settings WHERE org_id = $1";

const OBJECT_PROTOTYPE_NAMES: [&str; 12] = [
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "toLocaleString",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

pub(super) async fn get_config(
    pool: &PgPool,
    org_id: &str,
    integration_ids: &[&str],
    intake_ready: bool,
) -> Result<Option<Value>, sqlx::Error> {
    if !intake_ready {
        return Ok(None);
    }
    let stored: Option<Option<String>> = sqlx::query_scalar(CONFIG_SQL)
        .bind(org_id)
        .fetch_optional(pool)
        .await?;
    let stored = stored.flatten();
    Ok(config_for(stored.as_deref(), integration_ids))
}
pub(super) async fn get_scoped_config(
    pool: &PgPool,
    org: &str,
    project: Option<&str>,
    integrations: &[&str],
) -> Result<Option<Value>, sqlx::Error> {
    let Some(project) = project else {
        return get_config(pool, org, integrations, true).await;
    };
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT (COALESCE((SELECT config FROM intake_org_settings WHERE org_id=$1), '{}'::jsonb)
              || COALESCE((SELECT config FROM intake_project_settings WHERE org_id=$1 AND factory_project_id=$2), '{}'::jsonb))::text",
    )
    .bind(org).bind(project).fetch_one(pool).await?;
    Ok(config_for(stored.as_deref(), integrations))
}

pub(super) async fn github_import_config(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(
            (SELECT config->'github' FROM intake_project_settings WHERE org_id=$1 AND factory_project_id=$2),
            (SELECT config->'github' FROM intake_org_settings WHERE org_id=$1)
         )::text",
    )
    .bind(org).bind(project).fetch_one(pool).await?;
    Ok(stored.as_deref().and_then(|value| serde_json::from_str(value).ok())
        .map(|selection: Value| json!({"github": selection})))
}

pub(super) async fn merge_config(
    pool: &PgPool,
    org_id: &str,
    project: Option<&str>,
    config: Value,
) -> Result<(), sqlx::Error> {
    match project {
        Some(project) => sqlx::query(
            "INSERT INTO intake_project_settings AS s (id, org_id, config, factory_project_id, created_at, updated_at)
             VALUES (gen_random_uuid(), $1, $2, $3, statement_timestamp(), statement_timestamp())
             ON CONFLICT (org_id, factory_project_id) DO UPDATE
             SET config=s.config || EXCLUDED.config, updated_at=statement_timestamp()",
        ).bind(org_id).bind(config).bind(project).execute(pool).await?,
        None => sqlx::query(
            "INSERT INTO intake_org_settings AS s (id, org_id, config, created_at, updated_at)
             VALUES (gen_random_uuid(), $1, $2, statement_timestamp(), statement_timestamp())
             ON CONFLICT (org_id) DO UPDATE
             SET config=(CASE WHEN jsonb_typeof(s.config)='object' THEN s.config ELSE '{}'::jsonb END)
                 || EXCLUDED.config, updated_at=statement_timestamp()",
        ).bind(org_id).bind(config).execute(pool).await?,
    };
    Ok(())
}

fn config_for(stored: Option<&str>, integration_ids: &[&str]) -> Option<Value> {
    let saved = match stored {
        None => Map::new(),
        Some(text) => match serde_json::from_str::<Value>(text).ok()? {
            Value::Null => Map::new(),
            Value::Object(map) => map,
            _ => return None,
        },
    };

    let mut out = Map::new();
    for &id in integration_ids {
        if OBJECT_PROTOTYPE_NAMES.contains(&id) || is_all_digits(id) {
            return None;
        }
        let selection = match saved.get(id) {
            None | Some(Value::Null) => json!({ "enabled": false, "sourceIds": null }),
            Some(value) => {
                if !is_native_safe(value) {
                    return None;
                }
                value.clone()
            }
        };
        out.insert(id.to_owned(), selection);
    }
    Some(Value::Object(out))
}

fn is_all_digits(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit())
}

fn is_native_safe(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => true,
        Value::Number(number) => {
            if let Some(n) = number.as_u64() {
                n <= MAX_SAFE_INTEGER
            } else if let Some(n) = number.as_i64() {
                n.unsigned_abs() <= MAX_SAFE_INTEGER
            } else {
                false
            }
        }
        Value::Array(items) => items.iter().all(is_native_safe),
        Value::Object(map) => map
            .iter()
            .all(|(key, child)| !is_all_digits(key) && is_native_safe(child)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_row_yields_default_per_registered_integration() {
        let out = config_for(None, &["linear", "github"]).expect("native");
        assert_eq!(
            out.to_string(),
            r#"{"linear":{"enabled":false,"sourceIds":null},"github":{"enabled":false,"sourceIds":null}}"#
        );
    }

    #[test]
    fn stored_selection_is_verbatim_in_registration_order_and_unregistered_dropped() {
        let stored = r#"{"zeta":{"enabled":true,"sourceIds":["a"]},"github":{"enabled":true,"sourceIds":null,"x":[1,"b"]}}"#;
        let out = config_for(Some(stored), &["github", "linear"]).expect("native");
        assert_eq!(
            out.to_string(),
            r#"{"github":{"enabled":true,"sourceIds":null,"x":[1,"b"]},"linear":{"enabled":false,"sourceIds":null}}"#
        );
    }

    #[test]
    fn empty_registration_yields_empty_object() {
        assert_eq!(
            config_for(Some(r#"{"github":{"enabled":true}}"#), &[])
                .unwrap()
                .to_string(),
            "{}"
        );
    }

    #[test]
    fn stored_null_selection_reads_as_default() {
        let out = config_for(Some(r#"{"github":null}"#), &["github"]).expect("native");
        assert_eq!(
            out.to_string(),
            r#"{"github":{"enabled":false,"sourceIds":null}}"#
        );
    }

    #[test]
    fn defers_on_non_object_config_and_unsafe_shapes() {
        assert!(config_for(Some("[1]"), &["github"]).is_none());
        assert!(config_for(Some(r#""x""#), &["github"]).is_none());
        assert!(config_for(Some("null"), &["github"]).is_some());
        assert!(config_for(None, &["constructor"]).is_none());
        assert!(config_for(None, &["__proto__"]).is_none());
        assert!(config_for(None, &["10"]).is_none());
        assert!(config_for(Some(r#"{"github":{"n":1.0}}"#), &["github"]).is_none());
        assert!(config_for(Some(r#"{"github":{"n":{"7":1}}}"#), &["github"]).is_none());
        assert!(config_for(Some(r#"{"github":{"n":9007199254740993}}"#), &["github"]).is_none());
    }
}
