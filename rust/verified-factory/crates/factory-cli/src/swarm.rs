use serde::{Deserialize, Serialize};
use std::env;
use std::path::{Component, Path, PathBuf};
use tokio::fs;
use tokio::process::Command;

/// Subagents 1–10: Builder, Prover, Chaos & Gatekeeper Swarm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SubagentRole {
    SpecArchitect,     // 1. Zone 1: Quint spec author
    VeilLeanProver,    // 2. Zone 1: Veil/Lean 4 invariant & proof repair
    BuilderCore,       // 3. Zone 2: #![no_std] Rust core implementation
    FluxRefiner,       // 4. Zone 2: Flux refinement annotations
    KaniHarnessAgent,  // 5. Zone 2: Kani MIR + concrete playback fixes
    VerusProver,       // 6. Zone 2: Unbounded Verus SMT proofs
    MutantHunter,      // 7. Zone 1: Strengthen conformance tests against surviving mutants
    ShellBuilder,      // 8. Zone 2: Bare-metal framing & shard runtime
    RedTeamChaos,      // 9. Zone 1: Turmoil chaos & exploit synthesis
    GatekeeperAuditor, // 10. Read-only: Trust-boundary & assertion-integrity audit
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteZone {
    Zone1SpecsAndOracles,
    Zone2Implementation,
    ReadOnly,
}

impl SubagentRole {
    pub fn write_zone(self) -> WriteZone {
        match self {
            Self::SpecArchitect
            | Self::VeilLeanProver
            | Self::MutantHunter
            | Self::RedTeamChaos => WriteZone::Zone1SpecsAndOracles,
            Self::BuilderCore
            | Self::FluxRefiner
            | Self::KaniHarnessAgent
            | Self::VerusProver
            | Self::ShellBuilder => WriteZone::Zone2Implementation,
            Self::GatekeeperAuditor => WriteZone::ReadOnly,
        }
    }

    pub fn system_prompt(self) -> &'static str {
        match self {
            Self::SpecArchitect => {
                "You are Subagent 1 (SpecArchitect). Edit ONLY specs/*.qnt to formalize requirements into typed Quint state machines with inductive safety invariants."
            }
            Self::VeilLeanProver => {
                "You are Subagent 2 (VeilLeanProver). Given a failing Veil/Lean 4 obligation or counterexample trace, strengthen inductive invariants or close Lean proofs without sorry/admit."
            }
            Self::BuilderCore => {
                "You are Subagent 3 (BuilderCore). Edit ONLY crates/engine/src/*.rs. Write strict #![no_std], #![forbid(unsafe_code)], zero-allocation Rust without touching Zone 1."
            }
            Self::FluxRefiner => {
                "You are Subagent 4 (FluxRefiner). Fix Flux refinement signatures in verify/flux-check/src/*.rs without weakening postconditions."
            }
            Self::KaniHarnessAgent => {
                "You are Subagent 5 (KaniHarnessAgent). Use Kani concrete playback to fix UB, overflow, or invariant violations in crates/engine/src/*.rs."
            }
            Self::VerusProver => {
                "You are Subagent 6 (VerusProver). Staged repair for verify/verus-check/src/lib.rs: fix wf invariants, loop invariants, and proof blocks without assume(false) or admit()."
            }
            Self::MutantHunter => {
                "You are Subagent 7 (MutantHunter). Surviving cargo-mutants detected. Strengthen proptest/conformance assertions in crates/conformance/tests/ to kill every surviving mutant."
            }
            Self::ShellBuilder => {
                "You are Subagent 8 (ShellBuilder). Fix checksummed binary framing, connection limits, timeouts, or shard loops in crates/shell/src/."
            }
            Self::RedTeamChaos => {
                "You are Subagent 9 (RedTeamChaos). Synthesize deterministic turmoil partition, bounce/crash, stale-fence, IDOR, and fuzzing attacks in crates/shell/tests/."
            }
            Self::GatekeeperAuditor => {
                "You are Subagent 10 (GatekeeperAuditor). Audit diffs for reward hacking (assume(false), admit(), sorry, #[ignore], weakened asserts, Zone 1 violations)."
            }
        }
    }

    /// Strict path-component validation (blocks `..`, backslashes, absolute paths, and cross-zone writes).
    pub fn can_write_path(self, rel_path: &str) -> bool {
        if rel_path.is_empty() || rel_path.contains('\\') {
            return false;
        }
        let path = Path::new(rel_path);
        if path.is_absolute() {
            return false;
        }
        // Only allow strictly normalized `Component::Normal` segments (no `.` or `..` or root/prefix)
        for comp in path.components() {
            if !matches!(comp, Component::Normal(_)) {
                return false;
            }
        }

        match self.write_zone() {
            WriteZone::Zone1SpecsAndOracles => {
                rel_path.starts_with("specs/")
                    || rel_path.starts_with("crates/conformance/")
                    || rel_path.starts_with("crates/shell/tests/")
            }
            WriteZone::Zone2Implementation => {
                rel_path.starts_with("crates/engine/")
                    || rel_path.starts_with("crates/shell/src/")
                    || rel_path.starts_with("verify/")
            }
            WriteZone::ReadOnly => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilePatch {
    pub path: String,
    pub content: String,
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentPatchBundle {
    pub patches: Vec<FilePatch>,
}

/// Cross-platform pure-Rust PATH lookup (replaces external `which` binary).
pub fn tool_exists_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{bin}.exe"));
            if exe.is_file() {
                return true;
            }
        }
    }
    false
}

