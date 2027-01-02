use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;

const GIT: &str = "/usr/bin/git";
const MAX_ALTERNATES_BYTES: u64 = 64 * 1024;
const MAX_SHALLOW_BYTES: u64 = 8 * 1024 * 1024;
pub const GIT_TIMEOUT: Duration = Duration::from_secs(10);

pub const GIT_ENVIRONMENT: &[(&str, &str)] = &[
    ("LC_ALL", "C"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_ATTR_NOSYSTEM", "1"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_NO_REPLACE_OBJECTS", "1"),
    ("GIT_ALLOW_PROTOCOL", ""),
];

pub const GIT_GLOBAL_ARGUMENTS: &[&str] = &[
    "--no-pager",
    "--literal-pathspecs",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "core.quotePath=false",
];

#[derive(Clone, Debug)]
pub struct GitCommand {
    pub arguments: Vec<String>,
    pub stdin: Vec<u8>,
    pub stdout_limit: usize,
    pub timeout: Duration,
}

impl GitCommand {
    pub(super) fn new(arguments: &[&str], stdout_limit: usize) -> Self {
        Self {
            arguments: arguments
                .iter()
                .map(|argument| (*argument).to_owned())
                .collect(),
            stdin: Vec::new(),
            stdout_limit,
            timeout: GIT_TIMEOUT,
        }
    }

    pub(super) fn stdin(mut self, stdin: Vec<u8>) -> Self {
        self.stdin = stdin;
        self
    }
}

#[derive(Debug)]
pub struct GitOutput {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stdout_truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("command timed out")]
    TimedOut,
    #[error("command could not be run")]
    Io(#[from] io::Error),
}

#[async_trait]
pub trait GitWorkspace: Send + Sync + 'static {
    async fn git(&self, command: GitCommand) -> Result<GitOutput, GitError>;
}

#[derive(Debug, thiserror::Error)]
pub enum CheckoutError {
    #[error("workspace directory is gone")]
    Gone,
    #[error("workspace is not a readable git checkout")]
    NotCheckout,
    #[error("workspace git data is outside the workspace")]
    Outside,
    #[error(transparent)]
    Git(#[from] GitError),
}

impl From<io::Error> for CheckoutError {
    fn from(error: io::Error) -> Self {
        Self::Git(GitError::Io(error))
    }
}

pub struct LocalCheckout {
    root: PathBuf,
    shadow: TempDir,
    objects: PathBuf,
    index: PathBuf,
}

impl LocalCheckout {
    pub async fn open(root: &Path, trusted: &[PathBuf]) -> Result<Self, CheckoutError> {
        let root = match tokio::fs::canonicalize(root).await {
            Ok(root) => root,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(CheckoutError::Gone);
            }
            Err(error) => return Err(error.into()),
        };
        let paths = checkout_paths(&root).await?;
        if paths.top != root {
            return Err(CheckoutError::NotCheckout);
        }
        let objects = contained(&paths.objects, &root, trusted).await?;
        let index = match contained(&paths.index, &root, trusted).await {
            Err(CheckoutError::Git(GitError::Io(error)))
                if error.kind() == io::ErrorKind::NotFound =>
            {
                paths.index
            }
            resolved => resolved?,
        };
        refuse_links(&objects).await?;
        refuse_links(&objects.join("pack")).await?;
        check_alternates(&objects, trusted).await?;
        let shadow = create_shadow(&root, &paths.shallow).await?;
        Ok(Self {
            root,
            shadow,
            objects,
            index,
        })
    }
}

struct DiscoveredPaths {
    objects: PathBuf,
    index: PathBuf,
    shallow: PathBuf,
    top: PathBuf,
}

async fn checkout_paths(root: &Path) -> Result<DiscoveredPaths, CheckoutError> {
    let paths = discover(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
            "--git-path",
            "index",
            "--git-path",
            "shallow",
            "--show-toplevel",
        ],
    )
    .await?
    .ok_or(CheckoutError::NotCheckout)?;
    let mut paths = paths.lines().map(PathBuf::from);
    let (Some(objects), Some(index), Some(shallow), Some(top), None) = (
        paths.next(),
        paths.next(),
        paths.next(),
        paths.next(),
        paths.next(),
    ) else {
        return Err(CheckoutError::NotCheckout);
    };
    Ok(DiscoveredPaths {
        objects,
        index,
        shallow,
        top,
    })
}

