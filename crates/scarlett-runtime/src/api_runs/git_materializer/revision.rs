use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use sqlx::PgPool;
use uuid::Uuid;

use super::super::Scope;
use super::super::versions::{self, WorkflowVersion};
use super::provenance::{PinnedProvenance, WorkflowSourcePin};
use super::resolve::{MirrorSource, TrustedMirror, trusted_mirror};
use super::{MaterializeError, invalid, normalize_sha, validate_ref, validate_sha};

const MAX_REF_OUTPUT: usize = 16 * 1024;
const MAX_TREE_OUTPUT: usize = 16 * 1024 * 1024;
const MAX_TREE_ENTRIES: usize = 100_000;
const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const CLONE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevisionRequest {
    pub repository: String,
    pub branch: String,
    pub tag: Option<String>,
    pub sha: Option<String>,
}

impl RevisionRequest {
    #[must_use]
    pub fn coordinate(&self) -> &str {
        self.selection().name()
    }

    fn selection(&self) -> RevisionSelection<'_> {
        if let Some(sha) = &self.sha {
            RevisionSelection::Commit(sha)
        } else if let Some(tag) = &self.tag {
            RevisionSelection::Tag(tag)
        } else {
            RevisionSelection::Branch(&self.branch)
        }
    }
}

enum RevisionSelection<'a> {
    Commit(&'a str),
    Tag(&'a str),
    Branch(&'a str),
}

impl<'a> RevisionSelection<'a> {
    fn name(&self) -> &'a str {
        match *self {
            Self::Commit(name) | Self::Tag(name) | Self::Branch(name) => name,
        }
    }
}

pub struct GitSource {
    mirror: TrustedMirror,
    root: SourceRoot,
    auth: Option<TokenAuth>,
}

enum SourceRoot {
    Mirror(PathBuf),
    Remote(tempfile::TempDir),
}

struct TokenAuth {
    config_key: String,
    config_value: String,
}

pub struct ResolvedRevision {
    pub source: GitSource,
    pub commit: String,
    pub coordinate: String,
}

impl GitSource {
    pub fn mirror(&self) -> &TrustedMirror {
        &self.mirror
    }

    pub fn open(mirror: TrustedMirror) -> Result<Self, MaterializeError> {
        let mirror_for_source = mirror.clone();
        match mirror_for_source.source()? {
            MirrorSource::Mirror(path) => {
                let mut git_dir = path.join(".git");
                if !git_dir.is_dir() {
                    git_dir.pop();
                }
                Ok(Self { mirror, root: SourceRoot::Mirror(git_dir), auth: None })
            }
            MirrorSource::Remote(url) => {
                let directory = tempfile::tempdir()
                    .map_err(|error| MaterializeError::Mapping(error.to_string()))?;
                let auth = mirror
                    .token_env
                    .as_deref()
                    .map(|name| prepare_token_auth(name, url))
                    .transpose()?;
                let destination = path_string(directory.path())?;
                let output = run_git(
                    None,
                    &[
                        "clone",
                        "--bare",
                        "--filter=blob:none",
                        "--",
                        url,
                        &destination,
                    ],
                    auth.as_ref(),
                    MAX_REF_OUTPUT,
                    CLONE_TIMEOUT,
                )?;
                if !output.status.success() {
                    return Err(git_failure("clone", &output.stderr));
                }
                Ok(Self {
                    mirror,
                    root: SourceRoot::Remote(directory),
                    auth,
                })
            }
        }
    }

    pub fn resolve_revision(&self, revision: &str) -> Result<String, MaterializeError> {
        if is_full_sha(revision) {
            return self.resolve_commit(revision);
        }
        validate_ref("revision", revision)?;
        if let Some(commit) = self.resolve_ref("tags", revision)? {
            return Ok(commit);
        }
        self.resolve_ref("heads", revision)?
            .ok_or_else(|| MaterializeError::RevisionNotFound(revision.to_owned()))
    }

    pub(super) fn resolve_request(
        self,
        request: &RevisionRequest,
    ) -> Result<ResolvedRevision, MaterializeError> {
        let selected = request.selection();
        let name = selected.name();
        let commit = match selected {
            RevisionSelection::Commit(sha) => self.resolve_commit(sha)?,
            RevisionSelection::Tag(tag) => self
                .resolve_ref("tags", tag)?
                .ok_or_else(|| MaterializeError::RevisionNotFound(tag.to_owned()))?,
            RevisionSelection::Branch(branch) => self
                .resolve_ref("heads", branch)?
                .ok_or_else(|| MaterializeError::RevisionNotFound(branch.to_owned()))?,
        };
        Ok(ResolvedRevision {
            source: self,
            commit,
            coordinate: name.to_owned(),
        })
    }

    fn resolve_commit(&self, sha: &str) -> Result<String, MaterializeError> {
        validate_sha(sha)?;
        let object = format!("{sha}^{{commit}}");
        let output = self.git(&["cat-file", "-e", &object], MAX_REF_OUTPUT)?;
        if output.status.success() {
            return Ok(normalize_sha(sha));
        }
        Err(MaterializeError::RevisionNotFound(sha.to_owned()))
    }

    fn resolve_ref(&self, namespace: &str, name: &str) -> Result<Option<String>, MaterializeError> {
        let object = format!("refs/{namespace}/{name}^{{commit}}");
        let output = self.git(&["rev-parse", "--verify", &object], MAX_REF_OUTPUT)?;
        if output.status.success() {
            return parse_sha(&output.stdout).map(Some);
        }
        Ok(None)
    }

    pub fn goal_file(&self, commit: &str, path: &str) -> Result<String, MaterializeError> {
        validate_sha(commit)?;
        validate_relative_path(path)?;
        if path.chars().any(char::is_control) {
            return Err(invalid("goal file", path));
        }
        let object = format!("{commit}:{path}");
        let kind = self.git(&["cat-file", "-t", &object], MAX_REF_OUTPUT)?;
        if !kind.status.success() || kind.stdout.trim_ascii() != b"blob" {
            return Err(MaterializeError::Workflow("goal file is not a readable blob".into()));
        }
        let output = self.git(&["show", "--no-textconv", &object], 64 * 1024)?;
        if !output.status.success() {
            return Err(MaterializeError::Workflow("cannot read pinned goal file".into()));
        }
        String::from_utf8(output.stdout)
            .map_err(|_| MaterializeError::Workflow("goal file must be UTF-8".into()))
    }

    pub fn package(
        &self,
        commit: &str,
        workflow: &str,
    ) -> Result<WorkflowVersion, MaterializeError> {
        validate_sha(commit)?;
        let tree = self.git(
            &["ls-tree", "-r", "-z", "--name-only", commit],
            MAX_TREE_OUTPUT,
        )?;
        if !tree.status.success() {
            return Err(git_failure("ls-tree", &tree.stderr));
        }
        let paths = decode_tree(&tree.stdout)?;
        let entrypoint = select_entrypoint(&paths, workflow)?;
        let object = format!("{commit}:{entrypoint}");
        let source = self.git(&["show", &object], versions::MAX_FILE_BYTES)?;
        if !source.status.success() {
            return Err(MaterializeError::Workflow(format!(
                "workflow entrypoint `{entrypoint}` is not readable at commit `{commit}`"
            )));
        }
        let source = String::from_utf8(source.stdout).map_err(|_| {
            MaterializeError::Workflow(format!(
                "workflow entrypoint `{entrypoint}` is not UTF-8 YAML"
            ))
        })?;
        let mut files = BTreeMap::new();
        versions::prompt_files::freeze(&entrypoint, source.clone(), |path| {
            if !paths.iter().any(|candidate| candidate == path) {
                return Ok(None);
            }
            let object = format!("{commit}:{path}");
            let output = self.git(&["show", "--no-textconv", &object], versions::MAX_FILE_BYTES)
                .map_err(|_| versions::VersionError::Invalid("cannot read pinned prompt file".into()))?;
            if !output.status.success() {
                return Err(versions::VersionError::Invalid("cannot read pinned prompt file".into()));
            }
            let text = String::from_utf8(output.stdout)
                .map_err(|_| versions::VersionError::Invalid("prompt file must be UTF-8".into()))?;
            files.insert(path.to_owned(), text.clone());
            Ok(Some(text))
        })?;
        files.insert(entrypoint.clone(), source);
        let version = WorkflowVersion {
            entrypoint,
            files,
            workflow_dependencies: BTreeMap::new(),
        };
        version.validate()?;
        Ok(version)
    }

    fn git(&self, args: &[&str], limit: usize) -> Result<GitOutput, MaterializeError> {
        let root = match &self.root {
            SourceRoot::Mirror(path) => path.as_path(),
            SourceRoot::Remote(directory) => directory.path(),
        };
        run_git(Some(root), args, self.auth.as_ref(), limit, GIT_TIMEOUT)
    }
}

pub async fn resolve_revision_at(
    pool: &PgPool,
    scope: &Scope,
    request: &RevisionRequest,
) -> Result<ResolvedRevision, MaterializeError> {
    validate_ref("base branch", &request.branch)?;
    if let Some(tag) = &request.tag {
        validate_ref("tag", tag)?;
    }
    if let Some(sha) = &request.sha {
        validate_sha(sha)?;
    }
    let mirror = trusted_mirror(pool, scope, &request.repository).await?;
    GitSource::open(mirror)?.resolve_request(request)
}

pub fn pinned_provenance(
    run_id: Uuid,
    target: &ResolvedRevision,
    target_request: &RevisionRequest,
    workflow: Option<(&ResolvedRevision, &RevisionRequest)>,
) -> Result<PinnedProvenance, MaterializeError> {
    let workflow_source = workflow.map(|(resolved, request)| WorkflowSourcePin {
        repository: resolved.source.mirror().canonical_url().to_owned(),
        base_branch: request.branch.clone(),
        resolved_sha: resolved.commit.clone(),
    });
    PinnedProvenance::new(
        run_id,
        target.source.mirror().canonical_url().to_owned(),
        target_request.branch.clone(),
        target.commit.clone(),
        workflow_source,
    )
}

fn prepare_token_auth(name: &str, url: &str) -> Result<TokenAuth, MaterializeError> {
    let token = std::env::var(name).map_err(|_| MaterializeError::CredentialsUnavailable)?;
    token_auth(&token, url)
}

fn token_auth(token: &str, url: &str) -> Result<TokenAuth, MaterializeError> {
    use base64::Engine;
    let token = token.trim();
    if token.is_empty() || token.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(MaterializeError::CredentialsUnavailable);
    }
    let credential = base64::engine::general_purpose::STANDARD.encode(format!("git:{token}"));
    Ok(TokenAuth {
        config_key: format!("http.{url}.extraHeader"),
        config_value: format!("Authorization: Basic {credential}"),
    })
}