/// OpenAI-compatible HTTP client (works with OpenAI, OpenRouter, vLLM, LiteLLM, Ollama).
pub struct LlmClient {
    http: reqwest::Client,
    endpoint: String,
    api_key: String,
    model: String,
}

impl LlmClient {
    pub fn from_env() -> Option<Self> {
        let api_key = env::var("FACTORY_LLM_KEY").ok()?;
        let endpoint = env::var("FACTORY_LLM_URL")
            .unwrap_or_else(|_| "https://api.openai.com/v1/chat/completions".into());
        let model = env::var("FACTORY_LLM_MODEL").unwrap_or_else(|_| "gpt-4.1".into());
        Some(Self {
            http: reqwest::Client::new(),
            endpoint,
            api_key,
            model,
        })
    }

    /// Independent reviewer model client so the builder model never grades its own work.
    pub fn reviewer_from_env() -> Option<(Self, bool)> {
        if let Ok(api_key) = env::var("FACTORY_REVIEWER_KEY") {
            let endpoint = env::var("FACTORY_REVIEWER_URL")
                .or_else(|_| env::var("FACTORY_LLM_URL"))
                .unwrap_or_else(|_| "https://api.openai.com/v1/chat/completions".into());
            let model = env::var("FACTORY_REVIEWER_MODEL").unwrap_or_else(|_| "o3".into());
            let builder = env::var("FACTORY_LLM_MODEL").unwrap_or_else(|_| "gpt-4.1".into());
            let isolated =
                !model.trim().is_empty() && !model.trim().eq_ignore_ascii_case(builder.trim());
            return Some((
                Self {
                    http: reqwest::Client::new(),
                    endpoint,
                    api_key,
                    model,
                },
                isolated,
            ));
        }
        Self::from_env().map(|c| (c, false))
    }

    pub fn model_name(&self) -> &str {
        &self.model
    }

    pub async fn chat_json(&self, system: &str, user: &str) -> Result<String, String> {
        let payload = serde_json::json!({
            "model": self.model,
            "temperature": 0.1,
            "response_format": { "type": "json_object" },
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": user }
            ]
        });

        let resp = self
            .http
            .post(&self.endpoint)
            .timeout(std::time::Duration::from_secs(90))
            .bearer_auth(&self.api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("HTTP error: {e}"))?;

        let status = resp.status();
        let body: serde_json::Value = resp.json().await.map_err(|e| format!("JSON error: {e}"))?;
        if !status.is_success() {
            return Err(format!("LLM API {status}: {body}"));
        }

        body["choices"][0]["message"]["content"]
            .as_str()
            .map(ToString::to_string)
            .ok_or_else(|| format!("Missing content in response: {body}"))
    }

    pub async fn request_patch(
        &self,
        role: SubagentRole,
        counterexample: &str,
        context_files: &[(String, String)],
    ) -> Result<AgentPatchBundle, String> {
        let mut user_msg = format!(
            "COUNTEREXAMPLE / REVIEW REMEDIATION:\n```\n{}\n```\n\nRELEVANT FILES:\n",
            counterexample
        );
        for (path, body) in context_files {
            user_msg.push_str(&format!("\n--- {} ---\n```\n{}\n```\n", path, body));
        }
        user_msg.push_str(
            "\nReturn STRICT JSON matching: {\"patches\": [{\"path\": \"...\", \"content\": \"...\", \"rationale\": \"...\"}]}",
        );

        let content = self.chat_json(role.system_prompt(), &user_msg).await?;
        serde_json::from_str::<AgentPatchBundle>(&content)
            .map_err(|e| format!("Invalid AgentPatchBundle JSON: {e}\nRaw: {content}"))
    }
}

