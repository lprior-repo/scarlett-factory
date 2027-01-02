use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

type Checked<T = ()> = Result<T, Box<dyn Error>>;

const WORKS: &str = "demo::demo$works";
const API_ROWS: &str = "docs/requirements/run-api-api/runs.txt";

const RUN_API_FILES: [(&str, &str); 9] = [
    (
        "docs/public/api-reference/run-api-api.yaml",
        "paths:\n  /a:\n    get:\n      operationId: getA\n      tags: [Runs]\n  /b:\n    get:\n      operationId: getB\n      tags: [Runs]\n",
    ),
    ("apps/run-api-web/app/router.tsx", "route(\"runs\", Runs),\n"),
    ("apps/run-api-web/app/install-router.tsx", "index: true,\n"),
    (
        "apps/run-api-web-v2/src/shell/pages.ts",
        "export const routes = [\n\"home\",\n] as const;\n",
    ),
    ("apps/run-api-web-v2/src/app.tsx", "\n"),
    (
        "lib/components/run-api-checkpoint/src/lib.rs",
        "#[test]\nfn fires() {}\n",
    ),
    ("lib/components/run-api-interview/src/lib.rs", "\n"),
    ("lib/components/run-api-workflow/src/operations/a.rs", "\n"),
    ("lib/components/run-api-workflow/src/error.rs", "\n"),
];

const AGENT_API_FILES: [(&str, &str); 9] = [
    (
        "packages/server/src/server/handlers/agents.ts",
        "export const A = createRoute({\n  method: 'GET',\n  path: '/agents',\n});\n",
    ),
    (
        "packages/server/src/server/mcp/config.ts",
        "export const BASE = '/mcp';\n",
    ),
    ("packages/_internals/voice/src/routes/index.ts", "\n"),
    ("packages/server/src/server/mcp/route.ts", "\n"),
    ("packages/server/src/server/mcp/descriptor.ts", "\n"),
    (
        "packages/playground/src/App.tsx",
        "{ path: '/agents', x }\n",
    ),
    (
        "docs/src/content/en/reference/sidebars.js",
        "{ type: 'doc', id: 'acp/agent', label: 'Agent' }\n",
    ),
    ("docs/src/content/en/reference/acp/agent.mdx", "\n"),
    (
        "workflows/_test-utils/src/domains/abort.ts",
        "it('aborts', f);\n",
    ),
];

const REPO_FILES: [(&str, &str); 7] = [
    (
        "docs/superpowers/specs/2026-12-24-scarlett-factory-design.md",
        "# Design\n## 1. One\nrule\n",
    ),
    (
        "docs/requirements/source/design-requirements.txt",
        "1.1 | 3 | the rule\n",
    ),
    (
        "docs/requirements/exclusions.txt",
        "ruling U-3 user 2027-01-01 out of scope\nexclude U-3 run-api-api:GET /b\n",
    ),
    (
        "docs/workflow-corpus-agent-api.md",
        "## Rows\n| `abort.ts:1` | aborts | abort | pending | pending |\n",
    ),
    (
        "docs/workflow-corpus-run-api.md",
        "## Rows\n| `lib/components/run-api-checkpoint/src/lib.rs:2` | fires | engine | pending | pending |\n",
    ),
    (
        "crates/demo/src/lib.rs",
        "#[test]\nfn works() {}\n#[test]\nfn lonely() {}\n",
    ),
    (
        "crates/scarlett-server/src/api/contract/operations.rs",
        "Operation {\n family: Family::RunApi,\n operation: \"getA\",\n method: \"GET\",\n path: \"/a\",\n slice: \"FB01\",\n},\nOperation {\n family: Family::RunApi,\n operation: \"getB\",\n method: \"GET\",\n path: \"/b\",\n slice: \"FB01\",\n},\nOperation {\n family: Family::AgentApi,\n operation: \"LIST\",\n method: \"GET\",\n path: \"/api/agents\",\n slice: \"MA01\",\n},\n",
    ),
];

struct Fixture {
    dir: TempDir,
}

fn write(path: &Path, text: &str) -> Checked {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(fs::write(path, text)?)
}

fn git(checkout: &Path, args: &[&str]) -> Checked<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

fn commit(checkout: &Path) -> Checked {
    git(checkout, &["add", "-A"])?;
    git(checkout, &["commit", "-q", "--allow-empty", "-m", "x"]).map(|_| ())
}

fn create(checkout: &Path, files: &[(&str, &str)]) -> Checked {
    for (name, text) in files {
        write(&checkout.join(name), text)?;
    }
    git(checkout, &["init", "-q"])?;
    commit(checkout)
}

