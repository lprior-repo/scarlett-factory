use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::workspace_sandbox::local_command::{self, CommandOptions, CommandResult};
use crate::workspace_sandbox::local_sandbox::LocalSandboxSpec;
use base64::Engine as _;

#[derive(Clone, PartialEq, Eq)]
pub struct RepoPlan {
    pub clone_url: String,
    pub default_branch: String,
    pub branch: String,
    pub base_branch: String,
    pub username: String,
    pub token: String,
    pub setup_command: Option<String>,
}

impl std::fmt::Debug for RepoPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepoPlan")
            .field("clone_url", &self.clone_url)
            .field("default_branch", &self.default_branch)
            .field("branch", &self.branch)
            .field("base_branch", &self.base_branch)
            .field("username", &self.username)
            .field("token", &"[redacted]")
            .field("setup_command", &self.setup_command)
            .finish()
    }
}

#[derive(Debug)]
pub struct RepoStartHooks {
    spec: LocalSandboxSpec,
    plan: RepoPlan,
    host_path: Option<String>,
}

impl RepoStartHooks {
    pub fn new(spec: LocalSandboxSpec, plan: RepoPlan) -> Self {
        Self {
            spec,
            plan,
            host_path: std::env::var("PATH").ok(),
        }
    }

    fn run(
        &self,
        command: &str,
        args: &[&str],
        env: Option<&BTreeMap<String, String>>,
    ) -> Result<CommandResult, String> {
        local_command::execute(
            self.host_path.as_deref(),
            &self.spec,
            command,
            args,
            CommandOptions {
                cwd: None,
                env,
                timeout_ms: None,
            },
        )
        .map_err(|error| error.to_string())
    }

    fn git(
        &self,
        args: &[&str],
        env: Option<&BTreeMap<String, String>>,
    ) -> Result<CommandResult, String> {
        self.run("git", args, env)
    }

    fn git_ok(
        &self,
        args: &[&str],
        env: Option<&BTreeMap<String, String>>,
        what: &str,
    ) -> Result<String, String> {
        let result = self.git(args, env)?;
        if result.success {
            Ok(result.stdout.trim().to_owned())
        } else {
            Err(format!(
                "{what} failed (exit {}): {}",
                result.exit_code,
                detail(&result)
            ))
        }
    }

    fn auth_env(&self) -> Result<BTreeMap<String, String>, String> {
        if self.plan.username.is_empty() || self.plan.token.is_empty() {
            return Err("Repository access did not include usable credentials.".to_owned());
        }
        let scope = https_scope(&self.plan.clone_url)?;
        let authorization = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", self.plan.username, self.plan.token));
        let header = format!("Authorization: Basic {authorization}");
        let alternate = match scope.strip_suffix(".git") {
            Some(bare) => bare.to_owned(),
            None => format!("{scope}.git"),
        };
        Ok(BTreeMap::from([
            ("GIT_CONFIG_COUNT".to_owned(), "2".to_owned()),
            (
                "GIT_CONFIG_KEY_0".to_owned(),
                format!("http.{scope}.extraHeader"),
            ),
            ("GIT_CONFIG_VALUE_0".to_owned(), header.clone()),
            (
                "GIT_CONFIG_KEY_1".to_owned(),
                format!("http.{alternate}.extraHeader"),
            ),
            ("GIT_CONFIG_VALUE_1".to_owned(), header),
            ("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned()),
        ]))
    }

    fn ensure_git(&self) -> Result<(), String> {
        self.git_ok(&["--version"], None, "git --version")
            .map_err(|detail| format!("git is not installed in the sandbox: {detail}"))?;
        Ok(())
    }

    fn validate_branches(&self) -> Result<(), String> {
        for (label, branch) in [
            ("branch", self.plan.branch.as_str()),
            ("base branch", self.plan.base_branch.as_str()),
        ] {
            let reference = format!("refs/heads/{branch}");
            if branch.is_empty()
                || branch.starts_with('-')
                || !self.git(&["check-ref-format", &reference], None)?.success
            {
                return Err(format!("Refusing to start: invalid {label} '{branch}'."));
            }
        }
        Ok(())
    }

    fn materialize(&self) -> Result<(), String> {
        let workdir = Path::new(&self.spec.working_directory);
        if workdir.join(".git").exists() {
            let remote = self.git(&["config", "--get", "remote.origin.url"], None)?;
            let stored = remote.stdout.trim().trim_end_matches('/');
            let wanted = self.plan.clone_url.trim_end_matches('/');
            if remote.success && stored == wanted {
                return Ok(());
            }
        }
        if self.plan.default_branch.is_empty() || self.plan.default_branch.starts_with('-') {
            return Err(format!(
                "Refusing to materialize: invalid default branch '{}'.",
                self.plan.default_branch
            ));
        }
        let auth = self.auth_env()?;
        clear_dir(workdir)?;
        let workdir_text = self.spec.working_directory.clone();
        let clone = self.git(
            &[
                "clone",
                "--single-branch",
                "--branch",
                &self.plan.default_branch,
                "--",
                &self.plan.clone_url,
                &workdir_text,
            ],
            Some(&auth),
        )?;
        if !clone.success {
            return Err(format!(
                "clone failed (exit {}): {}",
                clone.exit_code,
                detail(&clone)
            ));
        }
        Ok(())
    }

    fn checkout_branch(&self) -> Result<(), String> {
        let current = self.git_ok(&["branch", "--show-current"], None, "branch --show-current")?;
        if current == self.plan.branch {
            return Ok(());
        }
        let exists = self.git(
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{}", self.plan.branch),
            ],
            None,
        )?;
        if exists.success {
            self.git_ok(&["checkout", &self.plan.branch], None, "checkout")?;
            return Ok(());
        }
        let auth = self.auth_env()?;
        let shallow = self.git_ok(&["rev-parse", "--is-shallow-repository"], None, "check repository history")?;
        let args = if shallow == "true" {
            vec!["fetch", "--unshallow", "origin", self.plan.base_branch.as_str()]
        } else {
            vec!["fetch", "origin", self.plan.base_branch.as_str()]
        };
        self.git_ok(&args, Some(&auth), "fetch base branch")?;
        self.git_ok(
            &["checkout", "-b", &self.plan.branch, "FETCH_HEAD"],
            None,
            "create session branch",
        )?;
        Ok(())
    }

