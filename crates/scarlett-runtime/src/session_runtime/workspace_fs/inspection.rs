use std::os::fd::AsRawFd;
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::{Checkout, FsError};

pub enum Query<'a> {
    Files,
    Ignored(&'a [u8]),
    SearchIgnored(&'a [u8]),
    Head,
    Base(&'a str),
    Status,
    Changed(&'a str),
    Stats(&'a str),
    Patches(&'a str),
    SearchHistory(&'a [String]),
    SearchDiff(&'a [String]),
}

pub struct Output {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub truncated: bool,
}

pub struct Inspection<'a> {
    checkout: &'a Checkout,
    started: Instant,
}

impl Checkout {
    pub fn inspection(&self) -> Inspection<'_> {
        Inspection {
            checkout: self,
            started: Instant::now(),
        }
    }
}

impl Inspection<'_> {
    pub fn run(&self, query: Query<'_>, limit: usize) -> Result<Output, FsError> {
        if limit > 8 * 1024 * 1024 + 1 || !self.checkout.is_current() {
            return Err(FsError::Changed);
        }
        let mut command = Command::new("/usr/bin/git");
        command
            .current_dir(format!("/proc/self/fd/{}", self.checkout.root.as_raw_fd()))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/nonexistent")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_LAZY_FETCH", "1")
            .args([
                "--no-pager",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "core.quotePath=false",
                "-c",
                "submodule.recurse=false",
                "-c",
                "credential.helper=",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut input = None;
        match query {
            Query::Files => command.args([
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ]),
            Query::Ignored(bytes) => {
                input = Some(bytes);
                command
                    .stdin(Stdio::piped())
                    .args(["check-ignore", "--stdin", "-z"])
            }
            Query::SearchIgnored(bytes) => {
                input = Some(bytes);
                command
                    .stdin(Stdio::piped())
                    .args(["check-ignore", "--no-index", "--stdin", "-z"])
            }
            Query::SearchHistory(paths) | Query::SearchDiff(paths) => {
                if paths.is_empty() || paths.len() > 24 || paths.iter().any(|path| {
                    !Checkout::search_path_allowed(path)
                        || !super::WorkspacePath::parse(path).is_ok_and(|p| p.as_str() == path)
                }) {
                    return Err(FsError::Unsafe);
                }
                command.arg("--literal-pathspecs");
                if matches!(query, Query::SearchHistory(_)) {
                    command.args(["log", "-16", "--format=%H%x00%s", "--no-show-signature",
                        "--no-ext-diff", "--no-textconv", "HEAD", "--"]);
                } else {
                    command.args(["diff", "--no-ext-diff", "--no-textconv", "--no-renames",
                        "--no-color", "--unified=1", "HEAD", "--"]);
                }
                command.args(paths)
            }
            Query::Head => command.args(["rev-parse", "--verify", "HEAD^{commit}"]),
            Query::Base(branch) => {
                command.args(["merge-base", "HEAD", &format!("origin/{branch}")])
            }
            Query::Status => command.args([
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=all",
            ]),
            Query::Changed(base) | Query::Stats(base) | Query::Patches(base) => {
                if base != "HEAD"
                    && !(matches!(base.len(), 40 | 64)
                        && base.bytes().all(|byte| byte.is_ascii_hexdigit()))
                {
                    return Err(FsError::Unsafe);
                }
                command.args([
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-color",
                    "--find-renames",
                    "--ignore-submodules=all",
                ]);
                match query {
                    Query::Changed(_) => command.args(["--name-status", "-z"]),
                    Query::Stats(_) => command.args(["--numstat", "-z"]),
                    _ => command.args([
                        "--patch",
                        "--unified=3",
                        "--src-prefix=a/",
                        "--dst-prefix=b/",
                    ]),
                };
                command.args([base, "--"])
            }
        };
        let remaining = Duration::from_secs(15)
            .checked_sub(self.started.elapsed())
            .ok_or(FsError::Limit)?;
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| FsError::Unsafe)?;
        let output = runtime
            .block_on(async {
                tokio::time::timeout(remaining, collect(command, input, limit)).await
            })
            .map_err(|_| FsError::Limit)??;
        if !self.checkout.is_current() {
            return Err(FsError::Changed);
        }
        Ok(output)
    }
}

async fn collect(
    mut command: Command,
    input: Option<&[u8]>,
    limit: usize,
) -> Result<Output, FsError> {
    let mut child = command.spawn()?;
    let pipe = child.stdout.take().ok_or(FsError::Unsafe)?;
    let mut reader = pipe.take((limit + 1) as u64);
    let mut stdout = Vec::new();
    let stdin = child.stdin.take();
    let write = async move {
        if let (Some(mut writer), Some(bytes)) = (stdin, input) {
            writer.write_all(bytes).await?;
        }
        Ok::<_, std::io::Error>(())
    };
    tokio::try_join!(write, reader.read_to_end(&mut stdout))?;
    let truncated = stdout.len() > limit;
    if truncated {
        stdout.truncate(limit);
        child.start_kill()?;
    }
    let status = child.wait().await?.code();
    Ok(Output {
        status,
        stdout,
        truncated,
    })
}