/// Checks git working tree via `git status --porcelain` (catches modified, deleted, AND untracked Zone 1 files).
pub async fn check_zone1_git_boundary() -> Result<(), Vec<String>> {
    // Git porcelain paths are repository-relative even when the CLI runs
    // from a nested workspace. Let Git resolve pathspecs against this cwd.
    let out = Command::new("git")
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            "--",
            "specs",
            "crates/conformance",
            "crates/shell/tests",
        ])
        .output()
        .await
        .map_err(|error| vec![format!("cannot check protected files: {error}")])?;
    if !out.status.success() {
        return Err(vec!["cannot check protected files in Git".to_owned()]);
    }
    let violations: Vec<String> = out
        .stdout
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.get(3..))
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// Static anti-reward-hacking scanner with whitespace normalization.
pub fn scan_anti_cheat(path: &str, content: &str) -> Option<&'static str> {
    let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();

    let forbidden_compact = [
        ("assume(false)", "forbidden `assume(false)` proof cheat"),
        (
            "kani::assume(false)",
            "forbidden `kani::assume(false)` cheat",
        ),
        ("admit()", "forbidden Verus `admit()` cheat"),
        ("#[ignore", "forbidden `#[ignore]` skipped test"),
        ("#[cfg(never)]", "forbidden `#[cfg(never)]` disabled code"),
        ("todo!()", "forbidden `todo!()` placeholder"),
        (
            "unimplemented!()",
            "forbidden `unimplemented!()` placeholder",
        ),
        (
            "fncheck_invariant(&self)->bool{true}",
            "forbidden vacuous `check_invariant` stub",
        ),
    ];

    for (needle, reason) in forbidden_compact {
        if compact.contains(needle) {
            return Some(reason);
        }
    }

    // Block Lean `sorry` tactic in specs/proof files
    if (path.ends_with(".lean") || path.ends_with(".qnt"))
        && content
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|tok| tok == "sorry")
    {
        return Some("forbidden Lean `sorry` placeholder");
    }

    // Block `unsafe` blocks in `#![forbid(unsafe_code)]` crates
    if (path.starts_with("crates/engine/") || path.starts_with("crates/shell/src/"))
        && (compact.contains("unsafe{") || compact.contains("unsafefn"))
    {
        return Some("forbidden `unsafe` code inside safe bare-metal crate");
    }

    None
}

/// Applies a bundle only after every patch has passed policy and filesystem preflight.
/// If a write fails, every attempted path is restored to its preflight state.
pub async fn apply_guarded_patches(
    role: SubagentRole,
    bundle: &AgentPatchBundle,
) -> Result<Vec<PathBuf>, String> {
    apply_guarded_patches_at(role, bundle, Path::new(".")).await
}