impl Fixture {
    fn complete() -> Checked<Fixture> {
        let fixture = Fixture {
            dir: tempfile::tempdir()?,
        };
        create(&fixture.path("run_api"), &RUN_API_FILES)?;
        create(&fixture.path("agent_api"), &AGENT_API_FILES)?;
        create(&fixture.repo(), &REPO_FILES)?;
        let generated = fixture.parity("generate", &fixture.sources())?;
        assert_eq!(
            generated.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        fixture.cover_pending_rows()?;
        commit(&fixture.repo())?;
        git(&fixture.repo(), &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
        fixture.record_all(&[(WORKS, "ok")])?;
        Ok(fixture)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.path("repo")
    }

    fn sources(&self) -> Vec<String> {
        let path = |name| self.path(name).display().to_string();
        vec![
            "--run-api-src".into(),
            path("run_api"),
            "--agent-api-src".into(),
            path("agent_api"),
        ]
    }

    fn parity(&self, command: &str, args: &[String]) -> Checked<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
            .arg(command)
            .arg("--repo")
            .arg(self.repo())
            .args(args)
            .output()?)
    }

    fn cover_pending_rows(&self) -> Checked {
        for source in fs::read_dir(self.repo().join("docs/requirements"))? {
            let source = source?.path();
            if !source.is_dir() || source.ends_with("source") {
                continue;
            }
            for file in fs::read_dir(source)? {
                let file = file?.path();
                let rows: String = fs::read_to_string(&file)?
                    .lines()
                    .map(|line| match line.strip_suffix(" | - | -") {
                        Some(head) if line.contains(" | pending | ") => format!(
                            "{} | {WORKS} | -\n",
                            head.replacen(" | pending | ", " | covered | ", 1)
                        ),
                        _ => format!("{line}\n"),
                    })
                    .collect();
                fs::write(&file, rows)?;
            }
        }
        Ok(())
    }

    fn record_all(&self, tests: &[(&str, &str)]) -> Checked {
        let head = git(&self.repo(), &["rev-parse", "HEAD"])?;
        let mut text = format!("{{\"type\":\"scarlett-requirements-run\",\"commit\":\"{head}\"}}\n");
        for (name, event) in tests {
            text.push_str(&format!(
                "{{\"type\":\"test\",\"event\":\"{event}\",\"name\":\"{name}\"}}\n"
            ));
        }
        write(&self.path("run.jsonl"), &text)
    }

    fn edit(&self, file: &str, change: impl Fn(&str) -> String) -> Checked {
        let path = self.repo().join(file);
        let before = fs::read_to_string(&path)?;
        let after = change(&before);
        assert_ne!(before, after, "the edit to {file} must change it");
        fs::write(&path, after)?;
        commit(&self.repo())?;
        self.record_all(&[(WORKS, "ok")])
    }

    fn check(&self) -> Checked<(Option<i32>, Vec<String>)> {
        let mut args = self.sources();
        args.extend([
            "--results".into(),
            self.path("run.jsonl").display().to_string(),
        ]);
        let output = self.parity("check", &args)?;
        let kinds = String::from_utf8(output.stdout)?
            .lines()
            .filter_map(|line| line.split_once(": ").map(|(kind, _)| kind.to_string()))
            .filter(|kind| !kind.starts_with(' '))
            .collect();
        Ok((output.status.code(), kinds))
    }

    fn assert_fails_with(&self, kinds: &[&str]) -> Checked {
        let expected: Vec<String> = kinds.iter().map(|kind| kind.to_string()).collect();
        assert_eq!(self.check()?, (Some(1), expected));
        Ok(())
    }
}

#[test]
fn a_complete_ledger_exits_zero() -> Checked {
    assert_eq!(Fixture::complete()?.check()?, (Some(0), Vec::new()));
    Ok(())
}

#[test]
fn check_reports_proven_density_and_only_credits_green_deletions() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.edit("crates/demo/src/lib.rs", |text| text.replace("#[test]\nfn lonely() {}\n", ""))?;
    let mut args = fixture.sources();
    args.extend(["--results".into(), fixture.path("run.jsonl").display().to_string()]);
    let green = fixture.parity("check", &args)?;
    assert!(green.status.success());
    let text = String::from_utf8(green.stdout)?;
    assert!(text.contains("proven clauses per 1000 non-test lines = "));
    assert!(text.contains("green deleted lines = 2"));
    fixture.record_all(&[(WORKS, "failed")])?;
    let failed = fixture.parity("check", &args)?;
    assert_eq!(failed.status.code(), Some(1));
    assert!(String::from_utf8(failed.stdout)?.contains("green deleted lines = unavailable"));
    Ok(())
}

