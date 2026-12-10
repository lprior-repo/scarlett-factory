//! The session setup the original runs on sandbox start (`createSessionSetupHook` →
//! `runSessionSetup`): materialize the repository's default branch into the working directory,
//! check out the session branch (created from the base branch when absent), then run the
//! environment's setup command. Git runs through the sandbox's own command path with the
//! original's per-request `http.<scope>.extraHeader` credentials.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use base64::Engine as _;
use factory_live_sessions::sandbox_lifecycle::{Hooks, Outcome, Status};
use mastra_sandbox::local_command::{self, CommandOptions, CommandResult};
use mastra_sandbox::local_sandbox::LocalSandboxSpec;

/// Repository access and branch plan of one session, as `runSessionSetup` reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoPlan {
    /// The https clone URL; `insteadOf` rewrites are applied by git, the header is scoped to this URL.
    pub clone_url: String,
    pub default_branch: String,
    pub branch: String,
    pub base_branch: String,
    pub username: String,
    pub token: String,
    /// Environment setup command, run in the working directory after checkout.
    pub setup_command: Option<String>,
}

/// Host hooks of a session workspace that materialize its repository on start.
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

    /// `gitAuthenticationEnvironment`: the Basic header scoped to the clone URL and its `.git`
    /// alternate, with terminal prompts disabled.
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

    /// `materializeRepoImpl`: a checkout of the same remote is kept; anything else is cleared and
    /// cloned shallow at the default branch.
    fn materialize(&self) -> Result<(), String> {
        self.git_ok(&["--version"], None, "git --version")
            .map_err(|detail| format!("git is not installed in the sandbox: {detail}"))?;
        let workdir = Path::new(&self.spec.working_directory);
        if workdir.join(".git").exists() {
            let remote = self.git(&["config", "--get", "remote.origin.url"], None)?;
            if remote.success && remote.stdout.trim() == self.plan.clone_url {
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
                "--depth=1",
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

    /// The session branch: keep it when checked out, check out an existing local branch, or
    /// create it from the fresh base branch.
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
        self.git_ok(
            &["fetch", "origin", &self.plan.base_branch],
            Some(&auth),
            "fetch base branch",
        )?;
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
        let result = local_command::execute(
            self.host_path.as_deref(),
            &self.spec,
            command,
            &[],
            CommandOptions::default(),
        )
        .map_err(|error| error.to_string())?;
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
}

impl Hooks for RepoStartHooks {
    fn on_start(&mut self, _status: Status, _outcome: Outcome) -> Result<(), String> {
        self.materialize()?;
        self.checkout_branch()?;
        self.setup()
    }

    fn on_stop(&mut self, _status: Status) -> Result<(), String> {
        Ok(())
    }

    fn on_destroy(&mut self, _status: Status) -> Result<(), String> {
        Ok(())
    }
}

/// The `https://host/path` scope of a clone URL. Only https remotes without query or fragment
/// take credentials, as `normalizedRemoteUrl` requires.
fn https_scope(clone_url: &str) -> Result<String, String> {
    let rest = clone_url
        .strip_prefix("https://")
        .ok_or_else(|| "Repository clone URL must be https.".to_owned())?;
    if rest.is_empty() || rest.contains(['?', '#']) || rest.starts_with('/') {
        return Err("Repository clone URL must be https.".to_owned());
    }
    Ok(format!("https://{}", rest.trim_end_matches('/')))
}

/// `clearWorkdir`: remove every entry of the working directory, keeping the directory itself.
fn clear_dir(dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|error| error.to_string())?;
    for entry in entries {
        let path = entry.map_err(|error| error.to_string())?.path();
        let removed = if path.is_dir() {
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
    use std::path::PathBuf;
    use std::process::Command;

    use super::*;

    /// A bare origin with `main` and `base` branches plus a session-less workspace spec. The
    /// https clone URL is rewritten to the bare repo through a per-sandbox `GIT_CONFIG_GLOBAL`,
    /// so the credential scope is still the https URL.
    struct Fixture {
        root: tempfile::TempDir,
        clone_url: String,
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().expect("tempdir");
            let origin = root.path().join("origin.git");
            let seed = root.path().join("seed");
            fs::create_dir_all(&seed).expect("seed");
            git(&seed, &["init", "-q", "-b", "main"]);
            fs::write(seed.join("readme.txt"), "main\n").expect("write");
            git(&seed, &["add", "."]);
            git(&seed, &["commit", "-q", "-m", "main"]);
            git(&seed, &["checkout", "-q", "-b", "base"]);
            fs::write(seed.join("readme.txt"), "base\n").expect("write");
            git(&seed, &["commit", "-qam", "base"]);
            git(&seed, &["checkout", "-q", "main"]);
            git(
                root.path(),
                &[
                    "clone",
                    "-q",
                    "--bare",
                    seed.to_str().expect("utf8"),
                    origin.to_str().expect("utf8"),
                ],
            );
            let rewrite = root.path().join("gitconfig");
            fs::write(
                &rewrite,
                format!(
                    "[url \"{}\"]\n\tinsteadOf = https://github.example.invalid/acme/app\n",
                    origin.display()
                ),
            )
            .expect("gitconfig");

            Self {
                clone_url: "https://github.example.invalid/acme/app".to_owned(),
                root,
            }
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
    }

    fn start(hooks: &mut RepoStartHooks) -> Result<(), String> {
        fs::create_dir_all(&hooks.spec.working_directory).map_err(|error| error.to_string())?;
        hooks.on_start(Status::Running, Outcome::Created)
    }

    fn read_head(dir: &Path) -> String {
        fs::read_to_string(dir.join("readme.txt")).expect("readme")
    }

    #[test]
    fn start_clones_default_branch_then_creates_session_branch_from_base() {
        let fixture = Fixture::new();
        let spec = fixture.spec();
        let workdir = PathBuf::from(&spec.working_directory);
        let mut hooks = RepoStartHooks::new(spec, fixture.plan("session/one", None));

        start(&mut hooks).expect("start");

        let branch = Command::new("git")
            .args(["branch", "--show-current"])
            .current_dir(&workdir)
            .output()
            .expect("branch");
        assert_eq!(
            String::from_utf8_lossy(&branch.stdout).trim(),
            "session/one"
        );
        assert_eq!(read_head(&workdir), "base\n");
    }

    #[test]
    fn restart_keeps_the_checkout_and_uncommitted_work() {
        let fixture = Fixture::new();
        let spec = fixture.spec();
        let workdir = PathBuf::from(&spec.working_directory);
        let mut hooks = RepoStartHooks::new(spec, fixture.plan("session/one", None));
        start(&mut hooks).expect("first start");
        fs::write(workdir.join("draft.txt"), "keep").expect("write");

        start(&mut hooks).expect("second start");

        assert_eq!(
            fs::read_to_string(workdir.join("draft.txt")).expect("draft"),
            "keep"
        );
    }

    #[test]
    fn start_runs_the_setup_command_in_the_working_directory() {
        let fixture = Fixture::new();
        let spec = fixture.spec();
        let workdir = PathBuf::from(&spec.working_directory);
        let mut hooks =
            RepoStartHooks::new(spec, fixture.plan("session/one", Some("touch setup-ran")));

        start(&mut hooks).expect("start");

        assert!(workdir.join("setup-ran").exists());
    }

    #[test]
    fn failing_setup_command_fails_the_start() {
        let fixture = Fixture::new();
        let spec = fixture.spec();
        let mut hooks = RepoStartHooks::new(spec, fixture.plan("session/one", Some("exit 3")));

        let error = start(&mut hooks).expect_err("setup failure");

        assert!(
            error.starts_with("setup command failed (exit 3)"),
            "{error}"
        );
    }

    #[test]
    fn non_https_clone_url_is_refused_before_any_clone() {
        let fixture = Fixture::new();
        let spec = fixture.spec();
        let workdir = PathBuf::from(&spec.working_directory);
        let mut plan = fixture.plan("session/one", None);
        plan.clone_url = format!(
            "file://{}",
            fixture.root.path().join("origin.git").display()
        );
        let mut hooks = RepoStartHooks::new(spec, plan);

        let error = start(&mut hooks).expect_err("non-https");

        assert_eq!(error, "Repository clone URL must be https.");
        assert!(!workdir.join(".git").exists());
    }

    #[test]
    fn missing_token_is_refused_with_the_original_message() {
        let fixture = Fixture::new();
        let spec = fixture.spec();
        let mut plan = fixture.plan("session/one", None);
        plan.token.clear();
        let mut hooks = RepoStartHooks::new(spec, plan);

        let error = start(&mut hooks).expect_err("no token");

        assert_eq!(
            error,
            "Repository access did not include usable credentials."
        );
    }
}
