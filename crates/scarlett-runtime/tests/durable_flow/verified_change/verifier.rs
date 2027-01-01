use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

const LANES: [(&str, &[&str]); 10] = [
    ("Fmt", &["cargo", "fmt", "--all", "--check"]),
    ("Compile", &["cargo", "check", "--workspace", "--all-targets", "--all-features", "--frozen"]),
    ("Clippy", &["cargo", "clippy", "--workspace", "--lib", "--bins", "--examples", "--all-features", "--frozen"]),
    ("AstGrep", &["titania-check", "run-lane", "ast-grep"]),
    ("Dylint", &["titania-check", "run-lane", "dylint"]),
    ("PanicScan", &["titania-check", "run-lane", "panic-scan"]),
    ("PolicyScan", &["titania-check", "run-lane", "policy-scan"]),
    ("Test", &["cargo", "test", "--workspace", "--frozen"]),
    ("Deny", &["titania-check", "run-lane", "deny"]),
    ("Build", &["cargo", "build", "--workspace", "--release", "--frozen"]),
];
const SENTINEL: &str = "@@DIGEST@@";

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Mode {
    Clean,
    Stale,
    Reordered,
    NoReceipt,
}

pub struct Verifier {
    _dir: tempfile::TempDir,
    pub binary: PathBuf,
    pub assets: PathBuf,
}

fn evidence(lane: &str, argv: &[&str]) -> Value {
    json!({
        "command": {"executable": argv[0], "argv": argv},
        "tool_version": format!("{lane}-1"),
        "exit_status": {"Exited": {"code": 0}},
        "parsed_result_digest": "a".repeat(64),
    })
}

fn lanes(swap: bool) -> Vec<(&'static str, &'static [&'static str])> {
    let mut lanes = LANES.to_vec();
    if swap {
        lanes.swap(0, 1);
    }
    lanes
}

fn pass_report(swap: bool, receipt: bool) -> Result<String, serde_json::Error> {
    let lanes = lanes(swap);
    let per_lane: Vec<Value> = lanes
        .iter()
        .map(|(lane, argv)| json!({"lane": lane, "outcome": {"Clean": {"evidence": evidence(lane, argv)}}}))
        .collect();
    let proofs: Vec<Value> = lanes
        .iter()
        .map(|(lane, argv)| {
            let raw = serde_json::to_string(&evidence(lane, argv)).unwrap_or_default();
            json!({"lane": lane, "evidence_digest": blake3::hash(raw.as_bytes()).to_hex().as_str(), "clean": true})
        })
        .collect();
    let mut report = json!({"variant": "Pass", "per_lane": per_lane});
    if receipt {
        report["receipt"] = json!({
            "schema_version": 1, "scope": "Release", "source_digest": SENTINEL,
            "cargo_lock_digest": "1".repeat(64), "policy_digest": "2".repeat(64),
            "toolchain_digest": "3".repeat(64), "lanes": proofs,
        });
    }
    serde_json::to_string(&report)
}

fn reject_report() -> Result<String, serde_json::Error> {
    let failure = json!({"ToolFailure": {"tool": "Fmt", "termination": "Failed"}});
    let per_lane: Vec<Value> = LANES
        .iter()
        .enumerate()
        .map(|(index, (lane, _))| {
            if index == 0 {
                json!({"lane": lane, "outcome": {"Failed": failure}})
            } else {
                json!({"lane": lane, "outcome": {"Skipped": "PriorCompilationFailure"}})
            }
        })
        .collect();
    serde_json::to_string(&json!({"variant": "Reject", "per_lane": per_lane, "code_findings": [], "gate_failures": [failure]}))
}

impl Verifier {
    pub fn new(mode: Mode) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let report = pass_report(mode == Mode::Reordered, mode != Mode::NoReceipt)?;
        let (pre, post) = report.split_once(SENTINEL).unwrap_or((&report, ""));
        let seed = if mode == Mode::Stale { "stale-" } else { "" };
        let script = format!(
            "#!/usr/bin/sh\n\
             git=\"git --git-dir=/workspace/.git\"\n\
             tree=$($git rev-parse \"$9^{{tree}}\") || exit 4\n\
             if $git grep -q FORBIDDEN \"$9\"; then printf '%s' '{reject}'; exit 1; fi\n\
             digest=$(printf %s \"{seed}$tree\" | sha256sum | cut -d' ' -f1)\n\
             printf '%s%s%s' '{pre}' \"$digest\" '{post}'\n",
            reject = reject_report()?,
        );
        let binary = dir.path().join("titania-check");
        std::fs::write(&binary, script)?;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755))?;
        let assets = dir.path().join("assets");
        for name in ["bin", "drivers", "toolchains", "registry", "advisory-dbs/advisory-db-test"] {
            std::fs::create_dir_all(assets.join(name))?;
        }
        std::fs::write(assets.join("libtitania_dylint.so"), b"")?;
        let binary = binary.canonicalize()?;
        let assets = assets.canonicalize()?;
        Ok(Self { _dir: dir, binary, assets })
    }
}
