//! Protected core authority: owner sign-off and gate-config digest freeze.
//!
//! A small core enforces the rules; Scarlett may propose core changes but never
//! applies them. Gate configuration is hashed when the contract is written and
//! re-checked at merge. The merger refuses any change to a protected path
//! without the owner's sign-off. Nothing here weakens the trust boundary: the
//! verifier decides, and every check fails closed.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const OWNER_PRINCIPAL: &str = "lewis";

/// Paths that only the owner may change. Matching is by exact segment prefix
/// from the repository root, `**` for any depth.
pub const PROTECTED_PATHS: &[&str] = &[
    "goals/**",
    "budgets/**",
    "ledger/**",
    "gates/**",
    "holdouts/**",
    "event-log/**",
    "merge-rules/**",
    "authority/**",
    "cli/verify/**",
    "exchange/**",
    "verification/**",
    "docs/superpowers/specs/**",
];

/// Deterministic canonical form of a JSON value: object keys sorted, arrays in
/// order, numbers as their canonical string. Two gate configs are equal iff
/// their canonical bytes are equal.
pub fn canonicalize(value: &serde_json::Value) -> Vec<u8> {
    let mut out = Vec::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &serde_json::Value, out: &mut Vec<u8>) {
    match value {
        serde_json::Value::Null => out.extend_from_slice(b"null"),
        serde_json::Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        serde_json::Value::Number(n) => out.extend_from_slice(n.to_string().as_bytes()),
        serde_json::Value::String(s) => out.extend_from_slice(serde_json::to_string(s).unwrap_or_default().as_bytes()),
        serde_json::Value::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical(item, out);
            }
            out.push(b']');
        }
        serde_json::Value::Object(map) => {
            let mut sorted: BTreeMap<&str, &serde_json::Value> = BTreeMap::new();
            for (k, v) in map.iter() {
                sorted.insert(k.as_str(), v);
            }
            out.push(b'{');
            for (i, (k, v)) in sorted.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(serde_json::to_string(*k).unwrap_or_default().as_bytes());
                out.push(b':');
                write_canonical(v, out);
            }
            out.push(b'}');
        }
    }
}