fn redact_secret(output: &mut Vec<u8>, secret: &str) {
    let needle = secret.as_bytes();
    if needle.is_empty() || output.len() < needle.len() {
        return;
    }
    let mut index = 0;
    while index + needle.len() <= output.len() {
        if output[index..index + needle.len()] == *needle {
            output.splice(index..index + needle.len(), b"[redacted]".iter().copied());
            index += b"[redacted]".len();
        } else {
            index += 1;
        }
    }
}

struct GitOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn run_git(
    root: Option<&Path>,
    args: &[&str],
    auth: Option<&TokenAuth>,
    limit: usize,
    timeout: Duration,
) -> Result<GitOutput, MaterializeError> {
    let mut command = Command::new("git");
    if let Some(root) = root {
        command.arg("--git-dir").arg(root);
    }
    command.args(args);
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", "/nonexistent")
        .env("XDG_CONFIG_HOME", "/nonexistent")
        .env_remove("GIT_DIR")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("SCARLETT_GIT_TOKEN_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(auth) = auth {
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", &auth.config_key)
            .env("GIT_CONFIG_VALUE_0", &auth.config_value);
    }
    let mut child = command
        .spawn()
        .map_err(|error| super::checkout::io_error("git start", error))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| MaterializeError::Git("git stdout was not captured".to_owned()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| MaterializeError::Git("git stderr was not captured".to_owned()))?;
    let out_reader = std::thread::spawn(move || read_bounded(stdout, limit));
    let err_reader = std::thread::spawn(move || read_bounded(stderr, limit));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() <= timeout => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(MaterializeError::Git("git command timed out".to_owned()));
            }
            Err(error) => {
                let _ = child.kill();
                return Err(super::checkout::io_error("git wait", error));
            }
        }
    };
    let stdout = join_reader(out_reader)?;
    let mut stderr = join_reader(err_reader)?;
    if let Some(auth) = auth {
        redact_secret(&mut stderr, &auth.config_value);
    }
    if stdout.len() > limit || stderr.len() > limit {
        return Err(MaterializeError::Git(
            "git output exceeded its limit".to_owned(),
        ));
    }
    Ok(GitOutput {
        status,
        stdout,
        stderr,
    })
}

