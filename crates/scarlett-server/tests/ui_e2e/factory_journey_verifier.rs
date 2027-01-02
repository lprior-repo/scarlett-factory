use std::{fs, os::unix::fs::PermissionsExt, path::{Path, PathBuf}, process::Stdio};

use anyhow::{Context as _, ensure};
use serde_json::json;
use tokio::process::{Child, Command};

use super::factory_journey_github::{Github, TOKEN, git};

pub(super) const BRANCH: &str = "scarlett/browser-journey";
pub(super) const PACKAGE: &str = "journey_fixture";
const TEST: &str = "prometheus_counter_uses_total_suffix";
const CARGO: &str = env!("CARGO");

pub(super) struct Verifier(tempfile::TempDir);

impl Verifier {
    pub async fn setup(github: &Github) -> anyhow::Result<Self> {
        let verifier = Self(tempfile::tempdir()?);
        for name in ["requests", "receipts", "scratch", "artifacts", "worktree", "sandbox", "keys"] {
            fs::create_dir(verifier.file(name))?;
            fs::set_permissions(verifier.file(name), fs::Permissions::from_mode(0o700))?;
        }
        fs::write(verifier.file("repositories.json"), "[]")?;
        seed_repository(verifier.0.path(), github)?;
        let status = Command::new(env!("CARGO_BIN_EXE_dev"))
            .args(["verify", "keygen", "--private-key"]).arg(verifier.file("keys/verifier.pk8"))
            .arg("--public-key").arg(verifier.file("keys/verifier.pub"))
            .kill_on_drop(true).status().await?;
        ensure!(status.success(), "could not create fixture verifier keys");
        Ok(verifier)
    }

    pub fn server_env(&self, github: &Github) -> anyhow::Result<Vec<(String, String)>> {
        let mut env: Vec<(String, String)> = [
            ("SCARLETT_LAB_MODE", "yes"), ("SCARLETT_AUTH_ALLOW_SIGN_UP", "true"),
            ("SCARLETT_GITHUB_API_BASE", github.base()), ("SCARLETT_GITHUB_GIT_BASE", github.base()),
            ("GITHUB_ACCESS_TOKEN", TOKEN), ("SCARLETT_GIT_JOURNEY_TOKEN", TOKEN),
            ("SCARLETT_TURN_PROVIDER_KEY", "journey-metered"),
            ("SCARLETT_VERIFICATION_WAIT_SECONDS", "25"),
        ].into_iter().map(|(key, value)| (key.into(), value.into())).collect();
        env.extend([
            ("SCARLETT_LOCAL_REPOSITORY_MAP", "repositories.json"),
            ("SCARLETT_VERIFICATION_REQUESTS", "requests"),
            ("SCARLETT_VERIFIED_RECEIPTS", "receipts"),
            ("SCARLETT_ARTIFACT_STORE", "artifacts"),
            ("SCARLETT_VERIFIER_PUBLIC_KEY", "keys/verifier.pub"),
            ("SCARLETT_SANDBOX_WORKTREE", "worktree"),
            ("SCARLETT_SANDBOX_TEMP", "sandbox"),
        ].into_iter().map(|(key, path)| (key.into(), self.file(path).display().to_string())));
        let compiler = std::process::Command::new(Path::new(CARGO).with_file_name("rustc")).arg("-Vv").output()?;
        ensure!(compiler.status.success(), "read verifier toolchain");
        env.push(("SCARLETT_VERIFIED_TOOLCHAIN".to_owned(), String::from_utf8(compiler.stdout)?.trim().to_owned()));
        Ok(env)
    }

