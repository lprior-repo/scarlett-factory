mod reviewers;
mod swarm;

use reviewers::{ValidationCertificate, run_review_board, workspace_evidence_digest};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;
use swarm::{
    LlmClient, SubagentRole, apply_guarded_patches, check_zone1_git_boundary, tool_exists_in_path,
};
use tempfile::NamedTempFile;
use tokio::fs;
use tokio::process::Command;
use tokio::task::JoinSet;

#[derive(Debug, Clone, Serialize)]
struct GateOutcome {
    tier: String,
    owner_agent: SubagentRole,
    passed: bool,
    skipped: bool,
    duration_ms: u128,
    counterexample: String,
}

#[derive(Debug, Serialize)]
struct FullSwarmCycleReport {
    iteration: usize,
    all_passed: bool,
    verified_evidence_digest: Option<String>,
    gate_outcomes: Vec<GateOutcome>,
    review_certificate: Option<ValidationCertificate>,
}

#[derive(Clone)]
struct GateSpec {
    tier: &'static str,
    owner: SubagentRole,
    bin: &'static str,
    args: Vec<String>,
    context_paths: Vec<&'static str>,
    required: bool,
}

async fn write_git_diff_file() -> Option<NamedTempFile> {
    let out = Command::new("git")
        .args(["diff", "--relative", "HEAD", "--", "."])
        .output()
        .await
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    let file = NamedTempFile::new().ok()?;
    fs::write(file.path(), &out.stdout).await.ok()?;
    Some(file)
}

async fn output_tail(mut stream: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;
    let mut chunk = [0u8; 4096];
    let mut tail = Vec::with_capacity(4096);
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let drop_count = (tail.len() + n).saturating_sub(4096);
        tail.drain(..drop_count);
        tail.extend_from_slice(&chunk[..n]);
    }
    Ok(String::from_utf8_lossy(&tail).into_owned())
}

async fn bounded_gate(spec: &GateSpec, deadline: &str) -> std::io::Result<(bool, String)> {
    use std::process::Stdio;
    // GNU timeout supervises the whole process group, including Cargo children.
    let mut child = Command::new("timeout")
        .args(["--kill-after=5s", deadline, spec.bin])
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("missing stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| std::io::Error::other("missing stderr"))?;
    let (status, out, err) = tokio::time::timeout(std::time::Duration::from_secs(915), async {
        tokio::try_join!(child.wait(), output_tail(stdout), output_tail(stderr))
    })
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "gate did not drain"))??;
    let note = if matches!(status.code(), Some(124 | 137)) {
        "gate timeout or forced termination"
    } else {
        ""
    };
    Ok((status.success(), format!("{note}\n{out}\n{err}")))
}

async fn run_gate(spec: GateSpec) -> GateOutcome {
    let start = Instant::now();
    if !tool_exists_in_path(spec.bin) {
        return GateOutcome {
            tier: spec.tier.into(),
            owner_agent: spec.owner,
            passed: false,
            skipped: true,
            duration_ms: 0,
            counterexample: format!("{} not on PATH (required={}).", spec.bin, spec.required),
        };
    }

    match bounded_gate(&spec, "900s").await {
        Ok((success, snippet)) => GateOutcome {
            tier: spec.tier.into(),
            owner_agent: spec.owner,
            passed: success,
            skipped: false,
            duration_ms: start.elapsed().as_millis(),
            counterexample: if success { String::new() } else { snippet },
        },
        Err(e) => GateOutcome {
            tier: spec.tier.into(),
            owner_agent: spec.owner,
            passed: false,
            skipped: false,
            duration_ms: start.elapsed().as_millis(),
            counterexample: format!("spawn error: {e}"),
        },
    }
}

async fn run_parallel_stage(gates: Vec<GateSpec>) -> Vec<GateOutcome> {
    let mut set = JoinSet::new();
    for g in gates {
        set.spawn(async move { run_gate(g).await });
    }
    let mut out = Vec::new();
    while let Some(res) = set.join_next().await {
        out.push(res.unwrap_or_else(|error| GateOutcome {
            tier: "gate_task_failed".into(),
            owner_agent: SubagentRole::GatekeeperAuditor,
            passed: false,
            skipped: false,
            duration_ms: 0,
            counterexample: error.to_string(),
        }));
    }
    out.sort_by(|a, b| a.tier.cmp(&b.tier));
    out
}

