use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::{Command, Stdio};

use super::{Checkout, FsError};

pub struct SessionGit<'a>(pub(in crate::session_runtime) &'a Checkout);

fn git(dir: &Path) -> Command {
    #[expect(
        clippy::disallowed_methods,
        reason = "Git runs here with a cleared environment"
    )]
    let mut process = Command::new("/usr/bin/timeout");
    process
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/nonexistent")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "--kill-after=2s",
            "30s",
            "/usr/bin/git",
            "--no-pager",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "credential.helper=",
            "-c",
            "submodule.recurse=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    process
}

impl SessionGit<'_> {
    fn local(&self, args: &[&str]) -> Result<Command, FsError> {
        if !self.0.is_current() {
            return Err(FsError::Changed);
        }
        let root = format!("/proc/self/fd/{}", self.0.root.as_raw_fd());
        let mut process = git(Path::new(&root));
        process.args(["--git-dir=.git", "--work-tree=."]).args(args);
        Ok(process)
    }

    fn execute(&self, args: &[&str]) -> Result<(), FsError> {
        if self.local(args)?.status()?.success() && self.0.is_current() {
            Ok(())
        } else {
            Err(FsError::Changed)
        }
    }

    pub fn commit(&self, message: &str) -> Result<bool, FsError> {
        if message.is_empty() || message.contains('\0') || message.encode_utf16().count() > 5000 {
            return Err(FsError::Unsafe);
        }
        self.execute(&[
            "add",
            "-A",
            "--",
            ".",
            ":(exclude,glob)**/.scarlett-sandbox/**",
        ])?;
        match self
            .local(&[
                "diff",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
            ])?
            .status()?
            .code()
        {
            Some(0) => Ok(false),
            Some(1) => {
                self.execute(&[
                    "-c",
                    "user.name=Local user",
                    "-c",
                    "user.email=scarlett-code@users.noreply.github.com",
                    "commit",
                    "--quiet",
                    "--no-gpg-sign",
                    "-m",
                    message,
                ])?;
                Ok(true)
            }
            _ => Err(FsError::Changed),
        }
    }

    pub fn head_oid(&self) -> Result<String, FsError> {
        let head = self
            .local(&["rev-parse", "--verify", "HEAD^{commit}"])?
            .stdout(Stdio::piped())
            .output()?;
        let oid = std::str::from_utf8(&head.stdout)
            .map_err(|_| FsError::Unsafe)?
            .trim_end();
        if !head.status.success()
            || !matches!(oid.len(), 40 | 64)
            || !oid.bytes().all(|x| x.is_ascii_hexdigit())
        {
            return Err(FsError::Changed);
        }
        Ok(oid.to_owned())
    }

    pub fn with_push_source<T>(
        &self,
        publish: impl FnOnce(&Path, &str) -> T,
    ) -> Result<T, FsError> {
        let oid = self.head_oid()?;
        let format = if oid.len() == 64 { "sha256" } else { "sha1" };
        let scratch = tempfile::tempdir()?;
        if !git(scratch.path())
            .args([
                "init",
                "--bare",
                "--quiet",
                "--template=",
                &format!("--object-format={format}"),
            ])
            .status()?
            .success()
        {
            return Err(FsError::Changed);
        }
        let objects = format!(
            "/proc/{}/fd/{}/objects\n",
            std::process::id(),
            self.0.git.as_raw_fd()
        );
        std::fs::write(scratch.path().join("objects/info/alternates"), objects)?;
        if !self.0.is_current() {
            return Err(FsError::Changed);
        }
        Ok(publish(scratch.path(), &oid))
    }
}