fn join_reader(
    reader: std::thread::JoinHandle<std::io::Result<Vec<u8>>>,
) -> Result<Vec<u8>, MaterializeError> {
    reader
        .join()
        .map_err(|_| MaterializeError::Git("git output reader failed".to_owned()))?
        .map_err(|error| super::checkout::io_error("git output read", error))
}

fn read_bounded<R: Read>(mut reader: R, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let remaining = limit.saturating_add(1).saturating_sub(kept.len());
        let take = count.min(remaining);
        kept.extend_from_slice(&buffer[..take]);
    }
    Ok(kept)
}

fn decode_tree(bytes: &[u8]) -> Result<Vec<String>, MaterializeError> {
    let mut paths = Vec::new();
    for path in bytes
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        if paths.len() >= MAX_TREE_ENTRIES {
            return Err(MaterializeError::Workflow(
                "repository tree exceeds the entry limit".to_owned(),
            ));
        }
        let path = std::str::from_utf8(path)
            .map_err(|_| invalid("workflow path", ""))?
            .to_owned();
        validate_relative_path(&path)?;
        paths.push(path);
    }
    Ok(paths)
}

fn select_entrypoint(paths: &[String], workflow: &str) -> Result<String, MaterializeError> {
    validate_relative_path(workflow)?;
    let direct = workflow.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("yaml") || extension.eq_ignore_ascii_case("yml")
    });
    if direct {
        if paths.iter().any(|path| path == workflow) {
            return Ok(workflow.to_owned());
        }
        return Err(entrypoint_not_found(workflow));
    }
    for candidate in [
        format!(".run_api/workflows/{workflow}/workflow.yaml"),
        format!(".run_api/workflows/{workflow}.yaml"),
        format!("{workflow}.yaml"),
    ] {
        if paths.iter().any(|path| path == &candidate) {
            return Ok(candidate);
        }
    }
    Err(entrypoint_not_found(workflow))
}