fn should_stop_before_repair(
    iteration: usize,
    max_iters: usize,
    outcomes: &[GateOutcome],
    review_cert: Option<&ValidationCertificate>,
    tree_evidence_matches: bool,
) -> bool {
    iteration >= max_iters
        || outcomes.iter().any(|gate| gate.skipped)
        || review_cert.is_some_and(|cert| !cert.evidence_complete)
        || !tree_evidence_matches
}

fn tree_evidence_matches(
    expected: &str,
    observed: Result<&str, &[String]>,
    review_cert: Option<&ValidationCertificate>,
) -> bool {
    observed.is_ok_and(|observed| {
        observed == expected
            && review_cert.is_none_or(|cert| cert.workspace_fnv1a_digest == expected)
    })
}

fn parse_max_iters(args: &[String]) -> Result<usize, String> {
    let Some(value) = args
        .windows(2)
        .find(|window| window[0] == "--max-iters")
        .map(|window| window[1].as_str())
    else {
        return Ok(5);
    };
    let max_iters = value.parse::<usize>().map_err(|_| {
        format!("invalid --max-iters value `{value}`; provide a positive integer")
    })?;
    if max_iters == 0 {
        return Err("--max-iters must be greater than zero; provide a positive integer".into());
    }
    Ok(max_iters)
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let strict = args.iter().any(|a| a == "--strict");
    let allow_spec_edits = args.iter().any(|a| a == "--allow-spec-edits");
    let review_only = args.iter().any(|a| a == "--review-only");
    let require_reviewer = strict || args.iter().any(|a| a == "--require-reviewer");
    let unanimous = args.iter().any(|a| a == "--unanimous");
    let max_iters = match parse_max_iters(&args) {
        Ok(max_iters) => max_iters,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };

    let builder_llm = LlmClient::from_env().map(Arc::new);
    let reviewer_llm = LlmClient::reviewer_from_env().map(|(c, iso)| (Arc::new(c), iso));

    if let Some((ref r_client, isolated)) = reviewer_llm {
        if !isolated {
            eprintln!(
                "WARN: Reviewers 11–20 are sharing builder model `{}`. Set FACTORY_REVIEWER_KEY/MODEL for cross-model review.",
                r_client.model_name()
            );
        }
    }

    // Standalone 10-subagent Review & Validation Board run
    if review_only {
        let cert = run_review_board(reviewer_llm, unanimous, require_reviewer).await;
        println!("{}", serde_json::to_string_pretty(&cert).unwrap());
        return if cert.approved {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    for iteration in 1..=max_iters {
        let mut outcomes = Vec::new();

        // Stage 0: Subagent 10 (GatekeeperAuditor) Zone 1 lock via `git status --porcelain`
        if !allow_spec_edits {
            let t0 = Instant::now();
            match check_zone1_git_boundary().await {
                Ok(()) => outcomes.push(GateOutcome {
                    tier: "0_zone1_trust_boundary".into(),
                    owner_agent: SubagentRole::GatekeeperAuditor,
                    passed: true,
                    skipped: false,
                    duration_ms: t0.elapsed().as_millis(),
                    counterexample: String::new(),
                }),
                Err(violations) => {
                    outcomes.push(GateOutcome {
                        tier: "0_zone1_trust_boundary".into(),
                        owner_agent: SubagentRole::GatekeeperAuditor,
                        passed: false,
                        skipped: false,
                        duration_ms: t0.elapsed().as_millis(),
                        counterexample: format!(
                            "POLICY VIOLATION: Zone 1 read-only files modified/created: {:?}. Revert or pass --allow-spec-edits.",
                            violations
                        ),
                    });
                    let report = FullSwarmCycleReport {
                        iteration,
                        all_passed: false,
                        verified_evidence_digest: None,
                        gate_outcomes: outcomes,
                        review_certificate: None,
                    };
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                    return ExitCode::FAILURE;
                }
            }
        }

        let checked_evidence_digest = match workspace_evidence_digest().await {
            Ok(digest) => digest,
            Err(errors) => {
                outcomes.push(GateOutcome {
                    tier: "0_workspace_evidence".into(),
                    owner_agent: SubagentRole::GatekeeperAuditor,
                    passed: false,
                    skipped: false,
                    duration_ms: 0,
                    counterexample: format!("Cannot capture verification evidence: {errors:?}"),
                });
                let report = FullSwarmCycleReport {
                    iteration,
                    all_passed: false,
                    verified_evidence_digest: None,
                    gate_outcomes: outcomes,
                    review_certificate: None,
                };
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
                return ExitCode::FAILURE;
            }
        };

        // Stage A: Fast verification gates (run concurrently)
        let mut stage_a = vec![
            GateSpec {
                tier: "1a_quint_veil_lease_pool",
                owner: SubagentRole::VeilLeanProver,
                bin: "quint",
                args: vec![
                    "verify".into(),
                    "specs/lease_pool.qnt".into(),
                    "--backend".into(),
                    "veil".into(),
                    "--main".into(),
                    "lease_pool_3".into(),
                    "--invariant".into(),
                    "safety".into(),
                ],
                context_paths: vec!["specs/lease_pool.qnt"],
                required: strict,
            },
            GateSpec {
                tier: "1b_quint_veil_control_plane",
                owner: SubagentRole::VeilLeanProver,
                bin: "quint",
                args: vec![
                    "verify".into(),
                    "specs/control_plane.qnt".into(),
                    "--backend".into(),
                    "veil".into(),
                    "--main".into(),
                    "control_plane_small".into(),
                    "--invariant".into(),
                    "safety".into(),
                ],
                context_paths: vec!["specs/control_plane.qnt"],
                required: strict,
            },
            GateSpec {
                tier: "2_flux_refinements",
                owner: SubagentRole::FluxRefiner,
                bin: "cargo-flux",
                args: vec![
                    "flux".into(),
                    "--manifest-path".into(),
                    "verify/flux-check/Cargo.toml".into(),
                ],
                context_paths: vec!["verify/flux-check/src/lib.rs"],
                required: strict,
            },
            GateSpec {
                tier: "3a_proptest_conformance",
                owner: SubagentRole::BuilderCore,
                bin: "cargo",
                args: vec!["test".into(), "-p".into(), "conformance".into()],
                context_paths: vec!["crates/engine/src/lib.rs", "crates/engine/src/domain.rs"],
                required: true,
            },
            GateSpec {
                tier: "4_redteam_turmoil_chaos",
                owner: SubagentRole::ShellBuilder,
                bin: "cargo",
                args: vec![
                    "test".into(),
                    "-p".into(),
                    "shell".into(),
                    "--features".into(),
                    "sim".into(),
                ],
                context_paths: vec!["crates/shell/src/lib.rs", "crates/engine/src/domain.rs"],
                required: true,
            },
        ];

        // Run quint-connect MBT drivers automatically when `quint` CLI is present (or in --strict mode)
        if strict || tool_exists_in_path("quint") {
            stage_a.push(GateSpec {
                tier: "3b_quint_connect_mbt",
                owner: SubagentRole::BuilderCore,
                bin: "cargo",
                args: vec![
                    "test".into(),
                    "-p".into(),
                    "conformance".into(),
                    "--features".into(),
                    "quint-mbt".into(),
                ],
                context_paths: vec!["crates/engine/src/lib.rs", "crates/engine/src/domain.rs"],
                required: strict,
            });
        }

        let mut mutants_args = vec![
            "mutants".into(),
            "--package".into(),
            "engine".into(),
            "--test-package".into(),
            "conformance".into(),
            "--no-times".into(),
        ];
        let diff = if tool_exists_in_path("cargo-mutants") {
            write_git_diff_file().await
        } else {
            None
        };
        if let Some(diff_path) = &diff {
            mutants_args.push("--in-diff".into());
            mutants_args.push(diff_path.path().to_string_lossy().into_owned());
        }

        // Stage B: Heavy formal & mutation provers (run concurrently after Stage A is green)
        let stage_b = vec![
            GateSpec {
                tier: "5_cargo_mutants",
                owner: SubagentRole::MutantHunter,
                bin: "cargo-mutants",
                args: mutants_args,
                context_paths: vec!["crates/conformance/tests/prop_state_machine.rs"],
                required: strict,
            },
            GateSpec {
                tier: "6_kani_concrete_playback",
                owner: SubagentRole::KaniHarnessAgent,
                bin: "cargo-kani",
                args: vec![
                    "kani".into(),
                    "-p".into(),
                    "engine".into(),
                    "-Z".into(),
                    "concrete-playback".into(),
                    "--concrete-playback=print".into(),
                ],
                context_paths: vec!["crates/engine/src/lib.rs", "crates/engine/src/domain.rs"],
                required: strict,
            },
            GateSpec {
                tier: "7_verus_unbounded",
                owner: SubagentRole::VerusProver,
                bin: "cargo-verus",
                args: vec![
                    "verus".into(),
                    "verify".into(),
                    "--manifest-path".into(),
                    "verify/verus-check/Cargo.toml".into(),
                ],
                context_paths: vec!["verify/verus-check/src/lib.rs"],
                required: strict,
            },
        ];

        let mut a_out = run_parallel_stage(stage_a.clone()).await;
        let stage_a_failed = a_out.iter().any(|o| !o.passed);
        outcomes.append(&mut a_out);

        if !stage_a_failed {
            let mut b_out = run_parallel_stage(stage_b.clone()).await;
            outcomes.append(&mut b_out);
        }

        let gates_passed = outcomes.iter().all(|o| o.passed && !o.skipped);

        // Stage C: 10-Subagent Independent Review & Validation Board (Subagents 11–20)
        let review_cert = if gates_passed {
            Some(run_review_board(reviewer_llm.clone(), unanimous, require_reviewer).await)
        } else {
            None
        };

        let observed_digest = workspace_evidence_digest().await;
        let evidence_matches = tree_evidence_matches(
            &checked_evidence_digest,
            observed_digest.as_deref().map_err(Vec::as_slice),
            review_cert.as_ref(),
        );
        if !evidence_matches {
            outcomes.push(GateOutcome {
                tier: "9_workspace_evidence_unchanged".into(),
                owner_agent: SubagentRole::GatekeeperAuditor,
                passed: false,
                skipped: false,
                duration_ms: 0,
                counterexample: match &observed_digest {
                    Ok(digest) => format!(
                        "Verification evidence changed: checked={}, observed={}, review={:?}",
                        checked_evidence_digest,
                        digest,
                        review_cert.as_ref().map(|cert| &cert.workspace_fnv1a_digest)
                    ),
                    Err(errors) => format!("Cannot re-read verification evidence: {errors:?}"),
                },
            });
        }
        let all_passed = gates_passed
            && evidence_matches
            && review_cert.as_ref().is_some_and(|c| c.approved);
        let report = FullSwarmCycleReport {
            iteration,
            all_passed,
            verified_evidence_digest: evidence_matches.then_some(checked_evidence_digest.clone()),
            gate_outcomes: outcomes.clone(),
            review_certificate: review_cert.clone(),
        };
        println!("{}", serde_json::to_string_pretty(&report).unwrap());

        if all_passed {
            return ExitCode::SUCCESS;
        }

        // A repair is allowed only when there is another verification pass.
        // A missing tool or reviewer is an infrastructure error, not a coding task.
        if should_stop_before_repair(
            iteration,
            max_iters,
            &outcomes,
            review_cert.as_ref(),
            evidence_matches,
        ) {
            return ExitCode::FAILURE;
        }
        let Some(client) = builder_llm.clone() else {
            eprintln!("Set FACTORY_LLM_KEY to enable automated 20-subagent repair loop.");
            return ExitCode::FAILURE;
        };

        // Collect repair tasks from EITHER failing verification gates OR Review Board tickets
        let mut repair_queue: BTreeMap<usize, (SubagentRole, String, Vec<String>)> =
            BTreeMap::new();
        let mut idx = 0usize;

        for fail in outcomes.into_iter().filter(|o| !o.passed) {
            if let Some(spec) = stage_a
                .iter()
                .chain(stage_b.iter())
                .find(|s| s.tier == fail.tier)
            {
                repair_queue.insert(
                    idx,
                    (
                        fail.owner_agent,
                        fail.counterexample,
                        spec.context_paths
                            .iter()
                            .map(|s| (*s).to_string())
                            .collect(),
                    ),
                );
                idx += 1;
            }
        }

        if let Some(cert) = review_cert {
            for ticket in cert.remediation_tickets {
                repair_queue.insert(
                    idx,
                    (
                        ticket.owner,
                        format!(
                            "REVIEWER {:?} [{:?}] on `{}`: {}",
                            ticket.raised_by, ticket.severity, ticket.file, ticket.summary
                        ),
                        vec![ticket.file],
                    ),
                );
                idx += 1;
            }
        }

        // Fan out LLM patch synthesis concurrently across owning subagents
        let mut patch_jobs = JoinSet::new();
        for (_, (role, cex, paths)) in repair_queue {
            let client_clone = Arc::clone(&client);
            patch_jobs.spawn(async move {
                let mut ctx = Vec::new();
                for p in paths {
                    if let Ok(text) = fs::read_to_string(&p).await {
                        ctx.push((p, text));
                    }
                }
                let res = client_clone.request_patch(role, &cex, &ctx).await;
                (role, res)
            });
        }

        // Apply patches sequentially under GatekeeperAuditor, preventing same-file clobbers
        let mut touched_files: HashSet<String> = HashSet::new();
        while let Some(joined) = patch_jobs.join_next().await {
            match joined {
                Ok((role, Ok(bundle))) => {
                    if bundle
                        .patches
                        .iter()
                        .any(|p| touched_files.contains(&p.path))
                    {
                        eprintln!(
                            "Deferred conflicting patch from {:?} (file already patched this cycle)",
                            role
                        );
                        continue;
                    }
                    match apply_guarded_patches(role, &bundle).await {
                        Ok(written) => {
                            for w in &written {
                                touched_files.insert(w.to_string_lossy().into_owned());
                            }
                            eprintln!("Subagent {:?} applied guarded patches: {:?}", role, written);
                        }
                        Err(policy_err) => eprintln!("Gatekeeper blocked patch: {policy_err}"),
                    }
                }
                Ok((role, Err(err))) => eprintln!("Subagent {:?} LLM call failed: {err}", role),
                Err(join_err) => eprintln!("Repair task panicked: {join_err}"),
            }
        }
    }

    ExitCode::FAILURE
}

#[cfg(test)]
mod gate_tests {
    use super::*;
    #[test]
    fn zero_iteration_limit_is_rejected_with_actionable_message() {
        let args = vec!["factory-cli".into(), "--max-iters".into(), "0".into()];
        let error = parse_max_iters(&args).unwrap_err();
        assert!(error.contains("--max-iters must be greater than zero"));
        assert!(error.contains("positive integer"));
    }


    #[tokio::test]
    async fn stalled_gate_is_killed_and_large_output_is_bounded() {
        let mut gate = GateSpec {
            tier: "fixture",
            owner: SubagentRole::GatekeeperAuditor,
            bin: "sleep",
            args: vec!["30".to_owned()],
            context_paths: vec![],
            required: true,
        };
        let (ok, output) = bounded_gate(&gate, "0.1s").await.unwrap();
        assert!(!ok && output.contains("timeout"));
        gate.bin = "sh";
        gate.args = vec!["-c".into(), "head -c 65536 /dev/zero; printf done".into()];
        let (ok, output) = bounded_gate(&gate, "5s").await.unwrap();
        assert!(ok && output.len() <= 4100 && output.contains("done"));
    }

    fn certificate(digest: &str) -> ValidationCertificate {
        ValidationCertificate {
            issued_by: reviewers::ReviewerRole::ReleaseQuorumJudge,
            approved: true,
            unanimous_required: false,
            reviewer_required: false,
            reviewer_model: None,
            evidence_complete: true,
            llm_reviews: 0,
            reviewers_approved: 9,
            reviewers_total: 9,
            critical_count: 0,
            high_count: 0,
            workspace_fnv1a_digest: digest.to_owned(),
            verdicts: Vec::new(),
            remediation_tickets: Vec::new(),
        }
    }

    #[test]
    fn final_iteration_never_schedules_an_unverifiable_repair() {
        let outcomes = Vec::new();
        assert!(should_stop_before_repair(3, 3, &outcomes, None, true));
        assert!(!should_stop_before_repair(2, 3, &outcomes, None, true));
    }

    #[test]
    fn report_requires_last_observed_tree_and_certificate_to_match_checked_tree() {
        let cert = certificate("checked");
        assert!(tree_evidence_matches("checked", Ok("checked"), Some(&cert)));
        assert!(!tree_evidence_matches("checked", Ok("changed"), Some(&cert)));
        let changed_cert = certificate("reviewed-another-tree");
        assert!(!tree_evidence_matches(
            "checked",
            Ok("checked"),
            Some(&changed_cert)
        ));
        assert!(!tree_evidence_matches("checked", Err(&[]), None));
        assert!(should_stop_before_repair(
            1,
            3,
            &[],
            Some(&cert),
            false
        ));
    }
}
