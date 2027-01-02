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
        self.sha
            .as_deref()
            .or(self.tag.as_deref())
            .unwrap_or(&self.branch)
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
    _directory: tempfile::TempDir,
    askpass: PathBuf,
    token_file: PathBuf,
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
        match mirror.source()? {
            MirrorSource::Mirror(path) => Ok(Self {
                mirror,
                root: SourceRoot::Mirror(path.to_path_buf()),
                auth: None,
            }),
            MirrorSource::Remote(url) => {
                let directory = tempfile::tempdir()
                    .map_err(|error| MaterializeError::Mapping(error.to_string()))?;
                let auth = mirror
                    .token_env
                    .as_deref()
                    .map(prepare_token_auth)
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
            validate_sha(revision)?;
            let object = format!("{revision}^{{commit}}");
            let output = self.git(&["cat-file", "-e", &object], MAX_REF_OUTPUT)?;
            if output.status.success() {
                return Ok(normalize_sha(revision));
            }
            return Err(MaterializeError::RevisionNotFound(revision.to_owned()));
        }
        validate_ref("revision", revision)?;
        for reference in [
            format!("refs/heads/{revision}"),
            format!("refs/tags/{revision}"),
        ] {
            let object = format!("{reference}^{{commit}}");
            let output = self.git(&["rev-parse", "--verify", &object], MAX_REF_OUTPUT)?;
            if output.status.success() {
                return parse_sha(&output.stdout);
            }
        }
        Err(MaterializeError::RevisionNotFound(revision.to_owned()))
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
        files.insert(entrypoint.clone(), source);
        Ok(WorkflowVersion {
            entrypoint,
            files,
            workflow_dependencies: BTreeMap::new(),
        })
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
    let coordinate = request.coordinate().to_owned();
    let source = GitSource::open(mirror)?;
    let commit = source.resolve_revision(&coordinate)?;
    Ok(ResolvedRevision {
        source,
        commit,
        coordinate,
    })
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

fn prepare_token_auth(name: &str) -> Result<TokenAuth, MaterializeError> {
    let token = std::env::var(name).map_err(|_| MaterializeError::CredentialsUnavailable)?;
    if token.is_empty() {
        return Err(MaterializeError::CredentialsUnavailable);
    }
    let directory =
        tempfile::tempdir().map_err(|error| MaterializeError::Mapping(error.to_string()))?;
    let token_file = directory.path().join("token");
    let askpass = directory.path().join("askpass.sh");
    write_private(&token_file, token.as_bytes())?;
    write_private(
        &askpass,
        b"#!/bin/sh\ncase \"$1\" in\n  *sername*) printf '%s\\n' git ;;\n  *) cat \"$SCARLETT_GIT_TOKEN_FILE\" ;;\nesac\n",
    )?;
    Ok(TokenAuth {
        _directory: directory,
        askpass,
        token_file,
    })
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), MaterializeError> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut file = options
        .open(path)
        .map_err(|error| MaterializeError::Mapping(error.to_string()))?;
    std::io::Write::write_all(&mut file, bytes)
        .map_err(|error| MaterializeError::Mapping(error.to_string()))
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
        command.arg("-C").arg(root);
    }
    command.args(args);
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", "/nonexistent")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .env_remove("GIT_CONFIG_GLOBAL")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(auth) = auth {
        command
            .env("GIT_ASKPASS", &auth.askpass)
            .env("SCARLETT_GIT_TOKEN_FILE", &auth.token_file);
    }
    let mut child = command
        .spawn()
        .map_err(|error| MaterializeError::Git(error.to_string()))?;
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
                return Err(MaterializeError::Git(error.to_string()));
            }
        }
    };
    let stdout = join_reader(out_reader)?;
    let stderr = join_reader(err_reader)?;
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
        .map_err(|error| MaterializeError::Git(error.to_string()))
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
        format!(".fabro/workflows/{workflow}/workflow.yaml"),
        format!(".fabro/workflows/{workflow}.yaml"),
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
    use super::*;

    fn paths(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn entrypoint_selection_prefers_fabro_layout() {
        let tree = paths(&[
            "release.yaml",
            ".fabro/workflows/release.yaml",
            ".fabro/workflows/release/workflow.yaml",
        ]);
        assert_eq!(
            select_entrypoint(&tree, "release").as_deref(),
            Ok(".fabro/workflows/release/workflow.yaml")
        );
        assert_eq!(
            select_entrypoint(&tree, "release.yaml").as_deref(),
            Ok("release.yaml")
        );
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