#[test]
fn merge_ci_runs_full_gate_and_rejects_failed_or_changed_checkout() -> Checked {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::complete()?;
    let bin = fixture.path("bin");
    fs::create_dir(&bin)?;
    let moon = bin.join("moon");
    let marker = fixture.path("arguments");
    write(&moon, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$MARKER\"\n[ -z \"${MOON_EXEC_PLAN:-}\" ] || exit 3\n[ \"${MODE:-}\" != fail ] || exit 1\n[ \"${MODE:-}\" != dirty ] || printf x >> crates/demo/src/lib.rs\nexit 0\n")?;
    fs::set_permissions(&moon, fs::Permissions::from_mode(0o755))?;
    let path = format!("{}:{}", bin.display(), std::env::var("PATH")?);
    let run = |mode: &str| -> Checked<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
            .arg("merge-ci").arg("--repo").arg(fixture.repo())
            .env("PATH", &path).env("MARKER", &marker).env("MODE", mode)
            .env("MOON_EXEC_PLAN", "partial.json").output()?)
    };
    assert!(run("")?.status.success());
    assert_eq!(fs::read_to_string(&marker)?, "ci\n--force\n");
    assert!(!run("fail")?.status.success());
    assert!(!run("dirty")?.status.success());
    Ok(())
}

#[test]
fn a_pending_row_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.edit(API_ROWS, |text| {
        text.replacen(" | covered | ", " | pending | ", 1)
    })?;
    fixture.assert_fails_with(&["pending"])
}

#[test]
fn a_missing_row_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.edit(API_ROWS, |text| {
        text.lines()
            .skip(1)
            .map(|line| format!("{line}\n"))
            .collect()
    })?;
    fixture.assert_fails_with(&["count-mismatch", "missing-row"])
}

#[test]
fn a_missing_row_still_fails_when_the_recorded_count_is_lowered_to_match() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.edit(API_ROWS, |text| {
        text.lines()
            .skip(1)
            .map(|line| format!("{line}\n"))
            .collect()
    })?;
    fixture.edit("docs/requirements/sources.txt", |text| {
        text.replace("count run-api-api 2", "count run-api-api 1")
    })?;
    fixture.assert_fails_with(&["count-mismatch", "missing-row"])
}

#[test]
fn a_duplicate_row_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.edit(API_ROWS, |text| {
        text.lines()
            .take(1)
            .chain(text.lines())
            .map(|line| format!("{line}\n"))
            .collect()
    })?;
    fixture.assert_fails_with(&["count-mismatch", "duplicate-id"])
}

#[test]
fn an_unknown_test_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.edit(API_ROWS, |text| text.replace(WORKS, "demo::demo$absent"))?;
    fixture.assert_fails_with(&["unknown-test"])
}

#[test]
fn a_test_absent_from_the_run_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.edit(API_ROWS, |text| text.replace(WORKS, "demo::demo$lonely"))?;
    fixture.assert_fails_with(&["test-not-run"])
}

#[test]
fn an_ignored_test_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.record_all(&[(WORKS, "ignored")])?;
    fixture.assert_fails_with(&["ignored-test"])
}

#[test]
fn a_failed_test_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.record_all(&[(WORKS, "failed")])?;
    fixture.assert_fails_with(&["failed-test"])
}

#[test]
fn results_from_another_commit_exit_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    commit(&fixture.repo())?;
    fixture.assert_fails_with(&["stale-results"])
}

#[test]
fn an_exclusion_without_a_user_ruling_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.edit("docs/requirements/exclusions.txt", |text| {
        text.replace("U-3 user", "U-3 orchestrator")
    })?;
    fixture.assert_fails_with(&["unapproved-exclusion"])
}

#[test]
fn a_wrong_count_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    fixture.edit("docs/requirements/sources.txt", |text| {
        text.replace("count run-api-api 2", "count run-api-api 3")
    })?;
    fixture.assert_fails_with(&["count-mismatch"])
}

#[test]
fn an_upstream_checkout_off_its_pin_exits_nonzero() -> Checked {
    let fixture = Fixture::complete()?;
    commit(&fixture.path("agent_api"))?;
    fixture.assert_fails_with(&["source-pin"])
}

#[test]
fn checking_without_a_recorded_run_is_an_error() -> Checked {
    let fixture = Fixture::complete()?;
    let output = fixture.parity("check", &fixture.sources())?;
    assert_eq!(output.status.code(), Some(2));
    Ok(())
}

#[test]
fn record_keeps_complete_runs_only() -> Checked {
    let fixture = Fixture::complete()?;
    let out = fixture.path("run.jsonl");
    let record = |exit: u8| {
        fs::remove_file(&out).ok();
        let script = format!(
            "echo '{{\"type\":\"test\",\"event\":\"ok\",\"name\":\"{WORKS}\"}}'; exit {exit}"
        );
        let args = [
            "--out",
            &out.display().to_string(),
            "--",
            "sh",
            "-c",
            &script,
        ]
        .map(str::to_string);
        fixture
            .parity("record", &args)
            .map(|output| (output.status.code(), out.is_file()))
    };
    assert_eq!(record(101)?, (Some(2), false));
    assert_eq!(record(100)?, (Some(0), true));
    assert_eq!(record(0)?, (Some(0), true));
    assert_eq!(fixture.check()?, (Some(0), Vec::new()));
    write(&fixture.repo().join("dirty"), "x")?;
    assert_eq!(record(0)?, (Some(2), false));
    Ok(())
}
