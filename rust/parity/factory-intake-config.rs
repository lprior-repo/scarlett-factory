//! Native read of `GET /web/intake/config` (installed `routes/intake.js`, GET handler).
//!
//! Vendor path: `node_modules/@mastra/factory/dist/routes/intake.js` (handler after
//! `intake.ensureReady()`), `storage/domains/intake/base.js` `getConfig` (stored row or
//! `DEFAULT_INTAKE_CONFIG = {}`, then one entry per registered integration id in registration
//! order, defaulting to `{ enabled: false, sourceIds: null }`).
//!
//! Tenant resolution (401/403) is the caller's job; this module only takes a resolved org id.
//!
//! Fail-closed rules: the cases below return `Ok(None)` so the Node original answers.
//! - `intake_ready` is false: the caller has not run `ensure_intake_ready`, whose side effects
//!   (such as legacy folding) this read depends on.
//! - A registered integration id is an Object.prototype name, which `saved[id]` would read
//!   through the prototype chain.
//! - The stored text does not parse under V8's `JSON.parse` rules.
//!
//! The projection is built as a JavaScript value (`JsValue`), so the body that
//! `JSON.stringify` writes has the vendor's key order and number text for any stored selection,
//! including all-digit keys, floats and integers beyond 2^53. The stored text is the
//! `config::text` that `pg` hands to `JSON.parse`.

use indexmap::IndexMap;
use sqlx::PgPool;

use super::factory_js_text::{JsValue, js_units, json_value};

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

/// `GET /web/intake/config` for an already-resolved organization.
///
/// `Ok(None)` means "defer to the Node original". Read-only, so deferring after a database
/// error is also safe.
pub(super) async fn get_config(
    pool: &PgPool,
    org_id: &str,
    integration_ids: &[&str],
    intake_ready: bool,
) -> Result<Option<JsValue>, sqlx::Error> {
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
    config: &serde_json::Value,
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
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|value| value.as_object().cloned())
    {
        Some(object) => object,
        None => serde_json::Map::new(),
    };
    if let Some(patch) = config.as_object() {
        merged.extend(patch.clone());
    }
    let merged = serde_json::Value::Object(merged);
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
///
/// `structuredClone(row.config ?? {})`, then `saved[id] ?? default` per id. A missing row or a
/// JSON null reads as `{}`. A non-object reads every id as absent, as `saved[id]` does.
fn config_for(stored: Option<&str>, integration_ids: &[&str]) -> Option<JsValue> {
    let saved = match stored {
        None => None,
        Some(text) => Some(json_value(text.as_bytes()).ok()?),
    };
    let mut out: IndexMap<Vec<u16>, JsValue> = IndexMap::new();
    for &id in integration_ids {
        if OBJECT_PROTOTYPE_NAMES.contains(&id) {
            return None;
        }
        // An array or string stored config answers `saved[id]` with its indices, `length`
        // and prototype members. Those reads are not modelled here, so the Node original answers.
        if matches!(saved, Some(JsValue::Array(_) | JsValue::String(_)))
            && (is_canonical_index(id) || ARRAY_STRING_MEMBER_NAMES.contains(&id))
        {
            return None;
        }
        // `saved[id] ?? default`: a stored null reads as absent.
        let selection = match saved.as_ref().and_then(|saved| saved.get(id)) {
            None | Some(JsValue::Null) => default_selection(),
            Some(value) => value.clone(),
        };
        // Duplicate ids keep the first position and take the last value, as `Object.fromEntries`.
        out.insert(js_units(id), selection);
    }
    Some(JsValue::Object(out))
}

/// Any all-digit id: a potential array index or string index, which the read does not model.
fn is_canonical_index(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
}