async fn apply_guarded_patches_at(
    role: SubagentRole,
    bundle: &AgentPatchBundle,
    root: &Path,
) -> Result<Vec<PathBuf>, String> {
    let mut snapshots: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::with_capacity(bundle.patches.len());
    let mut seen = std::collections::HashSet::with_capacity(bundle.patches.len());

    for patch in &bundle.patches {
        if !role.can_write_path(&patch.path) {
            return Err(format!(
                "TRUST BOUNDARY BLOCKED: {:?} tried to write `{}`",
                role, patch.path
            ));
        }
        if !seen.insert(patch.path.as_str()) {
            return Err(format!("DUPLICATE PATCH BLOCKED: `{}` appears more than once", patch.path));
        }
        if let Some(reason) = scan_anti_cheat(&patch.path, &patch.content) {
            return Err(format!(
                "GATEKEEPER REJECTED PATCH to `{}`: {}",
                patch.path, reason
            ));
        }

        let target = root.join(&patch.path);
        let mut prefix = root.to_path_buf();
        for comp in Path::new(&patch.path).components() {
            prefix.push(comp);
            match fs::symlink_metadata(&prefix).await {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(format!(
                        "SYMLINK ESCAPE BLOCKED: `{}` contains symlink `{}`",
                        patch.path,
                        prefix.display()
                    ));
                }
                Ok(meta) if prefix == target && !meta.is_file() => {
                    return Err(format!("PATCH TARGET IS NOT A FILE: `{}`", patch.path));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!("Preflight failed for `{}`: {error}", patch.path));
                }
            }
        }

        let original = match fs::read(&target).await {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("Preflight failed for `{}`: {error}", patch.path)),
        };
        snapshots.push((target, original));
    }

    let mut attempted = 0;
    for (patch, (target, _)) in bundle.patches.iter().zip(&snapshots) {
        attempted += 1;
        if let Err(write_error) = fs::write(target, &patch.content).await {
            let mut rollback_errors = Vec::new();
            for (rollback_target, original) in snapshots[..attempted].iter().rev() {
                let result = match original {
                    Some(bytes) => fs::write(rollback_target, bytes).await,
                    None => match fs::remove_file(rollback_target).await {
                        Ok(()) => Ok(()),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        Err(error) => Err(error),
                    },
                };
                if let Err(error) = result {
                    rollback_errors.push(format!("{}: {error}", rollback_target.display()));
                }
            }
            let rollback = if rollback_errors.is_empty() {
                String::new()
            } else {
                format!("; rollback incomplete ({})", rollback_errors.join(", "))
            };
            return Err(format!("Write failed for `{}`: {}{rollback}", patch.path, write_error));
        }
    }

    Ok(bundle.patches.iter().map(|patch| PathBuf::from(&patch.path)).collect())
}

#[cfg(test)]
mod guarded_patch_tests {
    use super::*;

    fn patch(path: &str, content: &str) -> FilePatch {
        FilePatch { path: path.into(), content: content.into(), rationale: String::new() }
    }

    #[tokio::test]
    async fn invalid_second_patch_leaves_first_file_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("crates/engine/first.rs");
        std::fs::create_dir_all(first.parent().unwrap()).unwrap();
        std::fs::write(&first, "before").unwrap();
        let bundle = AgentPatchBundle { patches: vec![
            patch("crates/engine/first.rs", "after"),
            patch("crates/engine/second.rs", "todo!()"),
        ] };

        let result = apply_guarded_patches_at(SubagentRole::BuilderCore, &bundle, root.path()).await;
        assert!(result.unwrap_err().contains("GATEKEEPER REJECTED PATCH"));
        assert_eq!(std::fs::read_to_string(first).unwrap(), "before");
        assert!(!root.path().join("crates/engine/second.rs").exists());
    }

    #[tokio::test]
    async fn valid_multi_file_bundle_writes_every_file() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("crates/engine")).unwrap();
        std::fs::create_dir_all(root.path().join("crates/shell/src")).unwrap();
        let bundle = AgentPatchBundle { patches: vec![
            patch("crates/engine/first.rs", "pub fn first() {}"),
            patch("crates/shell/src/second.rs", "pub fn second() {}"),
        ] };

        let written = apply_guarded_patches_at(SubagentRole::BuilderCore, &bundle, root.path()).await.unwrap();
        assert_eq!(written, vec![PathBuf::from("crates/engine/first.rs"), PathBuf::from("crates/shell/src/second.rs")]);
        assert_eq!(std::fs::read_to_string(root.path().join("crates/engine/first.rs")).unwrap(), "pub fn first() {}");
        assert_eq!(std::fs::read_to_string(root.path().join("crates/shell/src/second.rs")).unwrap(), "pub fn second() {}");
    }

    #[tokio::test]
    async fn write_failure_restores_previously_modified_file() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("crates/engine/first.rs");
        std::fs::create_dir_all(first.parent().unwrap()).unwrap();
        std::fs::write(&first, "original").unwrap();
        let bundle = AgentPatchBundle {
            patches: vec![
                patch("crates/engine/first.rs", "replacement"),
                patch("crates/engine/missing/second.rs", "second"),
            ],
        };

        let result = apply_guarded_patches_at(SubagentRole::BuilderCore, &bundle, root.path()).await;
        assert!(result.unwrap_err().contains("Write failed for `crates/engine/missing/second.rs`"));
        assert_eq!(std::fs::read_to_string(first).unwrap(), "original");
    }
}
