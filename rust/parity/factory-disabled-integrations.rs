//! Static Factory status payloads when Linear, Jira, and Slack are not registered.
//!
//! The disposable front door serves these only in its explicitly unconfigured
//! integration profile, with Scarlett's local auth and app storage enabled.

#![forbid(unsafe_code)]

pub(super) fn body(path: &str) -> Option<&'static str> {
    Some(match path {
        "/web/linear/status" => {
            r#"{"enabled":false,"connected":false,"workspace":null,"reason":"missing_config","diagnostics":{"linearAppConfigured":false,"factoryAuthEnabled":true,"appDbConfigured":true}}"#
        }
        "/web/jira/status" => {
            r#"{"enabled":false,"configured":false,"site":null,"reason":"missing_config","diagnostics":{"jiraConfigured":false,"factoryAuthEnabled":true,"appDbConfigured":true}}"#
        }
        "/web/channel-accounts" => {
            r#"{"accounts":[],"canConnect":false,"reason":"not_registered"}"#
        }
        _ => return None,
    })
}