    pub async fn serve(&self, github: &Github, org: &str, project: &str, repository: &str) -> anyhow::Result<Child> {
        let mirror = self.file("mirror.git");
        let rustc = Path::new(CARGO).with_file_name("rustc");
        let version = Command::new(&rustc).arg("-Vv").output().await.context("find the Rust toolchain for the verifier")?;
        ensure!(version.status.success(), "the fixture requires rustc alongside cargo");
        let toolchain = json!({"cargo": CARGO, "rustc": rustc, "version": String::from_utf8(version.stdout)?.trim()});
        let remote = github.remote();
        fs::write(self.file("repositories.new"), json!([{
            "org_id":org,"factory_project_id":project,"project_repository_id":repository,
            "mirror_path":mirror,"remote_url":remote,"publish_branch":BRANCH,"revision":"refs/heads/main",
            "token_env":"SCARLETT_GIT_JOURNEY_TOKEN","toolchain":toolchain
        }]).to_string())?;
        fs::rename(self.file("repositories.new"), self.file("repositories.json"))?;
        fs::write(self.file("policy.json"), json!({"repositories":[{
            "org_id":org,"factory_project_id":project,"project_repository_id":repository,
            "repository":remote,"mirror_path":mirror,"trusted_ref":"refs/heads/main",
            "packages":[{"name":PACKAGE,"required_tests":[TEST]}]
        }]}).to_string())?;
        fs::set_permissions(self.file("policy.json"), fs::Permissions::from_mode(0o600))?;
        Ok(Command::new(env!("CARGO_BIN_EXE_dev")).args(["verify", "serve"])
            .env_clear().env("PATH", "/usr/bin:/bin").env("HOME", self.0.path())
            .env("SCARLETT_CARGO", CARGO).env("SCARLETT_RUSTC", &rustc)
            .env("SCARLETT_VERIFICATION_REQUESTS", self.file("requests"))
            .env("SCARLETT_VERIFIED_RECEIPTS", self.file("receipts"))
            .env("SCARLETT_ARTIFACT_STORE", self.file("artifacts"))
            .env("SCARLETT_VERIFIER_POLICY", self.file("policy.json"))
            .env("SCARLETT_VERIFIER_SCRATCH", self.file("scratch"))
            .env("SCARLETT_VERIFIER_SIGNING_KEY", self.file("keys/verifier.pk8"))
            .stdin(Stdio::null()).kill_on_drop(true).spawn()?)
    }

    fn file(&self, name: &str) -> PathBuf { self.0.path().join(name) }
}

fn seed_repository(root: &Path, github: &Github) -> anyhow::Result<()> {
    let seed = root.join("seed");
    for dir in ["src", "tests"] { fs::create_dir_all(seed.join(dir))?; }
    fs::create_dir_all(seed.join(".cargo"))?;
    let linker = fs::canonicalize("/usr/bin/cc")?;
    fs::write(seed.join(".cargo/config.toml"), format!("[net]\noffline = true\n[build]\nrustflags = [\"-Clinker={}\", \"-Clinker-flavor=gcc\"]\n", linker.display()))?;
    fs::write(seed.join("Cargo.toml"), format!("[package]\nname = \"{PACKAGE}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"))?;
    fs::write(seed.join("Cargo.lock"), format!("version = 4\n\n[[package]]\nname = \"{PACKAGE}\"\nversion = \"0.1.0\"\n"))?;
    fs::write(seed.join("src/lib.rs"), "pub fn metric() -> &'static str {\n    \"requests\"\n}\n")?;
    fs::write(seed.join("tests/metrics.rs"), format!(
        "#[test]\nfn {TEST}() {{\n    assert_eq!({PACKAGE}::metric(), \"requests_total\");\n}}\n"
    ))?;
    fs::write(seed.join(".scarlett-verification-policy.json"), json!({
        "policy":"scarlett-cargo-v1","package":PACKAGE,"required_tests":[TEST]
    }).to_string())?;
    git(&seed, &["init", "-q", "-b", "main"])?;
    git(&seed, &["add", "."])?;
    git(&seed, &["-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "Trusted baseline"])?;
    git(&seed, &["push", "--quiet", github.bare().to_str().context("invalid bare repository path")?, "main"])?;
    git(root, &["clone", "--quiet", "--bare", "seed", "mirror.git"])?;
    Ok(())
}