/// `Array.prototype` and `String.prototype` members (and `length`) that `saved[id]` would read
/// off an array or string stored config.
const ARRAY_STRING_MEMBER_NAMES: &[&str] = &[
    "length", "at", "concat", "copyWithin", "fill", "find", "findIndex", "findLast",
    "findLastIndex", "lastIndexOf", "pop", "push", "reverse", "shift", "unshift", "slice",
    "sort", "splice", "includes", "indexOf", "join", "keys", "entries", "values", "forEach",
    "filter", "flat", "flatMap", "map", "every", "some", "reduce", "reduceRight",
    "toLocaleString", "toString", "toReversed", "toSorted", "toSpliced", "with", "charAt",
    "charCodeAt", "codePointAt", "endsWith", "isWellFormed", "localeCompare", "match",
    "matchAll", "normalize", "padEnd", "padStart", "repeat", "replace", "replaceAll", "search",
    "split", "startsWith", "substring", "substr", "toLocaleLowerCase", "toLocaleUpperCase",
    "toLowerCase", "toUpperCase", "toWellFormed", "trim", "trimStart", "trimEnd", "trimLeft",
    "trimRight", "valueOf", "anchor", "big", "blink", "bold", "fixed", "fontcolor", "fontsize",
    "italics", "link", "small", "strike", "sub", "sup", "constructor", "hasOwnProperty",
    "isPrototypeOf", "propertyIsEnumerable", "__proto__", "__defineGetter__",
    "__defineSetter__", "__lookupGetter__", "__lookupSetter__",
];

/// `{ enabled: false, sourceIds: null }`, the vendor's default selection.
fn default_selection() -> JsValue {
    JsValue::Object(
        [
            (js_units("enabled"), JsValue::Bool(false)),
            (js_units("sourceIds"), JsValue::Null),
        ]
        .into_iter()
        .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::factory_js_text::json_stringify;
    use super::*;

    fn text(stored: Option<&str>, ids: &[&str]) -> String {
        json_stringify(&config_for(stored, ids).expect("native"))
    }

    #[test]
    fn missing_row_yields_default_per_registered_integration() {
        assert_eq!(
            text(None, &["linear", "github"]),
            r#"{"linear":{"enabled":false,"sourceIds":null},"github":{"enabled":false,"sourceIds":null}}"#
        );
    }

    #[test]
    fn stored_selection_is_verbatim_in_registration_order_and_unregistered_dropped() {
        let stored = r#"{"zeta":{"enabled":true,"sourceIds":["a"]},"github":{"enabled":true,"sourceIds":null,"x":[1,"b"]}}"#;
        assert_eq!(
            text(Some(stored), &["github", "linear"]),
            r#"{"github":{"enabled":true,"sourceIds":null,"x":[1,"b"]},"linear":{"enabled":false,"sourceIds":null}}"#
        );
    }

    #[test]
    fn empty_registration_yields_empty_object() {
        assert_eq!(
            text(Some(r#"{"github":{"enabled":true}}"#), &[]),
            "{}"
        );
    }

    #[test]
    fn stored_null_selection_reads_as_default() {
        assert_eq!(
            text(Some(r#"{"github":null}"#), &["github"]),
            r#"{"github":{"enabled":false,"sourceIds":null}}"#
        );
    }

    #[test]
    fn non_object_config_reads_every_id_as_default() {
        for stored in ["[1]", r#""x""#, "null", "5"] {
            assert_eq!(
                text(Some(stored), &["github"]),
                r#"{"github":{"enabled":false,"sourceIds":null}}"#
            );
        }
    }

    #[test]
    fn integer_keys_sort_first_and_numbers_are_reformatted_as_javascript_does() {
        assert_eq!(
            text(
                Some(r#"{"github":{"n":1.0,"b":1,"2":9007199254740993,"1":1.5e300}}"#),
                &["github"]
            ),
            r#"{"github":{"1":1.5e+300,"2":9007199254740992,"n":1,"b":1}}"#
        );
    }

    #[test]
    fn registered_digit_ids_sort_before_names() {
        assert_eq!(
            text(None, &["linear", "10"]),
            r#"{"10":{"enabled":false,"sourceIds":null},"linear":{"enabled":false,"sourceIds":null}}"#
        );
    }

    #[test]
    fn defers_on_prototype_names_and_unparseable_text() {
        assert!(config_for(None, &["constructor"]).is_none());
        assert!(config_for(None, &["__proto__"]).is_none());
        assert!(config_for(Some("{"), &["github"]).is_none());
    }

    #[test]
    fn defers_on_array_and_string_index_and_member_reads() {
        for stored in [r#"["x"]"#, r#""abc""#] {
            assert!(config_for(Some(stored), &["0"]).is_none());
            assert!(config_for(Some(stored), &["10"]).is_none());
            assert!(config_for(Some(stored), &["length"]).is_none());
            assert!(config_for(Some(stored), &["map"]).is_none());
        }
    }
}
