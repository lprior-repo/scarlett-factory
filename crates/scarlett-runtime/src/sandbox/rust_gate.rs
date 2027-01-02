use super::SandboxError;
use std::ffi::OsString;

pub(super) const OPTIONAL_TOOLS: &[&str] = &[
    "cargo-fmt", "rustfmt", "cargo-clippy", "clippy-driver", "cargo-nextest", "cargo-mutants",
    "cargo-miri", "miri", "cargo-kani", "kani", "kani-compiler", "cbmc", "goto-cc", "goto-instrument",
    "cargo-fuzz", "cargo-semver-checks", "cargo-deny", "cargo-audit",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RustCheck {
    Lint { pedantic: bool },
    Clause { test: String },
    Remaining { clauses: Vec<String> },
    Doc,
    Properties { test: Option<String> },
    Mutants { base: String },
    Miri,
    Kani { harness: String, unwind: u16 },
    Fuzz { target: String },
    Benchmark { target: String },
    Semver { base: String },
    Deny,
    Audit,
    CleanTest,
    CleanCheck,
}

impl RustCheck {
    pub(super) fn tools(&self) -> &'static [&'static str] {
        match self {
            Self::Lint { .. } => &["cargo-clippy", "clippy-driver"],
            Self::Clause { .. } | Self::Remaining { .. } | Self::Properties { .. } => &["cargo-nextest"],
            Self::Doc | Self::CleanTest | Self::CleanCheck | Self::Benchmark { .. } => &[],
            Self::Mutants { .. } => &["cargo-mutants", "cargo-nextest"],
            Self::Miri => &["cargo-miri", "miri"],
            Self::Kani { .. } => &["cargo-kani"],
            Self::Fuzz { .. } => &["cargo-fuzz"],
            Self::Semver { .. } => &["cargo-semver-checks"],
            Self::Deny => &["cargo-deny"],
            Self::Audit => &["cargo-audit"],
        }
    }

    pub(super) fn base(&self) -> Option<&str> {
        match self {
            Self::Mutants { base } | Self::Semver { base } => Some(base),
            _ => None,
        }
    }

    pub(super) fn args(&self, package: &str) -> Result<Vec<OsString>, SandboxError> {
        let args = |values: &[&str]| values.iter().map(OsString::from).collect::<Vec<_>>();
        let test = |filter: &str, empty: &str| args(&[
            "cargo", "nextest", "run", "--locked", "--offline", "-p", package, "--no-tests", empty,
            "--fail-fast", "-E", filter,
        ]);
        Ok(match self {
            Self::Lint { pedantic } => {
                let mut argv = args(&["cargo", "clippy", "--locked", "--offline", "-p", package,
                    "--all-targets", "--", "-Dwarnings", "-Fclippy::undocumented_unsafe_blocks",
                    "-Fclippy::unwrap_used", "-Fclippy::expect_used", "-Fclippy::panic"]);
                if *pedantic { argv.push("-Dclippy::pedantic".into()); }
                argv
            }
            Self::Clause { test: name } | Self::Properties { test: Some(name) } => {
                test(&format!("test(={})", identifier(name)?), "fail")
            }
            Self::Remaining { clauses } => {
                if clauses.len() > 32 { return Err(invalid()); }
                let mut expression = String::from("all()");
                for clause in clauses {
                    expression.push_str(" - test(=");
                    expression.push_str(identifier(clause)?);
                    expression.push(')');
                }
                test(&expression, if clauses.is_empty() { "fail" } else { "pass" })
            }
            Self::Properties { test: None } => test("test(/(^|::|_)(prop|property|proptest)_/)", "fail"),
            Self::Doc => args(&["cargo", "test", "--doc", "--locked", "--offline", "-p", package]),
            Self::CleanTest => args(&["cargo", "test", "--locked", "--offline", "-p", package]),
            Self::CleanCheck => args(&["cargo", "check", "--locked", "--offline", "--quiet", "-p", package]),
            Self::Mutants { base } => args(&["/usr/bin/sh", "-ec", concat!(
                "export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null; ",
                "git add --force --all; git diff --cached --no-ext-diff --no-textconv --no-renames --no-color \"$1\" -- '*.rs' > /target/changes.diff; ",
                "status=0; cargo mutants --no-config --baseline=run --test-tool=nextest --jobs=1 --timeout=300 ",
                "--cargo-arg=--locked --package \"$2\" --in-diff /target/changes.diff --output /target 1>&2 || status=$?; ",
                "case $status in 0|2) ;; *) exit $status;; esac; ",
                "printf '[ '; /usr/bin/cat /target/mutants.out/mutants.json; printf ', '; ",
                "/usr/bin/cat /target/mutants.out/outcomes.json; printf ' ]'"
            ), "mutants", base, package]),
            Self::Miri => args(&["cargo", "miri", "test", "--locked", "--offline", "-p", package]),
            Self::Kani { harness, unwind } => {
                if !(1..=1024).contains(unwind) { return Err(invalid()); }
                args(&["cargo", "kani", "--package", package, "-j", "1", "--harness", identifier(harness)?,
                    "--exact", "--unwind", &unwind.to_string()])
            }
            Self::Fuzz { target } => args(&["cargo", "fuzz", "run", identifier(target)?, "/target/corpus", "--",
                "-max_total_time=60", "-timeout=5", "-max_len=65536", "-rss_limit_mb=1024",
                "-artifact_prefix=/target/", "-print_final_stats=1"]),
            Self::Benchmark { target } => args(&["/usr/bin/sh", "-ec", concat!(
                "export CRITERION_HOME=/target/criterion; ",
                "cargo bench --locked --offline --package \"$1\" --bench \"$2\" -- --noplot > /target/bench.log; ",
                "/usr/bin/grep '^allocations: ' /target/bench.log; ",
                "exec /usr/bin/cat \"/target/criterion/$2/new/sample.json\""
            ), "bench", package, identifier(target)?]),
            Self::Semver { base } => args(&["cargo", "semver-checks", "check-release", "--package", package,
                "--baseline-rev", base]),
            Self::Deny => args(&["cargo", "deny", "--locked", "--offline", "check", "bans", "licenses", "sources"]),
            Self::Audit => args(&["cargo", "audit", "--no-fetch", "--db", "/toolchain/lib/rustlib/advisory-db",
                "--file", "Cargo.lock", "--deny", "warnings"]),
        })
    }
}

fn invalid() -> SandboxError {
    SandboxError::InvalidName { value: "invalid Rust verifier target".into() }
}

pub(crate) fn identifier(name: &str) -> Result<&str, SandboxError> {
    if name.is_empty() || name.len() > 128 || name.starts_with('-')
        || !name.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"_-:".contains(&ch)) {
        return Err(invalid());
    }
    Ok(name)
}
