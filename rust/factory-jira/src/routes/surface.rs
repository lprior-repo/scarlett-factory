//! The `GET /web/jira/status` stub that `routes/surface.js` registers when the
//! Jira integration is absent, or registered without a state signer
//! (`disabledIntegrationStatusRoutes`). The SPA polls it unconditionally, so
//! the status contract must hold even with no integration.

use serde_json::json;

use super::Reply;

/// The stub's three inputs: whether the integration is registered (`configured`),
/// whether factory auth is enabled, and whether the app database is configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JiraStatusStub {
    pub configured: bool,
    pub auth_enabled: bool,
    pub app_db_configured: bool,
}

impl JiraStatusStub {
    /// The `200` disabled response with reason `missing_config`.
    pub fn reply(self) -> Reply {
        Reply {
            status: 200,
            body: json!({
                "enabled": false,
                "configured": self.configured,
                "site": null,
                "reason": "missing_config",
                "diagnostics": {
                    "jiraConfigured": self.configured,
                    "factoryAuthEnabled": self.auth_enabled,
                    "appDbConfigured": self.app_db_configured,
                },
            }),
        }
    }
}
