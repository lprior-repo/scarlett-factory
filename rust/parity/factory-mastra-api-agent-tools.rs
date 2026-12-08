//! Tool-permission gate for the native agent generate path.
//!
//! Ports the approval resolution of `@mastra/core`'s agent controller
//! (`resolveToolApproval`, `node_modules/@mastra/core/dist/agent-controller-uT4kW9LT.js`
//! lines 5241-5260: per-tool deny, yolo, per-tool policy, tool grant, category grant,
//! category policy, then `ask`), the `activeTools` filter that drops denied categories
//! and tools (`resolveModeActiveTools`, lines 8888-8897), and the rule that a per-tool
//! deny deletes the tool from the toolsets (`buildToolsets`, lines 9111-9114).
//!
//! The generate request carries only `activeTools`. The rules, yolo flag and grants
//! live in session state this route does not read, so the native caller passes the
//! empty scope. Any tool still sent after the deny filters needs a native handler and
//! an approval path, neither of which this port has, so such a request proxies.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

/// A tool or category policy as the session stores it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    Allow,
    Deny,
    Ask,
}

/// The persisted `permissionRules` of a session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermissionRules {
    pub categories: BTreeMap<String, Policy>,
    pub tools: BTreeMap<String, Policy>,
}

/// The "allow for this session" grants a user made from approval prompts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grants {
    pub tools: BTreeSet<String>,
    pub categories: BTreeSet<String>,
}

/// Everything the gate reads for one run.
#[derive(Clone, Copy, Debug)]
pub struct PermissionScope<'a> {
    pub rules: &'a PermissionRules,
    pub grants: &'a Grants,
    pub yolo: bool,
}

/// The scope a generate request carries: no rules, no grants, yolo off.
pub static REQUEST_SCOPE: PermissionScope<'static> = PermissionScope {
    rules: &EMPTY_RULES,
    grants: &EMPTY_GRANTS,
    yolo: false,
};

static EMPTY_RULES: PermissionRules = PermissionRules {
    categories: BTreeMap::new(),
    tools: BTreeMap::new(),
};
static EMPTY_GRANTS: Grants = Grants {
    tools: BTreeSet::new(),
    categories: BTreeSet::new(),
};

/// `resolveToolApproval`: the effective policy for `tool` in `category`.
pub fn resolve_tool_approval(scope: PermissionScope<'_>, tool: &str, category: Option<&str>) -> Policy {
    let tool_policy = scope.rules.tools.get(tool).copied();
    if tool_policy == Some(Policy::Deny) {
        return Policy::Deny;
    }
    if scope.yolo {
        return Policy::Allow;
    }
    if let Some(policy) = tool_policy {
        return policy;
    }
    if scope.grants.tools.contains(tool) {
        return Policy::Allow;
    }
    if let Some(category) = category {
        if scope.grants.categories.contains(category) {
            return Policy::Allow;
        }
        if let Some(policy) = scope.rules.categories.get(category) {
            return *policy;
        }
    }
    Policy::Ask
}

/// The names of `active` that survive the deny filters, as `resolveModeActiveTools`
/// and `buildToolsets` apply them. A tool-level deny removes the tool outright. A
/// denied category drops its tools from the allowlist, so they are not sent.
pub fn tools_sent<'a>(
    scope: PermissionScope<'_>,
    active: &'a [String],
    category_of: impl Fn(&str) -> Option<&'static str>,
) -> Vec<&'a str> {
    active
        .iter()
        .map(String::as_str)
        .filter(|name| {
            if scope.rules.tools.get(*name) == Some(&Policy::Deny) {
                return false;
            }
            let denied_category = category_of(name)
                .is_some_and(|category| scope.rules.categories.get(category) == Some(&Policy::Deny));
            !denied_category
        })
        .collect()
}

/// Whether the native path can answer a request with `activeTools` against the
/// agent's `tools` without running any tool. `true` means no tool it would send is
/// defined on the agent, so the tool-less path is exact. `false` means the request
/// proxies.
///
/// An absent or non-string `activeTools` keeps the proxied path. Every
/// `activeTools` entry is checked against the agent's tools after the deny filters.
pub fn request_is_tool_less(input: &Value, agent: &Value) -> bool {
    let Some(active) = input.get("activeTools").and_then(Value::as_array) else {
        return false;
    };
    let Some(active) = active
        .iter()
        .map(|name| name.as_str().map(str::to_owned))
        .collect::<Option<Vec<String>>>()
    else {
        return false;
    };
    let agent_tools = agent.get("tools").and_then(Value::as_object);
    tools_sent(REQUEST_SCOPE, &active, |_| None)
        .into_iter()
        .all(|name| !agent_tools.is_some_and(|tools| tools.contains_key(name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules(tools: &[(&str, Policy)], categories: &[(&str, Policy)]) -> PermissionRules {
        PermissionRules {
            categories: categories.iter().map(|(k, v)| ((*k).into(), *v)).collect(),
            tools: tools.iter().map(|(k, v)| ((*k).into(), *v)).collect(),
        }
    }

    #[test]
    fn tool_deny_beats_yolo_and_grants() {
        let r = rules(&[("write_file", Policy::Deny)], &[]);
        let grants = Grants {
            tools: ["write_file".to_string()].into(),
            categories: BTreeSet::new(),
        };
        let scope = PermissionScope {
            rules: &r,
            grants: &grants,
            yolo: true,
        };
        assert_eq!(resolve_tool_approval(scope, "write_file", None), Policy::Deny);
    }

    #[test]
    fn yolo_allows_an_unruled_tool_but_tool_policy_ask_beats_category_allow() {
        let r = rules(&[("view", Policy::Ask)], &[("fs", Policy::Allow)]);
        let grants = Grants::default();
        let yolo = PermissionScope {
            rules: &PermissionRules::default(),
            grants: &grants,
            yolo: true,
        };
        assert_eq!(resolve_tool_approval(yolo, "anything", None), Policy::Allow);
        let scope = PermissionScope {
            rules: &r,
            grants: &grants,
            yolo: false,
        };
        assert_eq!(resolve_tool_approval(scope, "view", Some("fs")), Policy::Ask);
        assert_eq!(resolve_tool_approval(scope, "read", Some("fs")), Policy::Allow);
        assert_eq!(resolve_tool_approval(scope, "read", None), Policy::Ask);
    }

    #[test]
    fn denied_tool_and_denied_category_are_not_sent() {
        let r = rules(&[("bash", Policy::Deny)], &[("fs", Policy::Deny)]);
        let scope = PermissionScope {
            rules: &r,
            grants: &Grants::default(),
            yolo: false,
        };
        let active: Vec<String> = ["bash", "view", "write_file"].map(String::from).into();
        let sent = tools_sent(scope, &active, |name| match name {
            "view" | "write_file" => Some("fs"),
            _ => None,
        });
        assert!(sent.is_empty());
    }

    #[test]
    fn request_with_no_overlap_is_tool_less() {
        let input = json!({"activeTools": ["view"]});
        let agent = json!({"tools": {"write_file": {}}});
        assert!(request_is_tool_less(&input, &agent));
    }

    #[test]
    fn request_that_sends_an_agent_tool_proxies() {
        let input = json!({"activeTools": ["write_file", "view"]});
        let agent = json!({"tools": {"write_file": {}}});
        assert!(!request_is_tool_less(&input, &agent));
    }

    #[test]
    fn absent_or_non_string_active_tools_proxies() {
        let agent = json!({"tools": {}});
        assert!(!request_is_tool_less(&json!({}), &agent));
        assert!(!request_is_tool_less(&json!({"activeTools": [1]}), &agent));
    }
}