fn entrypoint_not_found(workflow: &str) -> MaterializeError {
    MaterializeError::Workflow(format!(
        "workflow `{workflow}` entrypoint was not found in the repository"
    ))
}

fn parse_sha(bytes: &[u8]) -> Result<String, MaterializeError> {
    let value = std::str::from_utf8(bytes)
        .map_err(|_| invalid("commit", ""))?
        .trim();
    validate_sha(value)?;
    Ok(normalize_sha(value))
}

fn is_full_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_relative_path(path: &str) -> Result<(), MaterializeError> {
    let valid = !path.is_empty()
        && path.len() <= versions::MAX_PATH_BYTES
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if valid {
        Ok(())
    } else {
        Err(invalid("workflow path", path))
    }
}

fn path_string(path: &Path) -> Result<String, MaterializeError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("path", ""))
}

fn git_failure(operation: &str, stderr: &[u8]) -> MaterializeError {
    let message = String::from_utf8_lossy(stderr);
    let sanitized = message
        .lines()
        .filter(|line| !line.contains("token") && !line.contains("http") && !line.contains('@'))
        .take(4)
        .collect::<Vec<_>>()
        .join(" ");
    MaterializeError::Git(format!("git {operation} failed: {sanitized}"))
}

#[cfg(test)]
mod tests {
    use base64::Engine;

    use super::*;

