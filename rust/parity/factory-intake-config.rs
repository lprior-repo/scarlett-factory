//! Native read of `GET /web/intake/config` (installed `routes/intake.js`, GET handler).
//!
//! Vendor path: `node_modules/@mastra/factory/dist/routes/intake.js` (handler after
//! `intake.ensureReady()`), `storage/domains/intake/base.js` `getConfig` (stored row or
//! `DEFAULT_INTAKE_CONFIG = {}`, then one entry per registered integration id in registration
//! order, defaulting to `{ enabled: false, sourceIds: null }`).
//!
//! Tenant resolution (401/403) is the caller's job; this module only takes a resolved org id.
//!
//! Fail-closed rules: every case below returns `Ok(None)` so the Node original answers.
//! - `intake_ready` is false: the caller has not run `ensure_intake_ready`, whose side effects
//!   (such as legacy folding) this read depends on.
//! - The stored `config` is not a JSON object or null.
//! - A registered integration id is an Object.prototype name (`saved[id]` would read the
//!   inherited member) or all digits (JS orders those keys first).
//! - A returned selection contains an all-digit key (JS reorders it), a number that is not an
//!   integer within ±(2^53 - 1) (JS reformats or rounds it), or any float.
//!
//! Stored selections are returned verbatim, as the vendor does. `config::text` is used so
//! PostgreSQL's `jsonb` key order and text are the ones `pg` hands to `JSON.parse`.
//! Requires `serde_json` with `preserve_order`.

use serde_json::{Map, Value, json};
use sqlx::PgPool;

const CONFIG_SQL: &str = "SELECT config::text FROM intake_org_settings WHERE org_id = $1";

/// `Object.prototype` members that `saved[id]` would read through the prototype chain.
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

/// `GET /web/intake/config` for an already-resolved organization.
///
/// `Ok(None)` means "defer to the Node original". Read-only, so deferring after a database
/// error is also safe.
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
    // No row, or a row whose config is SQL NULL, both read as the default `{}`.
    let stored = stored.flatten();
    Ok(config_for(stored.as_deref(), integration_ids))
}
/// Merge submitted, already-validated integration selections into the organization config.
/// Mirrors `IntakeStorage.mergeConfig` (storage/domains/intake/base.js:386-392).
pub(super) async fn merge_config(
    pool: &PgPool,
    org_id: &str,
    config: &Value,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *transaction)
        .await?;
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT config::text FROM intake_org_settings WHERE org_id = $1 FOR UPDATE",
    )
    .bind(org_id)
    .fetch_optional(&mut *transaction)
    .await?;
    let mut merged = match stored
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|value| value.as_object().cloned())
    {
        Some(object) => object,
        None => Map::new(),
    };
    if let Some(patch) = config.as_object() {
        merged.extend(patch.clone());
    }
    let merged = Value::Object(merged);
    sqlx::query(
        "INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, statement_timestamp(), statement_timestamp()) \
         ON CONFLICT (org_id) DO UPDATE SET config = EXCLUDED.config, updated_at = statement_timestamp()",
    )
    .bind(org_id)
    .bind(merged)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// Pure projection of the stored `config` text onto the registered integration ids.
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
        // `saved[id] ?? default`: a stored null reads as absent.
        let selection = match saved.get(id) {
            None | Some(Value::Null) => json!({ "enabled": false, "sourceIds": null }),
            Some(value) => {
                if !is_native_safe(value) {
                    return None;
                }
                value.clone()
            }
        };
        // Duplicate ids keep the first position and take the last value, as `Object.fromEntries`.
        out.insert(id.to_owned(), selection);
    }
    Some(Value::Object(out))
}

/// JS orders all-digit keys ascending before string keys. Rejecting every all-digit key is
/// stricter than the exact array-index range, and therefore safe.
fn is_all_digits(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit())
}

/// True when `serde_json` and `JSON.parse` + `JSON.stringify` agree on every byte of `value`.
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