    fn setup(&self) -> Result<(), String> {
        let Some(command) = self.plan.setup_command.as_deref() else {
            return Ok(());
        };
        let result = self.run(command, &[], None)?;
        if result.success {
            Ok(())
        } else {
            Err(format!(
                "setup command failed (exit {}): {}",
                result.exit_code,
                detail(&result)
            ))
        }
    }

    pub fn start(&self) -> Result<(), String> {
        self.validate_branches()?;
        self.ensure_git()?;
        self.materialize()?;
        self.checkout_branch()?;
        self.setup()
    }
}

fn https_scope(clone_url: &str) -> Result<String, String> {
    let rest = clone_url
        .strip_prefix("https://")
        .ok_or_else(|| "Repository clone URL must be https.".to_owned())?;
    if rest.is_empty() || rest.contains(['?', '#']) || rest.starts_with('/') {
        return Err("Repository clone URL must be https.".to_owned());
    }
    Ok(format!("https://{}", rest.trim_end_matches('/')))
}

fn clear_dir(dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|error| error.to_string())?;
    for entry in entries {
        let path = entry.map_err(|error| error.to_string())?.path();
        let removed = if fs::symlink_metadata(&path)
            .map_err(|error| error.to_string())?
            .file_type()
            .is_dir()
        {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        removed.map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn detail(result: &CommandResult) -> String {
    let text = if result.stderr.trim().is_empty() {
        result.stdout.trim()
    } else {
        result.stderr.trim()
    };
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use std::{
        error::Error,
        io,
        path::{Path, PathBuf},
        process::{Command, Output},
    };

    use super::*;

    type TestResult = Result<(), Box<dyn Error>>;

    struct Fixture {
        root: tempfile::TempDir,
        clone_url: String,
    }

    fn git(dir: &Path, args: &[&str]) -> Result<Output, Box<dyn Error>> {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        Ok(output)
    }

    impl Fixture {
        fn new() -> Result<Self, Box<dyn Error>> {
            let root = tempfile::tempdir()?;
            let origin = root.path().join("origin.git");
            let seed = root.path().join("seed");
            fs::create_dir_all(&seed)?;
            git(&seed, &["init", "-q", "-b", "main"])?;
            fs::write(seed.join("readme.txt"), "main\n")?;
            git(&seed, &["add", "."])?;
            git(&seed, &["commit", "-q", "-m", "main"])?;
            git(&seed, &["checkout", "-q", "-b", "base"])?;
            fs::write(seed.join("readme.txt"), "base\n")?;
            git(&seed, &["commit", "-qam", "base"])?;
            git(&seed, &["checkout", "-q", "main"])?;
            let seed = seed
                .to_str()
                .ok_or_else(|| io::Error::other("seed path is not UTF-8"))?;
            let origin_path = origin
                .to_str()
                .ok_or_else(|| io::Error::other("origin path is not UTF-8"))?;
            git(root.path(), &["clone", "-q", "--bare", seed, origin_path])?;
            let rewrite = root.path().join("gitconfig");
            fs::write(
                &rewrite,
                format!(
                    "[url \"{}\"]\n\tinsteadOf = https://github.example.invalid/acme/app\n",
                    format_args!("file://{}", origin.display())
                ),
            )?;

            Ok(Self {
                clone_url: "https://github.example.invalid/acme/app".to_owned(),
                root,
            })
        }

        fn spec(&self) -> LocalSandboxSpec {
            let gitconfig = self.root.path().join("gitconfig");
            LocalSandboxSpec {
                id: "session-1".to_owned(),
                working_directory: self.root.path().join("work").to_string_lossy().into_owned(),
                timeout_ms: 30_000,
                env: BTreeMap::from([(
                    "GIT_CONFIG_GLOBAL".to_owned(),
                    gitconfig.to_string_lossy().into_owned(),
                )]),
            }
        }

        fn plan(&self, branch: &str, setup: Option<&str>) -> RepoPlan {
            RepoPlan {
                clone_url: self.clone_url.clone(),
                default_branch: "main".to_owned(),
                branch: branch.to_owned(),
                base_branch: "base".to_owned(),
                username: "x-access-token".to_owned(),
                token: "ghs_test".to_owned(),
                setup_command: setup.map(str::to_owned),
            }
        }

        fn hooks(&self, branch: &str, setup: Option<&str>) -> (RepoStartHooks, PathBuf) {
            let spec = self.spec();
            let workdir = PathBuf::from(&spec.working_directory);
            (RepoStartHooks::new(spec, self.plan(branch, setup)), workdir)
        }
    }

    fn start(hooks: &mut RepoStartHooks) -> Result<(), String> {
        fs::create_dir_all(&hooks.spec.working_directory).map_err(|error| error.to_string())?;
        hooks.start()
    }

    fn read_head(dir: &Path) -> Result<String, io::Error> {
        fs::read_to_string(dir.join("readme.txt"))
    }

    #[test]
    fn start_clones_default_branch_then_creates_session_branch_from_base() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, workdir) = fixture.hooks("session/one", None);

        start(&mut hooks).map_err(io::Error::other)?;

        let branch = git(&workdir, &["branch", "--show-current"])?;
        assert_eq!(
            String::from_utf8_lossy(&branch.stdout).trim(),
            "session/one"
        );
        assert_eq!(read_head(&workdir)?, "base\n");
        let base = git(&fixture.root.path().join("origin.git"), &["rev-parse", "refs/heads/base"])?;
        assert_eq!(git(&workdir, &["rev-parse", "HEAD"])?.stdout, base.stdout);
        assert_eq!(git(&workdir, &["rev-list", "--count", "HEAD"])?.stdout, b"2\n");
        git(&workdir, &["commit", "--allow-empty", "-qm", "checkpoint"])?;
        assert_eq!(git(&workdir, &["rev-parse", "HEAD^1"])?.stdout, base.stdout);
        Ok(())
    }

    #[test]
    fn existing_shallow_checkout_fetches_base_history() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, workdir) = fixture.hooks("session/shallow", None);
        let origin = format!("file://{}", fixture.root.path().join("origin.git").display());
        let workdir_arg = workdir.to_str().ok_or_else(|| io::Error::other("workdir path is not UTF-8"))?;
        git(fixture.root.path(), &["clone", "--depth=1", "--branch", "main", &origin, workdir_arg])?;
        git(&workdir, &["remote", "set-url", "origin", &fixture.clone_url])?;

        start(&mut hooks).map_err(io::Error::other)?;

        assert_eq!(git(&workdir, &["rev-list", "--count", "HEAD"])?.stdout, b"2\n");
        Ok(())
    }

    #[test]
    fn restart_keeps_the_checkout_and_uncommitted_work() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, workdir) = fixture.hooks("session/one", None);
        start(&mut hooks).map_err(io::Error::other)?;
        fs::write(workdir.join("draft.txt"), "keep")?;

        start(&mut hooks).map_err(io::Error::other)?;

        assert_eq!(fs::read_to_string(workdir.join("draft.txt"))?, "keep");
        Ok(())
    }

    #[test]
    fn start_runs_the_setup_command_in_the_working_directory() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, workdir) = fixture.hooks("session/one", Some("touch setup-ran"));

        start(&mut hooks).map_err(io::Error::other)?;

        assert!(workdir.join("setup-ran").exists());
        Ok(())
    }

    #[test]
    fn failing_setup_command_fails_the_start() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, _) = fixture.hooks("session/one", Some("exit 3"));

        let error = start(&mut hooks)
            .err()
            .ok_or_else(|| io::Error::other("setup command unexpectedly succeeded"))?;

        assert!(
            error.starts_with("setup command failed (exit 3)"),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn non_https_clone_url_is_refused_before_any_clone() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, workdir) = fixture.hooks("session/one", None);
        hooks.plan.clone_url = format!(
            "file://{}",
            fixture.root.path().join("origin.git").display()
        );

        let error = start(&mut hooks)
            .err()
            .ok_or_else(|| io::Error::other("non-https clone unexpectedly succeeded"))?;

        assert_eq!(error, "Repository clone URL must be https.");
        assert!(!workdir.join(".git").exists());
        Ok(())
    }

    #[test]
    fn restart_with_trailing_slash_clone_url_keeps_uncommitted_work() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, workdir) = fixture.hooks("session/one", None);
        start(&mut hooks).map_err(io::Error::other)?;
        fs::write(workdir.join("draft.txt"), "keep")?;
        hooks.plan.clone_url.push('/');

        start(&mut hooks).map_err(io::Error::other)?;

        assert_eq!(fs::read_to_string(workdir.join("draft.txt"))?, "keep");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn clearing_workdir_removes_symlink_without_removing_its_target() -> TestResult {
        let fixture = Fixture::new()?;
        let workdir = fixture.root.path().join("clear-target");
        fs::create_dir(&workdir)?;
        let target = fixture.root.path().join("external");
        fs::create_dir(&target)?;
        fs::write(target.join("keep.txt"), "keep")?;
        std::os::unix::fs::symlink(&target, workdir.join("linked"))?;

        clear_dir(&workdir).map_err(io::Error::other)?;

        assert!(!workdir.join("linked").exists());
        assert_eq!(fs::read_to_string(target.join("keep.txt"))?, "keep");
        Ok(())
    }

    #[test]
    fn invalid_branch_is_rejected_before_materializing_or_clearing_workdir() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, workdir) = fixture.hooks("bad..branch", None);
        fs::create_dir_all(&workdir)?;
        fs::write(workdir.join("keep.txt"), "keep")?;

        let error = start(&mut hooks)
            .err()
            .ok_or_else(|| io::Error::other("invalid branch unexpectedly succeeded"))?;

        assert!(
            error.starts_with("Refusing to start: invalid branch"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(workdir.join("keep.txt"))?, "keep");
        assert!(!workdir.join(".git").exists());
        Ok(())
    }

    #[test]
    fn option_like_branch_is_rejected_before_materializing() -> TestResult {
        let fixture = Fixture::new()?;
        let (hooks, workdir) = fixture.hooks("--delete", None);

        let error = hooks
            .start()
            .err()
            .ok_or_else(|| io::Error::other("option-like branch unexpectedly succeeded"))?;

        assert!(
            error.starts_with("Refusing to start: invalid branch"),
            "{error}"
        );
        assert!(!workdir.exists());
        Ok(())
    }

    #[test]
    fn invalid_base_branch_is_rejected_before_materializing_or_clearing_workdir() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, workdir) = fixture.hooks("session/one", None);
        hooks.plan.base_branch = "bad..base".to_owned();
        fs::create_dir_all(&workdir)?;
        fs::write(workdir.join("keep.txt"), "keep")?;

        let error = start(&mut hooks)
            .err()
            .ok_or_else(|| io::Error::other("invalid base branch unexpectedly succeeded"))?;

        assert!(
            error.starts_with("Refusing to start: invalid base branch"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(workdir.join("keep.txt"))?, "keep");
        assert!(!workdir.join(".git").exists());
        Ok(())
    }

    #[test]
    fn missing_token_is_refused_with_the_original_message() -> TestResult {
        let fixture = Fixture::new()?;
        let (mut hooks, _) = fixture.hooks("session/one", None);
        hooks.plan.token.clear();

        let error = start(&mut hooks)
            .err()
            .ok_or_else(|| io::Error::other("missing token unexpectedly succeeded"))?;

        assert_eq!(
            error,
            "Repository access did not include usable credentials."
        );
        Ok(())
    }
}
