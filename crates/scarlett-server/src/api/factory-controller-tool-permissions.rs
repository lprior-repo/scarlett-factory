use scarlett_runtime::{
    session_runtime::LiveSession,
    turn::{approval_park::ApprovalHub, controller_turn::ToolPermission},
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

pub(super) struct Scoped {
    pub(super) pool: PgPool,
    pub(super) hub: Arc<ApprovalHub>,
    pub(super) thread: String,
    pub(super) resource: String,
    pub(super) session: Option<Arc<LiveSession>>,
    pub(super) dispatched: bool,
}

impl Scoped {
    pub(super) async fn resolve(&self, tool: &str) -> ToolPermission {
        let Ok(Some(metadata)) = sqlx::query_scalar::<_, Option<Value>>(
            r#"SELECT metadata FROM scarlett_threads WHERE id=$1 AND "resourceId"=$2"#,
        )
        .bind(&self.thread)
        .bind(&self.resource)
        .fetch_optional(&self.pool)
        .await
        else {
            return ToolPermission::Unavailable;
        };
        let session = self
            .session
            .as_ref()
            .and_then(|session| session.state().policy(tool));
        let granted = self
            .hub
            .with_state(|state| {
                state.always_allowed().iter().any(|(name, thread)| {
                    thread.as_deref() == Some(self.thread.as_str())
                        && category(tool).is_some_and(|kind| category(name) == Some(kind))
                })
            })
            .unwrap_or(false);
        decide(
            metadata.as_ref(),
            tool,
            session.as_ref(),
            granted,
            self.dispatched,
        )
    }
}

fn category(tool: &str) -> Option<&'static str> {
    match tool {
        "factory_read_file" => Some("read"),
        "factory_apply_patch" | "factory_write_plan" => Some("edit"),
        "factory_publish" | "run_cargo_check" | "run_cargo_test" => Some("execute"),
        "factory_report_outcome" | "ask_user" | "submit_plan" => Some("other"),
        _ => None,
    }
}

fn decision(value: &Value) -> Option<ToolPermission> {
    match value.as_str()? {
        "allow" => Some(ToolPermission::Allow),
        "ask" => Some(ToolPermission::Ask),
        "deny" => Some(ToolPermission::Deny),
        _ => None,
    }
}

type RuleMap<'a> = Option<&'a Map<String, Value>>;

pub(in crate::units) fn valid_rules(value: &Value) -> bool {
    parse_rules(Some(value)).is_ok()
}

fn parse_rules(value: Option<&Value>) -> Result<(RuleMap<'_>, RuleMap<'_>), ()> {
    let Some(value) = value else {
        return Ok((None, None));
    };
    let map = value.as_object().ok_or(())?;
    if map
        .keys()
        .any(|key| !matches!(key.as_str(), "categories" | "tools"))
    {
        return Err(());
    }
    let categories = map
        .get("categories")
        .map(|value| value.as_object().ok_or(()))
        .transpose()?;
    let tools = map
        .get("tools")
        .map(|value| value.as_object().ok_or(()))
        .transpose()?;
    if categories.is_some_and(|map| {
        map.iter().any(|(key, value)| {
            !matches!(key.as_str(), "read" | "edit" | "execute" | "mcp" | "other")
                || decision(value).is_none()
        })
    }) || tools.is_some_and(|map| {
        map.iter()
            .any(|(key, value)| key.is_empty() || decision(value).is_none())
    }) {
        return Err(());
    }
    Ok((categories, tools))
}

fn decide(
    metadata: Option<&Value>,
    tool: &str,
    session: Option<&Value>,
    granted: bool,
    dispatched: bool,
) -> ToolPermission {
    if metadata.is_some_and(|metadata| {
        ["disabledTools", "disabledBuiltinTools"]
            .into_iter()
            .any(|key| {
                metadata[key]
                    .as_array()
                    .is_some_and(|tools| tools.iter().any(|entry| entry == tool))
            })
    }) || metadata
        .and_then(|value| value.pointer("/permissionRules/tools"))
        .and_then(|rules| rules.get(tool))
        .and_then(decision)
        == Some(ToolPermission::Deny)
    {
        return ToolPermission::Deny;
    }
    if metadata.is_some_and(|value| !value.is_null() && !value.is_object()) {
        return ToolPermission::Ask;
    }
    let Ok((categories, tools)) =
        parse_rules(metadata.and_then(|value| value.get("permissionRules")))
    else {
        return ToolPermission::Ask;
    };
    if let Some(named) = tools.and_then(|rules| rules.get(tool)).or(session) {
        return decision(named).unwrap_or(ToolPermission::Ask);
    }
    let policy = category(tool)
        .and_then(|name| categories?.get(name))
        .and_then(decision);
    if tool == "factory_publish" {
        return if policy == Some(ToolPermission::Deny) {
            ToolPermission::Deny
        } else {
            ToolPermission::Ask
        };
    }
    if policy == Some(ToolPermission::Deny) {
        return ToolPermission::Deny;
    }
    if granted {
        return ToolPermission::Allow;
    }
    if let Some(policy) = policy {
        return policy;
    }
    if tool == "factory_write_plan" || (dispatched && tool == "factory_report_outcome") {
        return ToolPermission::Allow;
    }
    if cfg!(target_os = "linux") && tool == "factory_read_file" {
        ToolPermission::Allow
    } else {
        ToolPermission::Default
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn saved_rules_control_actual_run_admission() {
        let allow = json!("allow");
        let deny = json!({"permissionRules":{"tools":{"factory_report_outcome":"deny"}}});
        assert_eq!(
            decide(
                Some(&deny),
                "factory_report_outcome",
                Some(&allow),
                true,
                true
            ),
            ToolPermission::Deny
        );
        assert_eq!(
            decide(None, "factory_report_outcome", None, false, true),
            ToolPermission::Allow
        );
        let rules = json!({"permissionRules":{"categories":{"execute":"allow"}}});
        assert_eq!(
            decide(Some(&rules), "factory_publish", None, true, true),
            ToolPermission::Ask
        );
        assert_eq!(
            decide(Some(&rules), "factory_publish", Some(&allow), false, false),
            ToolPermission::Allow
        );
        let ask = json!({"permissionRules":{"categories":{"edit":"ask","other":"ask"}}});
        for tool in ["factory_write_plan", "factory_report_outcome"] {
            assert_eq!(
                decide(Some(&ask), tool, None, false, true),
                ToolPermission::Ask
            );
            assert_eq!(
                decide(Some(&ask), tool, None, true, true),
                ToolPermission::Allow
            );
        }
        let category_deny = json!({"permissionRules":{"categories":{"edit":"deny"}}});
        assert_eq!(
            decide(
                Some(&category_deny),
                "factory_apply_patch",
                None,
                true,
                true
            ),
            ToolPermission::Deny
        );
        for tool in ["ask_user", "factory_publish", "run_cargo_test"] {
            for key in ["disabledTools", "disabledBuiltinTools"] {
                let disabled = json!({(key):[tool]});
                assert_eq!(
                    decide(Some(&disabled), tool, Some(&allow), true, true),
                    ToolPermission::Deny
                );
            }
        }
        let malformed = json!({"permissionRules":{"tools":{"factory_publish":true}}});
        assert_eq!(
            decide(
                Some(&malformed),
                "factory_publish",
                Some(&allow),
                true,
                true
            ),
            ToolPermission::Ask
        );
    }
}
