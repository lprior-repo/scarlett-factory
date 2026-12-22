use sha2::{Digest, Sha256};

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