/// SHA-256 hex digest of the canonical gate configuration.
pub fn gate_config_digest(gate_config: &serde_json::Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(canonicalize(gate_config));
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{:02x}", byte));
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct OwnerSignoff {
    pub principal: String,
    pub gate_digest: String,
    pub protected_paths: Vec<String>,
}

impl OwnerSignoff {
    /// Valid only when signed by the owner for exactly this digest and covering
    /// every protected path the change touches.
    pub fn covers(&self, digest: &str, paths: &[String]) -> bool {
        self.principal == OWNER_PRINCIPAL
            && self.gate_digest == digest
            && paths.iter().all(|p| self.protected_paths.contains(p))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct FrozenGate {
    pub gate_digest: String,
    pub gate_config: serde_json::Value,
    pub protected_paths: Vec<String>,
    pub signoff_principal: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FreezeError {
    MissingSignoff,
    SignoffDigestMismatch,
    SignoffNotOwner,
    SignoffIncomplete,
}

impl std::fmt::Display for FreezeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingSignoff => write!(f, "protected core: owner sign-off missing at contract creation"),
            Self::SignoffDigestMismatch => write!(f, "protected core: owner sign-off does not cover the frozen gate digest"),
            Self::SignoffNotOwner => write!(f, "protected core: sign-off not from the owner"),
            Self::SignoffIncomplete => write!(f, "protected core: owner sign-off does not cover all protected paths"),
        }
    }
}

impl std::error::Error for FreezeError {}

/// Freeze the gate configuration at contract creation. The digest is computed
/// from the gate config as written; the owner's sign-off must cover it.
pub fn freeze(
    gate_config: &serde_json::Value,
    signoff: Option<&OwnerSignoff>,
) -> Result<FrozenGate, FreezeError> {
    let digest = gate_config_digest(gate_config);
    let Some(signoff) = signoff else {
        return Err(FreezeError::MissingSignoff);
    };
    if signoff.principal != OWNER_PRINCIPAL {
        return Err(FreezeError::SignoffNotOwner);
    }
    if signoff.gate_digest != digest {
        return Err(FreezeError::SignoffDigestMismatch);
    }
    if signoff.protected_paths.is_empty() {
        return Err(FreezeError::SignoffIncomplete);
    }
    Ok(FrozenGate {
        gate_digest: digest,
        gate_config: gate_config.clone(),
        protected_paths: signoff.protected_paths.clone(),
        signoff_principal: signoff.principal.clone(),
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum RecheckError {
    GateDigestChanged,
    ProtectedPathWithoutSignoff,
    MissingFrozenGate,
    SignoffMissing,
}

impl std::fmt::Display for RecheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::GateDigestChanged => write!(f, "protected core: gate configuration changed since contract freeze"),
            Self::ProtectedPathWithoutSignoff => write!(f, "protected core: protected path changed without owner sign-off"),
            Self::MissingFrozenGate => write!(f, "protected core: no frozen gate for this contract version"),
            Self::SignoffMissing => write!(f, "protected core: owner sign-off missing at merge"),
        }
    }
}

impl std::error::Error for RecheckError {}

/// Re-check at merge: the live gate configuration must hash to the frozen
/// digest, and every changed protected path needs owner sign-off for it.
pub fn recheck(
    frozen: Option<&FrozenGate>,
    current_gate_config: &serde_json::Value,
    changed_paths: &[String],
    signoff: Option<&OwnerSignoff>,
) -> Result<(), RecheckError> {
    let Some(frozen) = frozen else {
        return Err(RecheckError::MissingFrozenGate);
    };
    if gate_config_digest(current_gate_config) != frozen.gate_digest {
        return Err(RecheckError::GateDigestChanged);
    }
    let protected_changed: Vec<String> = changed_paths
        .iter()
        .filter(|p| is_protected(p))
        .cloned()
        .collect();
    if !protected_changed.is_empty() {
        let Some(signoff) = signoff else {
            return Err(RecheckError::SignoffMissing);
        };
        if !signoff.covers(&frozen.gate_digest, &protected_changed) {
            return Err(RecheckError::ProtectedPathWithoutSignoff);
        }
    }
    Ok(())
}

pub fn is_protected(path: &str) -> bool {
    PROTECTED_PATHS.iter().any(|pattern| match_path(pattern, path))
}

fn match_path(pattern: &str, path: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix("/**") {
        path == prefix || path.starts_with(&format!("{prefix}/"))
    } else {
        pattern == path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate() -> serde_json::Value {
        serde_json::json!({"policy":"scarlett-cargo-v1","gates":{"holdout":true},"editable":["src/**"]})
    }

    fn signoff(digest: &str) -> OwnerSignoff {
        OwnerSignoff {
            principal: OWNER_PRINCIPAL.into(),
            gate_digest: digest.into(),
            protected_paths: vec!["gates/**".into()],
        }
    }

    #[test]
    fn freeze_requires_owner_signoff_for_exact_digest() {
        let digest = gate_config_digest(&gate());
        assert!(freeze(&gate(), Some(&signoff(&digest))).is_ok());
        assert!(freeze(&gate(), None).is_err());
        assert!(freeze(&gate(), Some(&signoff("deadbeef"))).is_err());
    }

    #[test]
    fn recheck_fails_when_gate_config_drifts() -> Result<(), String> {
        let digest = gate_config_digest(&gate());
        let frozen = freeze(&gate(), Some(&signoff(&digest))).map_err(|error| format!("{error:?}"))?;
        let drifted = serde_json::json!({"policy":"scarlett-cargo-v1","gates":{"holdout":false},"editable":["src/**"]});
        assert_eq!(recheck(Some(&frozen), &drifted, &[], Some(&signoff(&digest))), Err(RecheckError::GateDigestChanged));
        Ok(())
    }

    #[test]
    fn recheck_fails_on_protected_path_without_signoff() -> Result<(), String> {
        let digest = gate_config_digest(&gate());
        let changed = vec!["gates/holdout.json".to_string()];
        let signed = OwnerSignoff { protected_paths: changed.clone(), ..signoff(&digest) };
        let frozen = freeze(&gate(), Some(&signed)).map_err(|error| format!("{error:?}"))?;
        assert_eq!(recheck(Some(&frozen), &gate(), &changed, None), Err(RecheckError::SignoffMissing));
        assert!(recheck(Some(&frozen), &gate(), &changed, Some(&signed)).is_ok());
        assert_eq!(recheck(Some(&frozen), &gate(), &["gates/other.json".to_string()], Some(&signed)), Err(RecheckError::ProtectedPathWithoutSignoff));
        Ok(())
    }
}
