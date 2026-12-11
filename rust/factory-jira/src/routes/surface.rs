use serde_json::json;

use super::Reply;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JiraStatusStub {
    pub configured: bool,
    pub auth_enabled: bool,
    pub app_db_configured: bool,
}

impl JiraStatusStub {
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
