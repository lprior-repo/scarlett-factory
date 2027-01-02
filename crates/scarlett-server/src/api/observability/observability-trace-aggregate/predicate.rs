use super::super::observability_scope::ObservabilityScope;
use super::super::observability_trace_query::{Planned, compile_root};
use serde_json::{Value, json};

const WS: &str = " \t\n\r\x0b\x0c\u{00a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";
const TAGS: &str = "jsonb_array_elements(CASE WHEN jsonb_typeof(c.tags) = 'array' THEN c.tags ELSE '[]'::jsonb END) AS t(value)";

pub(super) fn metadata_string_sql(index: usize) -> String {
    format!(
        "CASE WHEN jsonb_typeof(c.metadata -> ${index}::text) = 'string' THEN NULLIF(btrim(c.metadata ->> ${index}::text, '{WS}'), '') END"
    )
}

fn field_sql(field: &str, binds: &mut Vec<Value>) -> Option<String> {
    if let Some(key) = field.strip_prefix("metadata.") {
        binds.push(json!(key));
        return Some(metadata_string_sql(binds.len()));
    }
    Some(match field {
        "status" => "CASE WHEN c.\"error\" IS NOT NULL THEN 'error' ELSE 'success' END".into(),
        "durationMs" => {
            "(EXTRACT(EPOCH FROM (c.\"endedAt\" - c.\"startedAt\"))::numeric * 1000)".into()
        }
        "traceId" | "threadId" | "resourceId" | "runId" | "sessionId" | "userId"
        | "organizationId" | "requestId" | "serviceName" | "experimentId" | "startedAt"
        | "endedAt" | "timeToFirstChunkMs" | "timeToFirstTokenMs" | "entityId" | "entityName"
        | "entityType" | "name" | "spanType" | "environment" | "outcome" | "stopReason" => {
            format!("c.\"{field}\"")
        }
        _ => return None,
    })
}

fn parameter(field: &str, value: &Value, binds: &mut Vec<Value>) -> Option<String> {
    let index = binds.len() + 1;
    Some(match field {
        "startedAt" | "endedAt" => {
            binds.push(json!(value.as_str()?));
            format!("(${index}::timestamptz AT TIME ZONE 'UTC')")
        }
        "durationMs" => {
            binds.push(json!(ryu_js::Buffer::new().format_finite(value.as_f64()?)));
            format!("${index}::text::numeric")
        }
        "timeToFirstChunkMs" | "timeToFirstTokenMs" => {
            binds.push(json!(value.as_f64()?));
            format!("${index}::float8")
        }
        _ => {
            binds.push(json!(value.as_str()?));
            format!("${index}::text")
        }
    })
}

fn any_tag(condition: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM {TAGS} WHERE jsonb_typeof(t.value) = 'string' AND btrim(t.value #>> '{{}}', '{WS}') <> ''{condition})"
    )
}

pub(super) fn compile_where(
    plan: &Planned,
    binds: &mut Vec<Value>,
    scope: &ObservabilityScope,
) -> Option<String> {
    Some(match plan {
        Planned::Boolean { operator, args } => {
            let parts = args
                .iter()
                .map(|arg| compile_where(arg, binds, scope))
                .collect::<Option<Vec<_>>>()?;
            let join = if operator == "and" { " AND " } else { " OR " };
            format!("({})", parts.join(join))
        }
        Planned::Not(arg) => format!("NOT ({})", compile_where(arg, binds, scope)?),
        Planned::Presence { field, operator } => {
            let negate = if operator == "exists" { "" } else { "NOT " };
            if field == "tags" {
                format!("({negate}{})", any_tag(""))
            } else {
                let field = field_sql(field, binds)?;
                let not_null = if operator == "exists" { "NOT " } else { "" };
                format!("({field} IS {not_null}NULL)")
            }
        }
        Planned::Text {
            field,
            operator,
            value,
        } if field == "tags" => {
            let literal = parameter(field, value, binds)?;
            let contains = any_tag(&format!(
                " AND btrim(t.value #>> '{{}}', '{WS}') COLLATE \"C\" = {literal}"
            ));
            match operator.as_str() {
                "includes" => contains,
                "notIncludes" => format!("NOT {contains}"),
                _ => return None,
            }
        }
        Planned::Comparison {
            field,
            operator,
            value,
        } => {
            let expr = field_sql(field, binds)?;
            let literal = parameter(field, value, binds)?;
            match operator.as_str() {
                "ne" => format!("({expr} IS NULL OR {expr} <> {literal})"),
                op => {
                    let token = match op {
                        "eq" => "=",
                        "lt" => "<",
                        "lte" => "<=",
                        "gt" => ">",
                        "gte" => ">=",
                        _ => return None,
                    };
                    format!("({expr} IS NOT NULL AND {expr} {token} {literal})")
                }
            }
        }
        Planned::Membership {
            field,
            operator,
            values,
        } => {
            let expr = field_sql(field, binds)?;
            let values = values
                .iter()
                .map(|v| parameter(field, v, binds))
                .collect::<Option<Vec<_>>>()?
                .join(", ");
            match operator.as_str() {
                "in" => format!("({expr} IS NOT NULL AND {expr} IN ({values}))"),
                "notIn" => format!("({expr} IS NULL OR {expr} NOT IN ({values}))"),
                _ => return None,
            }
        }
        Planned::Relation {
            quantifier,
            predicate,
            ..
        } => {
            let mut idx = binds.len() + 1;
            let child = compile_root(predicate, "s", &mut idx, binds, scope);
            let related = scope.span_predicate("s.");
            let exists = format!(
                "EXISTS (SELECT 1 FROM public.scarlett_ai_spans s WHERE s.\"traceId\" = c.\"traceId\" AND {related} AND ({child}))"
            );
            if quantifier == "none" {
                format!("NOT ({exists})")
            } else {
                exists
            }
        }
        Planned::Text { .. } => return None,
    })
}
