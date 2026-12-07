//! Port of `connectorSessionId` in `dist/mcp/routes.js`.

use sha2::{Digest, Sha256};

/// The connector session a user's MCP client acts from: a stable UUID-shaped id per
/// `(org, user, Factory)`, derived from `sha256("mcp\0org\0user\0project")`.
pub fn connector_session_id(org_id: &str, user_id: &str, factory_project_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"mcp\0");
    hasher.update(org_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(user_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(factory_project_id.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-5{}-8{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}