async fn create_shadow(root: &Path, shallow: &Path) -> Result<TempDir, CheckoutError> {
    let head = discover(root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await?;
    let shadow = tokio::task::spawn_blocking(tempfile::tempdir)
        .await
        .map_err(io::Error::other)??;
    let head = match head {
        Some(head) => head,
        None => "ref: refs/heads/unborn\n".to_owned(),
    };
    tokio::fs::write(shadow.path().join("HEAD"), head).await?;
    tokio::fs::create_dir(shadow.path().join("refs")).await?;
    tokio::fs::write(
        shadow.path().join("config"),
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n",
    )
    .await?;
    if let Some(shallow) = read_small(shallow, MAX_SHALLOW_BYTES).await? {
        tokio::fs::write(shadow.path().join("shallow"), shallow).await?;
    }
    Ok(shadow)
}

#[async_trait]
impl GitWorkspace for LocalCheckout {
    async fn git(&self, command: GitCommand) -> Result<GitOutput, GitError> {
        let mut process = git_process(&self.root);
        process
            .env("GIT_DIR", self.shadow.path())
            .env("GIT_WORK_TREE", &self.root)
            .env("GIT_OBJECT_DIRECTORY", &self.objects)
            .env("GIT_INDEX_FILE", &self.index);
        run(process, command).await
    }
}

fn git_process(root: &Path) -> Command {
    let mut process = Command::new(GIT);
    process
        .current_dir(root)
        .env_clear()
        .envs(GIT_ENVIRONMENT.iter().copied())
        .args(GIT_GLOBAL_ARGUMENTS);
    process
}

async fn discover(root: &Path, arguments: &[&str]) -> Result<Option<String>, CheckoutError> {
    let mut process = git_process(root);
    if let Some(parent) = root.parent() {
        process.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let output = run(process, GitCommand::new(arguments, 64 * 1024)).await?;
    if !output.success || output.stdout_truncated {
        return Ok(None);
    }
    match String::from_utf8(output.stdout) {
        Ok(text) => Ok(Some(text)),
        Err(_) => Ok(None),
    }
}

async fn contained(
    path: &Path,
    root: &Path,
    trusted: &[PathBuf],
) -> Result<PathBuf, CheckoutError> {
    let path = tokio::fs::canonicalize(path).await?;
    if path.starts_with(root) || trusted.iter().any(|trusted| path.starts_with(trusted)) {
        Ok(path)
    } else {
        Err(CheckoutError::Outside)
    }
}

async fn refuse_links(directory: &Path) -> Result<(), CheckoutError> {
    let mut entries = match tokio::fs::read_dir(directory).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_type().await?.is_symlink() {
            return Err(CheckoutError::Outside);
        }
    }
    Ok(())
}

async fn check_alternates(objects: &Path, trusted: &[PathBuf]) -> Result<(), CheckoutError> {
    let Some(alternates) =
        read_small(&objects.join("info/alternates"), MAX_ALTERNATES_BYTES).await?
    else {
        return Ok(());
    };
    for line in String::from_utf8_lossy(&alternates).lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let path = tokio::fs::canonicalize(objects.join(line))
            .await
            .map_err(|_| CheckoutError::Outside)?;
        if !trusted.iter().any(|trusted| path.starts_with(trusted)) {
            return Err(CheckoutError::Outside);
        }
    }
    Ok(())
}

async fn read_small(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, CheckoutError> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.is_file() && metadata.len() <= limit => {}
        Ok(_) => return Err(CheckoutError::Outside),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    Ok(Some(tokio::fs::read(path).await?))
}

async fn run(mut process: Command, command: GitCommand) -> Result<GitOutput, GitError> {
    let mut child = process
        .args(&command.arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let pipe = || io::Error::other("git pipe is missing");
    let mut stdin = child.stdin.take().ok_or_else(pipe)?;
    let mut stdout = child.stdout.take().ok_or_else(pipe)?;
    let limit = match u64::try_from(command.stdout_limit) {
        Ok(limit) => limit,
        Err(_) => u64::MAX,
    };
    let exchange = async {
        let write = async {
            match stdin.write_all(&command.stdin).await {
                Err(error) if error.kind() != io::ErrorKind::BrokenPipe => return Err(error),
                _ => {}
            }
            drop(stdin);
            Ok(())
        };
        let read = async {
            let mut output = Vec::new();
            (&mut stdout).take(limit).read_to_end(&mut output).await?;
            let truncated = stdout.read(&mut [0_u8; 1]).await? > 0;
            drop(stdout);
            Ok::<_, io::Error>((output, truncated))
        };
        let (written, read) = tokio::join!(write, read);
        written?;
        let (output, truncated) = read?;
        let status = child.wait().await?;
        Ok::<_, io::Error>(GitOutput {
            success: status.success(),
            stdout: output,
            stdout_truncated: truncated,
        })
    };
    match tokio::time::timeout(command.timeout, exchange).await {
        Ok(output) => Ok(output?),
        Err(_) => Err(GitError::TimedOut),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{GitCommand, run};
    use tokio::process::Command;

    #[tokio::test]
    async fn truncated_failed_output_is_not_reported_as_successful() {
        let mut process = Command::new("/bin/sh");
        process.args(["-c", "printf complete; exit 1"]);
        let mut command = GitCommand::new(&[], 4);
        command.timeout = Duration::from_secs(5);
        let output = run(process, command).await.unwrap();
        assert!(!output.success);
        assert!(output.stdout_truncated);
        assert_eq!(output.stdout, b"comp");
    }
}