    #[test]
    fn goal_file_reads_only_the_pinned_blob_and_rejects_unsafe_paths() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let git = |args: &[&str]| -> Result<Vec<u8>, MaterializeError> {
            let directory = path_string(root.path())?;
            let args: Vec<&str> = ["-C", directory.as_str()].into_iter().chain(args.iter().copied()).collect();
            let output = run_git(None, &args, None, MAX_REF_OUTPUT, GIT_TIMEOUT)?;
            if !output.status.success() {
                return Err(git_failure("fixture", &output.stderr));
            }
            Ok(output.stdout)
        };
        git(&["init", "-q"])?;
        let commit = |text: &str| -> Result<String, Box<dyn std::error::Error>> {
            std::fs::write(root.path().join("goal.txt"), text)?;
            git(&["add", "goal.txt"])?;
            git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "goal"])?;
            Ok(parse_sha(&git(&["rev-parse", "HEAD"])?)?)
        };
        let first = commit("original")?;
        let latest = commit("updated")?;
        let mirror = TrustedMirror::new(
            super::super::AuthorizedRepository {
                link_id: "fixture".into(), slug: "team/repo".into(), clone_url: None,
                default_branch: "main".into(),
            },
            Some(root.path().to_owned()), None, None, "https://example.org/team/repo.git".into(),
        )?;
        let source = GitSource::open(mirror)?;
        assert_eq!(source.goal_file(&first, "goal.txt")?, "original");
        assert_eq!(source.goal_file(&latest, "goal.txt")?, "updated");
        assert!(source.goal_file("HEAD", "goal.txt").is_err());
        assert!(source.goal_file(&first, "../goal.txt").is_err());
        assert!(source.goal_file(&first, "/goal.txt").is_err());
        let oversized = commit(&"x".repeat(65537))?;
        assert!(source.goal_file(&oversized, "goal.txt").is_err());
        Ok(())
    }

    fn paths(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn entrypoint_selection_prefers_run_api_layout() {
        let tree = paths(&[
            "release.yaml",
            ".run_api/workflows/release.yaml",
            ".run_api/workflows/release/workflow.yaml",
        ]);
        assert_eq!(
            select_entrypoint(&tree, "release").unwrap(),
            ".run_api/workflows/release/workflow.yaml"
        );
        assert_eq!(select_entrypoint(&tree, "release.yaml").unwrap(), "release.yaml");
    }

    #[test]
    fn entrypoint_selection_rejects_missing_and_unsafe_paths() {
        let tree = paths(&["other.yaml"]);
        assert!(select_entrypoint(&tree, "release").is_err());
        assert!(select_entrypoint(&tree, "../release.yaml").is_err());
        assert!(select_entrypoint(&tree, "/release.yaml").is_err());
        assert!(select_entrypoint(&tree, "release.yml").is_err());
    }

    #[test]
    fn token_auth_builds_url_scoped_header_without_script_or_argv() {
        let auth = token_auth("secret-token", "https://example.invalid/acme/project.git")
            .unwrap_or_else(|error| panic!("credential: {error}"));
        assert_eq!(
            auth.config_key,
            "http.https://example.invalid/acme/project.git.extraHeader"
        );
        assert_eq!(
            auth.config_value,
            format!(
                "Authorization: Basic {}",
                base64::engine::general_purpose::STANDARD.encode("git:secret-token")
            )
        );
        assert!(!auth.config_value.contains("secret-token"));
        assert!(token_auth("", "https://example.invalid/acme/project.git").is_err());
        assert!(token_auth("bad\ntoken", "https://example.invalid/acme/project.git").is_err());
    }

    #[test]
    fn redact_secret_replaces_authorization_header() {
        let auth = token_auth("secret-token", "https://example.invalid/acme/project.git")
            .unwrap_or_else(|error| panic!("credential: {error}"));
        let mut stderr = format!("fatal: {}\n", auth.config_value).into_bytes();
        redact_secret(&mut stderr, &auth.config_value);
        let text = String::from_utf8(stderr).unwrap_or_else(|error| panic!("stderr: {error}"));
        assert!(!text.contains("Z2l0OnNlY3JldC10b2tlbg=="));
        assert!(text.contains("[redacted]"));
    }

    #[test]
    fn revision_coordinate_prefers_sha_then_tag_then_branch() {
        let request = RevisionRequest {
            repository: "acme/project".to_owned(),
            branch: "main".to_owned(),
            tag: Some("v1".to_owned()),
            sha: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        };
        assert_eq!(
            request.coordinate(),
            request.sha.as_deref().unwrap_or_default()
        );
        let request = RevisionRequest {
            sha: None,
            ..request
        };
        assert_eq!(request.coordinate(), "v1");
        let request = RevisionRequest {
            tag: None,
            ..request
        };
        assert_eq!(request.coordinate(), "main");
    }
}
