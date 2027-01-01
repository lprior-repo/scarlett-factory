use scarlett_runtime::{
    session_runtime::LiveSession,
    turn::{approval_park::ApprovalHub, controller_turn::ToolPermission},
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Chat,
    Dispatched,
    Unattended,
}

pub(super) struct Scoped {
    pub(super) pool: PgPool,
    pub(super) hub: Arc<ApprovalHub>,
    pub(super) thread: String,
    pub(super) resource: String,
    pub(super) session: Option<Arc<LiveSession>>,
    pub(super) origin: Origin,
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
        let Some(kind) = category(tool) else {
            return decide(metadata.as_ref(), tool, session.as_ref(), false, self.origin);
        };
        let live = self
            .hub
            .with_state(|state| {
                state.always_allowed().iter().any(|(name, thread)| {
                    thread.as_deref() == Some(self.thread.as_str())
                        && category(name) == Some(kind)
                })
            })
            .unwrap_or(false);
        let stored = match sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS (
                SELECT 1 FROM controller_thread_category_grants grants
                JOIN scarlett_threads threads ON threads.id = grants.thread_id
                WHERE grants.thread_id = $1 AND grants.resource_id = $2
                    AND threads."resourceId" = $2 AND grants.category = $3
            )"#,
        )
        .bind(&self.thread)
        .bind(&self.resource)
        .bind(kind)
        .fetch_one(&self.pool)
        .await
        {
            Ok(granted) => granted,
            Err(error) => {
                tracing::error!(%error, "controller durable tool grant lookup failed");
                return ToolPermission::Unavailable;
            }
        };
        let granted = live || stored;
        decide(
            metadata.as_ref(),
            tool,
            session.as_ref(),
            granted,
            self.origin,
        )
    }
}

pub(in crate::units::factory_scarlett_api_agent_controller) fn category(
    tool: &str,
) -> Option<&'static str> {
    match tool {
        "factory_read_file" | "factory_review_source" => Some("read"),
        "factory_apply_patch" | "factory_write_plan" => Some("edit"),
        "factory_publish" | "run_cargo_check" | "run_cargo_test" | "factory_review_mutation" => {
            Some("execute")
        }
        "factory_report_outcome" | "factory_record_review_verdict" | "ask_user" | "submit_plan" => {
            Some("other")
        }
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
    origin: Origin,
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
        return match policy {
            Some(ToolPermission::Deny) => ToolPermission::Deny,
            None | Some(ToolPermission::Allow) if origin == Origin::Unattended => {
                ToolPermission::Allow
            }
            _ => ToolPermission::Ask,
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
    if origin == Origin::Unattended
        || tool == "factory_write_plan"
        || (origin == Origin::Dispatched
            && matches!(
                tool,
                "factory_report_outcome"
                    | "factory_review_source"
                    | "factory_review_mutation"
                    | "factory_record_review_verdict"
            ))
    {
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
                Origin::Dispatched
            ),
            ToolPermission::Deny
        );
        assert_eq!(
            decide(
                None,
                "factory_report_outcome",
                None,
                false,
                Origin::Dispatched
            ),
            ToolPermission::Allow
        );
        let rules = json!({"permissionRules":{"categories":{"execute":"allow"}}});
        assert_eq!(
            decide(
                Some(&rules),
                "factory_publish",
                None,
                true,
                Origin::Dispatched
            ),
            ToolPermission::Ask
        );
        assert_eq!(
            decide(
                Some(&rules),
                "factory_publish",
                Some(&allow),
                false,
                Origin::Chat
            ),
            ToolPermission::Allow
        );
        let ask = json!({"permissionRules":{"categories":{"edit":"ask","other":"ask"}}});
        for tool in ["factory_write_plan", "factory_report_outcome"] {
            assert_eq!(
                decide(Some(&ask), tool, None, false, Origin::Dispatched),
                ToolPermission::Ask
            );
            assert_eq!(
                decide(Some(&ask), tool, None, true, Origin::Dispatched),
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
                Origin::Dispatched
            ),
            ToolPermission::Deny
        );
        for tool in ["ask_user", "factory_publish", "run_cargo_test"] {
            for key in ["disabledTools", "disabledBuiltinTools"] {
                let disabled = json!({(key):[tool]});
                assert_eq!(
                    decide(
                        Some(&disabled),
                        tool,
                        Some(&allow),
                        true,
                        Origin::Dispatched
                    ),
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
                Origin::Dispatched
            ),
            ToolPermission::Ask
        );
    }

    #[test]
    fn unattended_runs_use_their_tools_unless_a_saved_rule_says_otherwise() {
        for tool in ["factory_apply_patch", "run_cargo_test", "factory_publish"] {
            assert_eq!(
                decide(None, tool, None, false, Origin::Unattended),
                ToolPermission::Allow
            );
            assert_ne!(
                decide(None, tool, None, false, Origin::Dispatched),
                ToolPermission::Allow
            );
        }
        for (rule, expected) in [("ask", ToolPermission::Ask), ("deny", ToolPermission::Deny)] {
            for saved in [
                json!({"permissionRules":{"categories":{"execute":rule}}}),
                json!({"permissionRules":{"tools":{"factory_publish":rule}}}),
            ] {
                assert_eq!(
                    decide(
                        Some(&saved),
                        "factory_publish",
                        None,
                        false,
                        Origin::Unattended
                    ),
                    expected
                );
            }
        }
    }
}
