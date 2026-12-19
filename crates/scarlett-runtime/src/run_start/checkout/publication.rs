use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;

#[derive(Clone, Copy)]
pub(super) struct ReceiptBinding<'a> {
    pub task_id: &'a str,
    pub generation: u64,
    pub worker_id: &'a str,
    pub tree: &'a str,
    pub base: &'a str,
    pub branch: &'a str,
    pub repository: &'a str,
    pub package: &'a str,
    pub passed: u64,
    pub toolchain: &'a str,
    pub artifact_id: &'a str,
    pub public_key: &'a [u8],
    pub signature: &'a [u8],
    pub now: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    policy: String,
    task_id: String,
    generation: u64,
    worker_id: String,
    tree: String,
    base: String,
    branch: String,
    repository: String,
    package: String,
    passed: u64,
    failed: u64,
    ignored: u64,
    approved: bool,
    toolchain: String,
    expires: i64,
    artifact_id: String,
}

pub(super) fn verify_receipt(bytes: &[u8], binding: ReceiptBinding<'_>) -> Result<(), String> {
    UnparsedPublicKey::new(&ED25519, binding.public_key)
        .verify(bytes, binding.signature)
        .map_err(|_| "Independent receipt signature is invalid")?;
    let receipt: Receipt = serde_json::from_slice(bytes).map_err(|_| "Invalid receipt JSON")?;
    let expires_in_window =
        receipt.expires > binding.now && receipt.expires <= binding.now.saturating_add(3600);
    let matches = receipt.policy == "scarlett-cargo-v1"
        && receipt.task_id == binding.task_id
        && receipt.worker_id == binding.worker_id
        && receipt.base == binding.base
        && receipt.branch == binding.branch
        && receipt.repository == binding.repository
        && receipt.package == binding.package
        && receipt.passed == binding.passed
        && receipt.passed > 0
        && receipt.failed == 0
        && receipt.ignored == 0
        && receipt.approved
        && receipt.toolchain == binding.toolchain
        && receipt.artifact_id == binding.artifact_id
        && expires_in_window;
    if scarlett_core::guards::publish(
        binding.generation,
        receipt.generation,
        matches,
        receipt.tree == binding.tree,
    ) {
        Ok(())
    } else {
        Err("Verification receipt does not match this publication".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;
    use serde_json::json;

    fn binding<'a>() -> ReceiptBinding<'a> {
        ReceiptBinding {
            task_id: "task-1",
            generation: 4,
            worker_id: "worker-a",
            tree: "a".repeat(40).leak(),
            base: "b".repeat(40).leak(),
            branch: "workers/change-1",
            repository: "https://example.test/repo.git",
            package: "scarlett",
            passed: 3,
            toolchain: "stable-2026-12-01",
            artifact_id: "artifact-1",
            public_key: &[0; 32],
            signature: &[0; 64],
            now: 100,
        }
    }

    fn verify_signed(bytes: &[u8], binding: ReceiptBinding<'_>) -> Result<(), String> {
        let seed = [7; 32];
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed)
            .expect("fixed Ed25519 seed is valid");
        let signature = key.sign(bytes);
        verify_receipt(
            bytes,
            ReceiptBinding {
                public_key: key.public_key().as_ref(),
                signature: signature.as_ref(),
                ..binding
            },
        )
    }

    fn receipt(binding: ReceiptBinding<'_>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "policy":"scarlett-cargo-v1",
            "task_id":binding.task_id,
            "generation":binding.generation,
            "worker_id":binding.worker_id,
            "tree":binding.tree,
            "base":binding.base,
            "branch":binding.branch,
            "repository":binding.repository,
            "package":binding.package,
            "passed":binding.passed,
            "failed":0,
            "ignored":0,
            "approved":true,
            "toolchain":binding.toolchain,
            "expires":200,
            "artifact_id":binding.artifact_id
        }))
        .expect("test receipt serializes")
    }

    #[test]
    fn receipt_binds_tree_base_worker_generation_and_artifact_bytes() {
        let expected = binding();
        let bytes = receipt(expected);
        assert!(verify_signed(&bytes, expected).is_ok());

        for (key, replacement) in [
            ("tree", json!("c".repeat(40))),
            ("base", json!("d".repeat(40))),
            ("worker_id", json!("worker-b")),
            ("generation", json!(3)),
            ("artifact_id", json!("different-artifact")),
        ] {
            let mut changed_value: serde_json::Value =
                serde_json::from_slice(&bytes).expect("valid JSON");
            changed_value[key] = replacement;
            let changed = serde_json::to_vec(&changed_value).expect("test JSON serializes");
            assert!(verify_signed(&changed, expected).is_err(), "{key}");
        }
    }

    #[test]
    fn receipt_requires_test_evidence_and_exact_toolchain_and_branch() {
        let expected = binding();
        let bytes = receipt(expected);
        assert!(verify_signed(&bytes, expected).is_ok());

        let mut missing_evidence: serde_json::Value =
            serde_json::from_slice(&bytes).expect("valid JSON");
        missing_evidence
            .as_object_mut()
            .expect("receipt is an object")
            .remove("passed");
        let missing_evidence = serde_json::to_vec(&missing_evidence).expect("test JSON serializes");
        assert!(verify_signed(&missing_evidence, expected).is_err());

        let mut zero_evidence: serde_json::Value =
            serde_json::from_slice(&bytes).expect("valid JSON");
        zero_evidence["passed"] = json!(0);
        let zero_evidence = serde_json::to_vec(&zero_evidence).expect("test JSON serializes");
        assert!(verify_signed(&zero_evidence, expected).is_err());

        let wrong_toolchain = ReceiptBinding {
            toolchain: "stable-2026-11-01",
            ..expected
        };
        assert!(verify_signed(&bytes, wrong_toolchain).is_err());

        let wrong_branch = ReceiptBinding {
            branch: "workers/other-change",
            ..expected
        };
        assert!(verify_signed(&bytes, wrong_branch).is_err());
    }

    #[test]
    fn receipt_requires_fresh_approval_and_exact_schema() {
        let expected = binding();
        let bytes = receipt(expected);
        for expires in [100, 3701] {
            let mut value: serde_json::Value = serde_json::from_slice(&bytes).expect("valid JSON");
            value["expires"] = json!(expires);
            let changed = serde_json::to_vec(&value).expect("test JSON serializes");
            assert!(verify_signed(&changed, expected).is_err());
        }
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).expect("valid JSON");
        value["unexpected"] = json!(true);
        let changed = serde_json::to_vec(&value).expect("test JSON serializes");
        assert!(verify_signed(&changed, expected).is_err());
        let mut invalid_signature = expected;
        invalid_signature.signature = &[0; 64];
        invalid_signature.public_key = &[0; 32];
        assert!(verify_receipt(&bytes, invalid_signature).is_err());
    }
}
