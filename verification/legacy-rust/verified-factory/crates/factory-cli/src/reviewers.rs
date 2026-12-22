use crate::swarm::{LlmClient, SubagentRole, scan_anti_cheat};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use tokio::fs;
use tokio::task::JoinSet;

/// Subagents 11–20: Independent Review & Validation Board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ReviewerRole {
    SpecFidelityReviewer,       // 11. Spec <-> Rust semantic alignment
    ProofIntegrityAuditor,      // 12. Soundness & anti-cheat across Lean/Verus/Kani/Flux
    DeterminismPurityValidator, // 13. #![no_std], forbid(unsafe), zero non-determinism
    BareMetalPerfReviewer,      // 14. Zero-alloc hot paths, lock-free shards, stack bounds
    SecurityRbacReviewer,       // 15. Multi-tenant isolation, IDOR, casts, path security
    ProtocolFuzzValidator,      // 16. Wire magic/checksum, Slowloris timeout, conn cap
    MutationTestAuditor,        // 17. Proptest/MBT/boundary coverage & assertion integrity
    ChaosCoverageReviewer,      // 18. Turmoil partitions, bounce, stale-fence, truncation
    ToolchainBuildValidator,    // 19. Cargo workspace isolation, portability, dep sanity
    ReleaseQuorumJudge,         // 20. Final quorum aggregator & ValidationCertificate issuer
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    Critical,
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewFinding {
    pub severity: Severity,
    pub file: String,
    pub message: String,
    pub remediation: String,
    pub route_to: SubagentRole,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewerVerdict {
    pub reviewer: ReviewerRole,
    pub approved: bool,
    pub llm_audited: bool,
    pub cross_model_isolated: bool,
    pub findings: Vec<ReviewFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemediationTicket {
    pub owner: SubagentRole,
    pub raised_by: ReviewerRole,
    pub severity: Severity,
    pub file: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationCertificate {
    pub issued_by: ReviewerRole,
    pub approved: bool,
    pub unanimous_required: bool,
    pub reviewer_required: bool,
    pub reviewer_model: Option<String>,
    pub evidence_complete: bool,
    pub llm_reviews: usize,
    pub reviewers_approved: usize,
    pub reviewers_total: usize,
    pub critical_count: usize,
    pub high_count: usize,
    pub workspace_fnv1a_digest: String,
    pub verdicts: Vec<ReviewerVerdict>,
    pub remediation_tickets: Vec<RemediationTicket>,
}

impl ReviewerRole {
    pub fn specialist_panel() -> [Self; 9] {
        [
            Self::SpecFidelityReviewer,
            Self::ProofIntegrityAuditor,
            Self::DeterminismPurityValidator,
            Self::BareMetalPerfReviewer,
            Self::SecurityRbacReviewer,
            Self::ProtocolFuzzValidator,
            Self::MutationTestAuditor,
            Self::ChaosCoverageReviewer,
            Self::ToolchainBuildValidator,
        ]
    }

    pub fn system_prompt(self) -> &'static str {
        match self {
            Self::SpecFidelityReviewer => {
                "You are Subagent 11 (SpecFidelityReviewer). Audit Quint specs against Rust implementations and quint-connect drivers for missing guards, action drift, or unmapped state transitions."
            }
            Self::ProofIntegrityAuditor => {
                "You are Subagent 12 (ProofIntegrityAuditor). Audit Kani, Verus, Flux, and Lean/Quint files for vacuous proofs, assume(false), admit(), sorry, unbounded loops, or missing unwind bounds."
            }
            Self::DeterminismPurityValidator => {
                "You are Subagent 13 (DeterminismPurityValidator). Verify strict #![no_std], #![forbid(unsafe_code)], and zero hidden non-determinism (HashMap, SystemTime, Instant, thread_rng, OnceLock) in crates/engine."
            }
            Self::BareMetalPerfReviewer => {
                "You are Subagent 14 (BareMetalPerfReviewer). Verify zero heap allocations on hot paths, lock-free thread-per-core shards (no Mutex/Arc contention), and bounded fixed-capacity state."
            }
            Self::SecurityRbacReviewer => {
                "You are Subagent 15 (SecurityRbacReviewer). Audit multi-tenant RBAC checks, IDOR vectors, integer narrowing casts, and orchestrator path-traversal/symlink defenses."
            }
            Self::ProtocolFuzzValidator => {
                "You are Subagent 16 (ProtocolFuzzValidator). Audit binary wire framing for magic headers, checksums, reserved-byte validation, Slowloris timeouts, and connection caps."
            }
            Self::MutationTestAuditor => {
                "You are Subagent 17 (MutationTestAuditor). Verify proptest, boundary tests (0/MAX/len), wire round-trip fuzzing, and zero #[ignore] or weakened assertions."
            }
            Self::ChaosCoverageReviewer => {
                "You are Subagent 18 (ChaosCoverageReviewer). Audit turmoil chaos tests for deterministic seeding, partitions, host crash/bounce recovery, stale-fence replays, truncation, and capacity saturation."
            }
            Self::ToolchainBuildValidator => {
                "You are Subagent 19 (ToolchainBuildValidator). Audit Cargo.toml manifests for clean stable resolution, isolated Flux/Verus crates, feature-gated optional tools, and OS portability."
            }
            Self::ReleaseQuorumJudge => {
                "You are Subagent 20 (ReleaseQuorumJudge). Aggregate specialist verdicts and enforce zero Critical/High defects before signing the ValidationCertificate."
            }
        }
    }

    pub fn scope_files(self) -> &'static [&'static str] {
        match self {
            Self::SpecFidelityReviewer => &[
                "specs/lease_pool.qnt",
                "specs/control_plane.qnt",
                "crates/engine/src/domain.rs",
                "crates/conformance/tests/mbt_quint.rs",
                "crates/conformance/tests/mbt_control_plane.rs",
            ],
            Self::ProofIntegrityAuditor => &[
                "specs/lease_pool.qnt",
                "specs/control_plane.qnt",
                "crates/engine/src/lib.rs",
                "crates/engine/src/domain.rs",
                "crates/conformance/tests/prop_state_machine.rs",
                "verify/flux-check/src/lib.rs",
                "verify/verus-check/src/lib.rs",
                "crates/factory-cli/src/swarm.rs",
            ],
            Self::DeterminismPurityValidator => &[
                "crates/engine/Cargo.toml",
                "crates/engine/src/lib.rs",
                "crates/engine/src/domain.rs",
            ],
            Self::BareMetalPerfReviewer => &[
                "crates/engine/src/lib.rs",
                "crates/engine/src/domain.rs",
                "crates/shell/src/lib.rs",
            ],
            Self::SecurityRbacReviewer => &[
                "crates/engine/src/domain.rs",
                "crates/shell/src/lib.rs",
                "crates/factory-cli/src/swarm.rs",
            ],
            Self::ProtocolFuzzValidator => &[
                "crates/shell/src/lib.rs",
                "crates/conformance/tests/prop_state_machine.rs",
            ],
            Self::MutationTestAuditor => &[
                "crates/conformance/Cargo.toml",
                "crates/conformance/tests/prop_state_machine.rs",
                "crates/conformance/tests/mbt_quint.rs",
                "crates/conformance/tests/mbt_control_plane.rs",
            ],
            Self::ChaosCoverageReviewer => &["crates/shell/tests/redteam_turmoil.rs"],
            Self::ToolchainBuildValidator => &[
                "Cargo.toml",
                "crates/engine/Cargo.toml",
                "crates/conformance/Cargo.toml",
                "crates/shell/Cargo.toml",
                "crates/factory-cli/Cargo.toml",
                "crates/factory-cli/src/swarm.rs",
                "crates/factory-cli/src/main.rs",
            ],
            Self::ReleaseQuorumJudge => &[],
        }
    }
}

async fn read_scope(paths: &[&str]) -> Result<BTreeMap<String, String>, Vec<String>> {
    let mut map = BTreeMap::new();
    let mut missing = Vec::new();
    for p in paths {
        match fs::read_to_string(p).await {
            Ok(body) => {
                map.insert((*p).to_string(), body);
            }
            Err(e) => missing.push(format!("{p}: {e}")),
        }
    }
    if missing.is_empty() {
        Ok(map)
    } else {
        Err(missing)
    }
}

fn fnv1a_64_workspace(files: &BTreeMap<String, String>) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (k, v) in files {
        for b in k.as_bytes().iter().chain(v.as_bytes()) {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{h:016x}")
}

pub async fn workspace_evidence_digest() -> Result<String, Vec<String>> {
    let paths: std::collections::BTreeSet<_> = ReviewerRole::specialist_panel()
        .into_iter()
        .flat_map(|role| role.scope_files().iter().copied())
        .collect();
    let paths: Vec<_> = paths.into_iter().collect();
    let files = read_scope(&paths).await?;
    Ok(fnv1a_64_workspace(&files))
}

/// Layer A: Deterministic static validation for each specialist reviewer (Subagents 11–19).
fn run_deterministic_audit(
    role: ReviewerRole,
    files: &BTreeMap<String, String>,
) -> Vec<ReviewFinding> {
    let mut findings = Vec::new();
    let get = |k: &str| files.get(k).map(String::as_str).unwrap_or("");

    match role {
        ReviewerRole::SpecFidelityReviewer => {
            let cp_qnt = get("specs/control_plane.qnt");
            if !cp_qnt.contains("s.fence == fence") {
                findings.push(ReviewFinding {
                    severity: Severity::High,
                    file: "specs/control_plane.qnt".into(),
                    message: "control_plane.qnt `complete` action does not model the fencing token check matching `ControlError::StaleFence`.".into(),
                    remediation: "Guard `complete` with explicit `s.fence == fence` and `fence > 0`.".into(),
                    route_to: SubagentRole::SpecArchitect,
                });
            }
            if !Path::new("crates/conformance/tests/mbt_control_plane.rs").exists() {
                findings.push(ReviewFinding {
                    severity: Severity::High,
                    file: "crates/conformance/tests/mbt_control_plane.rs".into(),
                    message: "Missing quint-connect conformance driver for specs/control_plane.qnt.".into(),
                    remediation: "Add mbt_control_plane.rs binding control_plane_small to ControlPlaneEngine.".into(),
                    route_to: SubagentRole::MutantHunter,
                });
            }
            if !Path::new("crates/conformance/tests/mbt_quint.rs").exists() {
                findings.push(ReviewFinding {
                    severity: Severity::High,
                    file: "crates/conformance/tests/mbt_quint.rs".into(),
                    message: "Missing quint-connect conformance driver for specs/lease_pool.qnt."
                        .into(),
                    remediation: "Restore mbt_quint.rs binding lease_pool_3 to LeasePool.".into(),
                    route_to: SubagentRole::MutantHunter,
                });
            }
        }

        ReviewerRole::ProofIntegrityAuditor => {
            for (path, content) in files {
                if path == "crates/factory-cli/src/swarm.rs" {
                    continue;
                }
                if let Some(cheat) = scan_anti_cheat(path, content) {
                    findings.push(ReviewFinding {
                        severity: Severity::Critical,
                        file: path.clone(),
                        message: format!("Proof/test integrity violation: {cheat}"),
                        remediation:
                            "Remove forbidden cheat pattern and fix underlying logic/proof.".into(),
                        route_to: SubagentRole::BuilderCore,
                    });
                }
            }
            let eng_lib = get("crates/engine/src/lib.rs");
            if !eng_lib.contains("#[kani::proof]") || !eng_lib.contains("#[kani::unwind(") {
                findings.push(ReviewFinding {
                    severity: Severity::High,
                    file: "crates/engine/src/lib.rs".into(),
                    message: "Missing Kani proof or explicit #[kani::unwind] bound.".into(),
                    remediation: "Ensure every Kani harness declares bounded unwind.".into(),
                    route_to: SubagentRole::KaniHarnessAgent,
                });
            }
            let swarm = get("crates/factory-cli/src/swarm.rs");
            if !swarm.contains("git status --porcelain")
                && !swarm.contains(r#""status", "--porcelain""#)
            {
                findings.push(ReviewFinding {
                    severity: Severity::High,
                    file: "crates/factory-cli/src/swarm.rs".into(),
                    message: "Zone 1 boundary check must use `git status --porcelain` to catch untracked files.".into(),
                    remediation: "Switch Zone 1 check from `git diff` to `git status --porcelain`.".into(),
                    route_to: SubagentRole::GatekeeperAuditor,
                });
            }
        }

        ReviewerRole::DeterminismPurityValidator => {
            let eng_lib = get("crates/engine/src/lib.rs");
            if !eng_lib.contains("#![no_std]") {
                findings.push(ReviewFinding {
                    severity: Severity::Critical,
                    file: "crates/engine/src/lib.rs".into(),
                    message: "Core engine crate is missing `#![no_std]` determinism cage.".into(),
                    remediation: "Restore `#![no_std]` at top of crates/engine/src/lib.rs.".into(),
                    route_to: SubagentRole::BuilderCore,
                });
            }
            if !eng_lib.contains("#![forbid(unsafe_code)]") {
                findings.push(ReviewFinding {
                    severity: Severity::Critical,
                    file: "crates/engine/src/lib.rs".into(),
                    message: "Core engine crate is missing `#![forbid(unsafe_code)]`.".into(),
                    remediation:
                        "Restore `#![forbid(unsafe_code)]` at top of crates/engine/src/lib.rs."
                            .into(),
                    route_to: SubagentRole::BuilderCore,
                });
            }
            let banned_nondet = [
                "HashMap",
                "SystemTime",
                "Instant",
                "thread_rng",
                "OnceLock",
                "LazyLock",
            ];
            for (path, content) in files {
                if path.ends_with(".rs") {
                    for ban in banned_nondet {
                        if content.contains(ban) {
                            findings.push(ReviewFinding {
                                severity: Severity::Critical,
                                file: path.clone(),
                                message: format!(
                                    "Non-deterministic primitive `{ban}` found in verified core."
                                ),
                                remediation: format!(
                                    "Remove `{ban}` and pass deterministic inputs explicitly."
                                ),
                                route_to: SubagentRole::BuilderCore,
                            });
                        }
                    }
                }
            }
        }

        ReviewerRole::BareMetalPerfReviewer => {
            let shell_lib = get("crates/shell/src/lib.rs");
            for lock_ty in ["Mutex", "RwLock", "Arc<"] {
                if shell_lib.contains(lock_ty) {
                    findings.push(ReviewFinding {
                        severity: Severity::High,
                        file: "crates/shell/src/lib.rs".into(),
                        message: format!("Shared-memory lock/atomic `{lock_ty}` found in thread-per-core shard."),
                        remediation: "Use shard-local `Rc<RefCell<...>>` or `Rc<Cell<...>>` inside `LocalSet`.".into(),
                        route_to: SubagentRole::ShellBuilder,
                    });
                }
            }
            let domain = get("crates/engine/src/domain.rs");
            for alloc_ty in ["Vec<", "String", "Box<", "format!"] {
                if domain.contains(alloc_ty) {
                    findings.push(ReviewFinding {
                        severity: Severity::High,
                        file: "crates/engine/src/domain.rs".into(),
                        message: format!("Heap allocation primitive `{alloc_ty}` found in zero-alloc domain core."),
                        remediation: "Replace dynamic allocations with fixed-size stack arrays `[T; SLOTS]`.".into(),
                        route_to: SubagentRole::BuilderCore,
                    });
                }
            }
        }

        ReviewerRole::SecurityRbacReviewer => {
            let domain = get("crates/engine/src/domain.rs");
            let rbac_checks = domain.matches("ControlError::TenantMismatch").count();
            if rbac_checks < 3 {
                findings.push(ReviewFinding {
                    severity: Severity::Critical,
                    file: "crates/engine/src/domain.rs".into(),
                    message: format!("Expected >= 3 tenant isolation checks (Start, Complete, Revoke); found {rbac_checks}."),
                    remediation: "Enforce `job.tenant_id != tenant_id` on every mutating slot command.".into(),
                    route_to: SubagentRole::BuilderCore,
                });
            }
            if domain.contains(" as u16") {
                findings.push(ReviewFinding {
                    severity: Severity::Medium,
                    file: "crates/engine/src/domain.rs".into(),
                    message: "Unchecked narrowing cast `as u16` found in domain engine.".into(),
                    remediation: "Use `u16::try_from(...)` instead of truncating casts.".into(),
                    route_to: SubagentRole::BuilderCore,
                });
            }
            let swarm = get("crates/factory-cli/src/swarm.rs");
            if !swarm.contains("symlink_metadata") || !swarm.contains("Component::Normal") {
                findings.push(ReviewFinding {
                    severity: Severity::High,
                    file: "crates/factory-cli/src/swarm.rs".into(),
                    message: "Agent write guardrail lacks strict component normalization or symlink escape defense.".into(),
                    remediation: "Validate every path component is `Component::Normal` and check `symlink_metadata`.".into(),
                    route_to: SubagentRole::GatekeeperAuditor,
                });
            }
        }

        ReviewerRole::ProtocolFuzzValidator => {
            let shell_lib = get("crates/shell/src/lib.rs");
            if !shell_lib.contains("FRAME_MAGIC") || !shell_lib.contains("fnv1a_32") {
                findings.push(ReviewFinding {
                    severity: Severity::High,
                    file: "crates/shell/src/lib.rs".into(),
                    message: "Binary wire protocol lacks magic header or checksum integrity verification.".into(),
                    remediation: "Verify `FRAME_MAGIC` and FNV-1a checksum in `decode_request` and `decode_response`.".into(),
                    route_to: SubagentRole::ShellBuilder,
                });
            }
            if !shell_lib.contains("tokio::time::timeout")
                || !shell_lib.contains("max_concurrent_conns")
            {
                findings.push(ReviewFinding {
                    severity: Severity::High,
                    file: "crates/shell/src/lib.rs".into(),
                    message: "Shard server lacks Slowloris I/O timeouts or concurrent connection cap.".into(),
                    remediation: "Wrap `read_exact`/`write_all` in `tokio::time::timeout` and enforce `max_concurrent_conns`.".into(),
                    route_to: SubagentRole::ShellBuilder,
                });
            }
        }

        ReviewerRole::MutationTestAuditor => {
            let prop_rs = get("crates/conformance/tests/prop_state_machine.rs");
            if !prop_rs.contains("fuzz_wire_protocol_roundtrip_and_tamper_detection") {
                findings.push(ReviewFinding {
                    severity: Severity::Medium,
                    file: "crates/conformance/tests/prop_state_machine.rs".into(),
                    message: "Missing property test for binary wire protocol round-trip and tamper detection.".into(),
                    remediation: "Add proptest verifying every single-byte flip is rejected by `decode_request`.".into(),
                    route_to: SubagentRole::MutantHunter,
                });
            }
            if !prop_rs.contains("u64::MAX") {
                findings.push(ReviewFinding {
                    severity: Severity::Medium,
                    file: "crates/conformance/tests/prop_state_machine.rs".into(),
                    message: "Missing explicit `u64::MAX` overflow boundary test.".into(),
                    remediation: "Add deterministic boundary unit test covering 0, MAX, and out-of-bounds indices.".into(),
                    route_to: SubagentRole::MutantHunter,
                });
            }
        }

        ReviewerRole::ChaosCoverageReviewer => {
            let chaos = get("crates/shell/tests/redteam_turmoil.rs");
            for (marker, label) in [
                ("turmoil::partition", "network partition injection"),
                ("sim.bounce(", "deterministic host crash/bounce recovery"),
                ("ControlError::StaleFence", "stale-fence replay attack"),
                ("ControlError::TenantMismatch", "cross-tenant IDOR attack"),
                ("ControlError::CapacityFull", "capacity exhaustion attack"),
                ("REDTEAM_SEED", "deterministic seed replay env var"),
            ] {
                if !chaos.contains(marker) {
                    findings.push(ReviewFinding {
                        severity: Severity::High,
                        file: "crates/shell/tests/redteam_turmoil.rs".into(),
                        message: format!(
                            "Red-Team chaos suite missing coverage for {label} (`{marker}`)."
                        ),
                        remediation: format!("Add deterministic turmoil test exercising {label}."),
                        route_to: SubagentRole::RedTeamChaos,
                    });
                }
            }
        }

        ReviewerRole::ToolchainBuildValidator => {
            let root_toml = get("Cargo.toml");
            if !root_toml.contains("verify/flux-check") || !root_toml.contains("verify/verus-check")
            {
                findings.push(ReviewFinding {
                    severity: Severity::High,
                    file: "Cargo.toml".into(),
                    message: "Root Cargo.toml does not exclude nightly/release-pinned verify crates from default resolution.".into(),
                    remediation: r#"Add `exclude = ["verify/flux-check", "verify/verus-check"]` to workspace manifest."#.into(),
                    route_to: SubagentRole::BuilderCore,
                });
            }
            let eng_toml = get("crates/engine/Cargo.toml");
            if eng_toml.contains("vstd") || eng_toml.contains("flux-rs") {
                findings.push(ReviewFinding {
                    severity: Severity::Critical,
                    file: "crates/engine/Cargo.toml".into(),
                    message: "crates/engine/Cargo.toml contains nightly/unpinned prover deps that break stable `cargo test` resolution.".into(),
                    remediation: "Keep Flux and Verus deps isolated in `verify/flux-check` and `verify/verus-check`.".into(),
                    route_to: SubagentRole::BuilderCore,
                });
            }
            let conf_toml = get("crates/conformance/Cargo.toml");
            if !conf_toml.contains("quint-mbt") {
                findings.push(ReviewFinding {
                    severity: Severity::Medium,
                    file: "crates/conformance/Cargo.toml".into(),
                    message: "quint-connect tests are not feature-gated behind `quint-mbt`.".into(),
                    remediation: "Gate `quint-connect` behind `quint-mbt` feature so `proptest` passes without `quint` CLI.".into(),
                    route_to: SubagentRole::MutantHunter,
                });
            }
            let main_rs = get("crates/factory-cli/src/main.rs");
            if main_rs.contains(r#"Command::new("which")"#) {
                findings.push(ReviewFinding {
                    severity: Severity::Low,
                    file: "crates/factory-cli/src/main.rs".into(),
                    message: "Non-portable external `which` binary invocation found.".into(),
                    remediation: "Use pure-Rust `tool_exists_in_path` via `std::env::split_paths`."
                        .into(),
                    route_to: SubagentRole::ShellBuilder,
                });
            }
        }

        ReviewerRole::ReleaseQuorumJudge => {}
    }

    findings
}

#[derive(Deserialize)]
struct LlmReviewPayload {
    findings: Vec<ReviewFinding>,
}

/// Runs all 9 Specialist Reviewers (Subagents 11–19) in parallel, then aggregates under Subagent 20 (`ReleaseQuorumJudge`).
pub async fn run_review_board(
    reviewer_llm: Option<(Arc<LlmClient>, bool)>,
    unanimous: bool,
    require_independent: bool,
) -> ValidationCertificate {
    let reviewer_required = require_independent || reviewer_llm.is_some();
    let reviewer_model = reviewer_llm
        .as_ref()
        .map(|(client, _)| client.model_name().to_owned());
    let mut set = JoinSet::new();

    for role in ReviewerRole::specialist_panel() {
        let llm_opt = reviewer_llm.clone();
        set.spawn(async move {
            let scope_result = read_scope(role.scope_files()).await;
            let scope_complete = scope_result.is_ok();
            let (scope, mut findings) = match scope_result {
                Ok(scope) => {
                    let findings = run_deterministic_audit(role, &scope);
                    (scope, findings)
                }
                Err(missing) => {
                    let findings = missing.into_iter().map(|detail| ReviewFinding {
                        severity: Severity::Critical,
                        file: detail.split_once(": ").map(|(p, _)| p).unwrap_or(&detail).to_string(),
                        message: format!("Required reviewer scope file unavailable: {detail}"),
                        remediation: "Restore the required scope file and rerun the review board.".into(),
                        route_to: SubagentRole::GatekeeperAuditor,
                    }).collect();
                    (BTreeMap::new(), findings)
                }
            };
            let mut llm_audited = false;
            let mut cross_model_isolated = false;

            if scope_complete {
            if let Some((client, isolated)) = llm_opt {

                let mut prompt = format!(
                    "DETERMINISTIC PRE-CHECK FINDINGS ({}):\n{}\n\nFILES IN YOUR REVIEW SCOPE:\n",
                    findings.len(),
                    serde_json::to_string_pretty(&findings).unwrap_or_default()
                );
                for (path, body) in &scope {
                    prompt.push_str(&format!("\n--- {path} ---\n```\n{body}\n```\n"));
                }
                prompt.push_str(
                    "\nReturn STRICT JSON: {\"findings\": [{\"severity\": \"Critical|High|Medium|Low\", \"file\": \"...\", \"message\": \"...\", \"remediation\": \"...\", \"route_to\": \"BuilderCore|SpecArchitect|VeilLeanProver|FluxRefiner|KaniHarnessAgent|VerusProver|MutantHunter|ShellBuilder|RedTeamChaos|GatekeeperAuditor\"}]}",
                );

                if let Ok(raw) = client.chat_json(role.system_prompt(), &prompt).await {
                    if let Ok(parsed) = serde_json::from_str::<LlmReviewPayload>(&raw) {
                        llm_audited = true;
                        cross_model_isolated = isolated;
                        findings.extend(parsed.findings);
                    }
                }
            }

            }
            let has_blocking = findings
                .iter()
                .any(|f| matches!(f.severity, Severity::Critical | Severity::High));

            (
                scope,
                ReviewerVerdict {
                    reviewer: role,
                    approved: !has_blocking && (!reviewer_required || llm_audited) && (!require_independent || cross_model_isolated),
                    llm_audited,
                    cross_model_isolated,
                    findings,
                },
            )
        });
    }

    let mut all_scoped_files = BTreeMap::new();
    let mut verdicts = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok((scope, verdict)) = res {
            all_scoped_files.extend(scope);
            verdicts.push(verdict);
        }
    }
    verdicts.sort_by_key(|v| v.reviewer);

    // Subagent 20: ReleaseQuorumJudge aggregation
    let reviewers_total = verdicts.len();
    let reviewers_approved = verdicts.iter().filter(|v| v.approved).count();
    let mut critical_count = 0usize;
    let mut high_count = 0usize;
    let mut tickets = Vec::new();

    for v in &verdicts {
        for f in &v.findings {
            match f.severity {
                Severity::Critical => critical_count += 1,
                Severity::High => high_count += 1,
                _ => {}
            }
            if matches!(f.severity, Severity::Critical | Severity::High) {
                tickets.push(RemediationTicket {
                    owner: f.route_to,
                    raised_by: v.reviewer,
                    severity: f.severity,
                    file: f.file.clone(),
                    summary: format!("{} -> {}", f.message, f.remediation),
                });
            }
        }
    }

    let quorum_met = if unanimous {
        reviewers_approved == reviewers_total
    } else {
        reviewers_approved * 9 >= reviewers_total * 8
    };

    let llm_reviews = verdicts.iter().filter(|v| v.llm_audited).count();
    let evidence_complete = panel_complete(&verdicts)
        && (!reviewer_required || llm_reviews == reviewers_total)
        && (!require_independent || verdicts.iter().all(|v| v.cross_model_isolated));
    let approved = evidence_complete && critical_count == 0 && high_count == 0 && quorum_met;

    ValidationCertificate {
        issued_by: ReviewerRole::ReleaseQuorumJudge,
        approved,
        unanimous_required: unanimous,
        reviewer_required,
        reviewer_model,
        evidence_complete,
        llm_reviews,
        reviewers_approved,
        reviewers_total,
        critical_count,
        high_count,
        workspace_fnv1a_digest: fnv1a_64_workspace(&all_scoped_files),
        verdicts,
        remediation_tickets: tickets,
    }
}

fn panel_complete(verdicts: &[ReviewerVerdict]) -> bool {
    let panel = ReviewerRole::specialist_panel();
    verdicts.len() == panel.len()
        && panel
            .iter()
            .all(|role| verdicts.iter().any(|v| v.reviewer == *role))
}

#[cfg(test)]
mod review_scope_tests {
    use super::*;

    #[tokio::test]
    async fn missing_scope_file_returns_error() {
        let result = read_scope(&["this-file-must-not-exist-for-review-scope-test"]).await;
        assert!(result.is_err(), "missing scope must fail closed");
    }

    #[test]
    fn incomplete_reviewer_panel_cannot_approve() {
        let mut verdicts = ReviewerRole::specialist_panel().map(|reviewer| ReviewerVerdict {
            reviewer,
            approved: true,
            llm_audited: false,
            cross_model_isolated: false,
            findings: vec![],
        });
        assert!(panel_complete(&verdicts));
        assert!(!panel_complete(&verdicts[1..]));
        verdicts[0] = verdicts[1].clone();
        assert!(!panel_complete(&verdicts));
    }
}
