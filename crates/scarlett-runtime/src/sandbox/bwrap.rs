use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::sandbox::paths::Scope;
use crate::sandbox::{CURL, JobRequest, JobSpec, Probe, ResourceLimits, SLEEP, STAT, SandboxError};

const BWRAP: &str = "/usr/bin/bwrap";
const SH: &str = "/usr/bin/sh";
const PRLIMIT: &str = "/usr/bin/prlimit";
const CHOOM: &str = "/usr/bin/choom";
const ALTERNATIVES: &str = "/etc/alternatives";
const NAME_MAX_LEN: usize = 64;
const ARGV_CAPACITY: usize = 64;
const LIB64: &str = "/lib64";

#[derive(Clone, Copy)]
enum ToolchainBinding<'a> {
    Path(&'a Path),
    Stdin,
}

pub struct BwrapPlan {
    argv: Vec<OsString>,
    cwd: PathBuf,
}

impl BwrapPlan {
    pub fn build(spec: &JobSpec, scope: &Scope) -> Result<Self, SandboxError> {
        Self::build_with_toolchain(spec, scope, &scope.temp().join("toolchain"))
    }

    pub(crate) fn build_with_toolchain(
        spec: &JobSpec,
        scope: &Scope,
        toolchain: &Path,
    ) -> Result<Self, SandboxError> {
        Self::build_with_binding(spec, scope, ToolchainBinding::Path(toolchain))
    }

    pub(crate) fn build_with_pinned_toolchain(
        spec: &JobSpec,
        scope: &Scope,
    ) -> Result<Self, SandboxError> {
        Self::build_with_binding(spec, scope, ToolchainBinding::Stdin)
    }

    fn build_with_binding(
        spec: &JobSpec,
        scope: &Scope,
        binding: ToolchainBinding<'_>,
    ) -> Result<Self, SandboxError> {
        let cwd = match &spec.directory {
            Some(directory) => {
                let host = scope.cargo_directory(directory)?;
                let relative = host
                    .strip_prefix(scope.worktree())
                    .map_err(|_| SandboxError::PathEscape { path: host.clone() })?;
                Path::new("/workspace").join(relative)
            }
            None => PathBuf::from("/workspace"),
        };
        ensure_present(BWRAP)?;
        ensure_present(PRLIMIT)?;
        ensure_present(CHOOM)?;
        let mut argv = Vec::with_capacity(ARGV_CAPACITY);
        argv.push(OsString::from(BWRAP));
        argv.extend(policy_ops(scope, &cwd, binding, &spec.resources));
        argv.push(OsString::from("--"));
        argv.extend(limit_ops(&spec.resources, &[]));
        argv.extend(request_ops(&spec.request, scope)?);
        Ok(Self { argv, cwd })
    }

    pub fn argv(&self) -> &[OsString] {
        &self.argv
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }
}

fn isolation_ops(limits: &ResourceLimits) -> Vec<OsString> {
    let mut argv: Vec<OsString> = Vec::with_capacity(ARGV_CAPACITY);
    argv.extend(
        [
            "--unshare-all",
            "--cap-drop",
            "ALL",
            "--die-with-parent",
            "--new-session",
        ]
        .into_iter()
        .map(OsString::from),
    );
    argv.extend(flag_value("--proc", Path::new("/proc")));
    // Every tmpfs is host memory: the two writable ones have a size, and /dev
    // and the root itself are made read-only once their mount points exist.
    argv.extend(flag_value("--dev", Path::new("/dev")));
    argv.extend(tmpfs_ops(limits, Path::new("/dev/shm")));
    argv.extend(flag_value("--remount-ro", Path::new("/dev")));
    argv.extend(tmpfs_ops(limits, Path::new("/tmp")));
    argv.extend(bind_ops("--ro-bind", Path::new("/usr"), Path::new("/usr")));
    argv.extend(
        merged_usr_symlinks()
            .into_iter()
            .flat_map(|(target, link)| vec![OsString::from("--symlink"), target, link]),
    );
    argv.extend(alternatives_ops(Path::new(ALTERNATIVES)));
    argv
}

mod judge_scratch;

pub(crate) struct JudgeTools {
    mounts: Vec<(PathBuf, PathBuf)>,
    account: tempfile::TempPath,
    scratch: Option<PathBuf>,
}

pub(crate) struct JudgeRun<'a> {
    tools: &'a JudgeTools,
    build: Option<judge_scratch::Build>,
}

impl JudgeRun<'_> {
    pub(crate) async fn cleanup(self) -> Result<(), &'static str> {
        if let Some(build) = self.build {
            tokio::task::spawn_blocking(move || build.close())
                .await
                .map_err(|_| "judge_cleanup")?
                .map_err(|_| "judge_cleanup")?;
        }
        Ok(())
    }
}

fn private_scratch(path: &Path) -> Result<(), &'static str> {
    use std::os::unix::fs::MetadataExt;

    const MAX_DISK: u64 = 64 * 1024 * 1024 * 1024;
    let metadata = path.metadata().map_err(|_| "judge scratch unavailable")?;
    if !metadata.is_dir()
        || path.parent().is_none()
        || path.canonicalize().as_deref().ok() != Some(path)
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o700
    {
        return Err("judge scratch requires a private absolute directory owned by the worker");
    }
    let disk = rustix::fs::statvfs(path).map_err(|_| "judge scratch unavailable")?;
    if !(1..=MAX_DISK).contains(&disk.f_blocks.saturating_mul(disk.f_frsize)) {
        return Err("judge scratch needs a bounded filesystem of at most 64 GiB");
    }
    Ok(())
}

impl JudgeTools {
    pub(crate) fn load(
        binary: &Path,
        assets: &Path,
        scratch: Option<PathBuf>,
    ) -> Result<Self, &'static str> {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        if !binary.is_absolute() || !assets.is_absolute() {
            return Err("judge executable and assets must be absolute paths");
        }
        let binary = binary
            .canonicalize()
            .map_err(|_| "judge binary unavailable")?;
        let metadata = binary.metadata().map_err(|_| "judge binary unavailable")?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
            return Err("judge requires an executable file");
        }
        let plugin = assets
            .join("libtitania_dylint.so")
            .canonicalize()
            .map_err(|_| "judge plugin unavailable")?;
        if !plugin.is_file() {
            return Err("judge plugin must be a file");
        }
        let mut mounts = vec![
            (binary, PathBuf::from("/titania-check")),
            (plugin, PathBuf::from("/libtitania_dylint.so")),
        ];
        for (name, target) in [
            ("bin", "/judge-bin"),
            ("drivers", "/tmp/.dylint_drivers"),
            ("toolchains", "/tmp/.rustup/toolchains"),
            ("registry", "/tmp/.cargo/registry"),
        ] {
            let source = assets
                .join(name)
                .canonicalize()
                .map_err(|_| "judge asset unavailable")?;
            if !source.is_dir() {
                return Err("invalid judge asset");
            }
            mounts.push((source, PathBuf::from(target)));
        }
        let databases = assets
            .join("advisory-dbs")
            .read_dir()
            .map_err(|_| "judge advisories unavailable")?;
        let mut found = false;
        for entry in databases {
            let entry = entry.map_err(|_| "judge advisories unavailable")?;
            let name = entry.file_name();
            if !name.as_encoded_bytes().starts_with(b"advisory-db-") {
                continue;
            }
            let path = entry
                .path()
                .canonicalize()
                .map_err(|_| "judge advisories unavailable")?;
            if path.is_dir() {
                mounts.push((path, Path::new("/tmp/.cargo/advisory-dbs").join(name)));
                found = true;
            }
        }
        if !found {
            return Err("judge needs an offline advisory database");
        }
        if let Some(root) = &scratch {
            private_scratch(root)?;
            if mounts.iter().any(|(source, _)| overlap(root, source)) {
                return Err("judge scratch overlaps tool inputs");
            }
            judge_scratch::reclaim(root).map_err(|_| "judge scratch cleanup failed")?;
        }
        let mut account =
            tempfile::NamedTempFile::new().map_err(|_| "judge account unavailable")?;
        writeln!(
            account,
            "judge:x:{}:{}::/tmp:/usr/sbin/nologin",
            rustix::process::geteuid().as_raw(),
            rustix::process::getegid().as_raw()
        )
        .map_err(|_| "judge account unavailable")?;
        Ok(Self {
            mounts,
            account: account.into_temp_path(),
            scratch,
        })
    }

    pub(crate) fn prepare(&self, workspace: &Path) -> Result<JudgeRun<'_>, &'static str> {
        if self
            .mounts
            .iter()
            .any(|(source, _)| overlap(workspace, source))
            || self.account.starts_with(workspace)
        {
            return Err("judge_binary");
        }
        let build = if let Some(root) = &self.scratch {
            if overlap(root, workspace) || private_scratch(root).is_err() {
                return Err("judge_scratch");
            }
            Some(judge_scratch::Build::create(root).map_err(|_| "judge_scratch")?)
        } else {
            None
        };
        Ok(JudgeRun { tools: self, build })
    }
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

pub(crate) fn flow_command(
    workspace: fs::File,
    cwd: &Path,
    judge: Option<&JudgeRun<'_>>,
    environment: &BTreeMap<String, String>,
) -> Result<tokio::process::Command, SandboxError> {
    ensure_isolated_root()?;
    let limits = ResourceLimits::from_environment()?;
    let mut command = tokio::process::Command::new(BWRAP);
    command
        .kill_on_drop(true)
        .env_clear()
        .current_dir("/")
        .process_group(0)
        .stdin(std::process::Stdio::from(workspace))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .args(isolation_ops(&limits));
    let path = if let Some(run) = judge {
        command.args(["--ro-bind-fd", "0", "/workspace"]);
        command
            .arg("--ro-bind")
            .arg(&run.tools.account)
            .arg("/etc/passwd");
        for (source, target) in &run.tools.mounts {
            command.arg("--ro-bind").arg(source).arg(target);
        }
        if let Some(build) = &run.build {
            command.arg("--bind").arg(build.path()).arg("/build");
            command.args(["--setenv", "TMPDIR", "/build"]);
        }
        "/judge-bin:/usr/bin"
    } else {
        command.args(["--bind-fd", "0", "/workspace"]);
        "/usr/bin"
    };
    command
        .args(["--remount-ro", "/", "--chdir"])
        .arg(cwd)
        .args(["--setenv", "PATH", path])
        .args(["--setenv", "HOME", "/tmp"])
        .args(["--setenv", "CARGO_NET_OFFLINE", "true"]);
    command.arg("--").args(limit_ops(
        &limits,
        &["--nofile=1024", "--cpu=600", "--fsize=2147483648"],
    ));
    for (name, value) in environment {
        command.env(name, value);
    }
    Ok(command)
}

pub(crate) fn helper_command(
    helper: &Path,
    workspace: fs::File,
    request: &[OsString],
) -> Result<tokio::process::Command, SandboxError> {
    ensure_isolated_root()?;
    let limits = ResourceLimits::from_environment()?;
    let mut command = tokio::process::Command::new(BWRAP);
    command
        .kill_on_drop(true)
        .env_clear()
        .current_dir("/")
        .process_group(0)
        .stdin(std::process::Stdio::from(workspace))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .args(isolation_ops(&limits));
    command
        .args(["--ro-bind-fd", "0", "/workspace"])
        .args(bind_ops("--ro-bind", helper, Path::new("/safe-git-helper")))
        .args(["--remount-ro", "/", "--chdir", "/workspace"])
        .args(["--setenv", "PATH", "/usr/bin:/bin"])
        .args(["--setenv", "HOME", "/tmp"])
        .arg("--")
        .args(limit_ops(
            &limits,
            &["--nofile=1024", "--cpu=600", "--fsize=536870912"],
        ))
        .arg("/safe-git-helper")
        .args(request);
    Ok(command)
}

fn policy_ops(
    scope: &Scope,
    cwd: &Path,
    toolchain: ToolchainBinding<'_>,
    limits: &ResourceLimits,
) -> Vec<OsString> {
    let temp = scope.temp();
    let mut argv = isolation_ops(limits);
    argv.extend(bind_ops(
        "--ro-bind",
        scope.worktree(),
        Path::new("/workspace"),
    ));
    argv.extend(bind_ops("--bind", temp, temp));
    argv.extend(bind_ops(
        "--bind",
        &temp.join("target"),
        Path::new("/target"),
    ));
    match toolchain {
        ToolchainBinding::Path(path) => {
            argv.extend(bind_ops("--ro-bind", path, Path::new("/toolchain")));
        }
        ToolchainBinding::Stdin => argv.extend([
            OsString::from("--ro-bind-fd"),
            OsString::from("0"),
            OsString::from("/toolchain"),
        ]),
    }
    argv.extend(dir_ops(scope));
    argv.extend(flag_value("--remount-ro", Path::new("/")));
    argv.extend(flag_value("--chdir", cwd));
    argv.extend(env_ops(scope));
    argv
}

fn flag_value(flag: &str, value: &Path) -> Vec<OsString> {
    vec![OsString::from(flag), value.as_os_str().to_owned()]
}

fn bind_ops(kind: &str, src: &Path, dest: &Path) -> Vec<OsString> {
    vec![
        OsString::from(kind),
        src.as_os_str().to_owned(),
        dest.as_os_str().to_owned(),
    ]
}

pub(crate) fn merged_usr_symlinks() -> Vec<(OsString, OsString)> {
    let mut ops = vec![
        (OsString::from("/usr/bin"), OsString::from("/bin")),
        (OsString::from("/usr/lib"), OsString::from("/lib")),
    ];
    if let Ok(target) = fs::read_link(LIB64) {
        ops.push((absolute_target(target), OsString::from(LIB64)));
    }
    ops
}

/// Debian and Ubuntu reach `cc` and `ld` through links in this directory.
/// Nothing else from /etc is visible to a job.
fn alternatives_ops(path: &Path) -> Vec<OsString> {
    if path.is_dir() {
        bind_ops("--ro-bind", path, path)
    } else {
        Vec::new()
    }
}

fn tmpfs_ops(limits: &ResourceLimits, path: &Path) -> Vec<OsString> {
    let mut ops = vec![
        OsString::from("--size"),
        OsString::from(limits.tmpfs_bytes().to_string()),
    ];
    ops.extend(flag_value("--tmpfs", path));
    ops
}

/// Runs inside the jail on purpose. RLIMIT_NPROC is counted per uid *and* user
/// namespace, so there it covers this job alone; set outside, it would count
/// every process the service user owns and stop bwrap from starting. The kernel
/// exempts host root, so the supervisor also counts the job's tasks itself.
///
/// The job shares the service's cgroup, so it also volunteers as the first
/// victim of an out-of-memory kill. Raising the score needs no privilege.
fn limit_ops(limits: &ResourceLimits, extra: &[&str]) -> Vec<OsString> {
    let mut argv = Vec::with_capacity(8 + extra.len());
    argv.extend([
        OsString::from(PRLIMIT),
        OsString::from(format!("--as={}", limits.memory_bytes())),
        OsString::from(format!("--nproc={}", limits.tasks())),
        OsString::from("--core=0"),
    ]);
    argv.extend(extra.iter().copied().map(OsString::from));
    argv.extend(["--", CHOOM, "--adjust=1000", "--"].map(OsString::from));
    argv
}

fn absolute_target(target: PathBuf) -> OsString {
    if target.is_absolute() {
        target.into_os_string()
    } else {
        Path::new("/").join(target).into_os_string()
    }
}

fn dir_ops(scope: &Scope) -> Vec<OsString> {
    ["home", "tmp", "cargo"]
        .into_iter()
        .flat_map(|sub| {
            vec![
                OsString::from("--dir"),
                scope.temp().join(sub).into_os_string(),
            ]
        })
        .collect()
}

fn env_ops(scope: &Scope) -> Vec<OsString> {
    let temp = scope.temp();
    let staged_bin = Path::new("/toolchain/bin");
    let path_value = {
        let mut value = staged_bin.as_os_str().to_owned();
        value.push(":");
        value.push("/usr/bin");
        value
    };
    let mut argv: Vec<OsString> = Vec::with_capacity(12);
    push_setenv(&mut argv, "PATH", path_value);
    push_setenv(&mut argv, "HOME", temp.join("home").into_os_string());
    push_setenv(&mut argv, "TMPDIR", temp.join("tmp").into_os_string());
    push_setenv(&mut argv, "CARGO_HOME", temp.join("cargo").into_os_string());
    push_setenv(
        &mut argv,
        "CARGO_TARGET_DIR",
        PathBuf::from("/target").into_os_string(),
    );
    push_setenv(&mut argv, "CARGO_NET_OFFLINE", OsString::from("true"));
    push_setenv(
        &mut argv,
        "RUSTC",
        staged_bin.join("rustc").into_os_string(),
    );
    // These win over any Cargo configuration in the workspace. Tests must run
    // as they were built, not through a program that configuration names.
    push_setenv(
        &mut argv,
        "RUSTDOC",
        staged_bin.join("rustdoc").into_os_string(),
    );
    push_setenv(&mut argv, "RUSTC_WRAPPER", OsString::new());
    push_setenv(&mut argv, "RUSTC_WORKSPACE_WRAPPER", OsString::new());
    for runner in runner_variables() {
        push_setenv(&mut argv, &runner, OsString::from("/usr/bin/env"));
    }
    argv
}

/// `env PROGRAM ARGS` runs the program unchanged. Cargo rejects an empty runner.
fn runner_variables() -> [String; 2] {
    let arch = std::env::consts::ARCH.to_ascii_uppercase();
    ["GNU", "MUSL"].map(|libc| format!("CARGO_TARGET_{arch}_UNKNOWN_LINUX_{libc}_RUNNER"))
}

fn push_setenv(argv: &mut Vec<OsString>, name: &str, value: OsString) {
    argv.push(OsString::from("--setenv"));
    argv.push(OsString::from(name));
    argv.push(value);
}

fn request_ops(request: &JobRequest, scope: &Scope) -> Result<Vec<OsString>, SandboxError> {
    match request {
        JobRequest::CargoTest { package, filter } => {
            validate_name(package, package_char)?;
            let mut argv = cargo_ops("test", package);
            if let Some(filter) = filter {
                validate_filter(filter)?;
                argv.push(OsString::from(filter.as_str()));
            }
            Ok(argv)
        }
        JobRequest::ExactCargoTest { package, test } => {
            validate_name(package, package_char)?;
            if test.len() > 256
                || test.is_empty()
                || test.starts_with('-')
                || !test.chars().all(filter_char)
            {
                return Err(SandboxError::InvalidName {
                    value: test.clone(),
                });
            }
            let mut argv = cargo_ops("test", package);
            argv.extend(["--tests", test.as_str(), "--", "--exact"].map(OsString::from));
            Ok(argv)
        }
        JobRequest::CargoBenchmark { package, target } => {
            validate_name(package, package_char)?;
            validate_name(target, package_char)?;
            let mut argv = cargo_ops("bench", package);
            argv.extend(["--bench", target.as_str()].map(OsString::from));
            Ok(argv)
        }
        JobRequest::CargoCheck { package } => {
            validate_name(package, package_char)?;
            Ok(cargo_ops("check", package))
        }
        JobRequest::CargoFmt => Ok(vec![
            "cargo".into(),
            "fmt".into(),
            "--all".into(),
            "--check".into(),
        ]),
        JobRequest::Probe(probe) => probe_ops(probe, scope),
    }
}

fn cargo_ops(subcommand: &str, package: &str) -> Vec<OsString> {
    let mut args = Vec::with_capacity(7);
    args.extend(["cargo", subcommand, "--locked", "--offline"].map(OsString::from));
    // Quiet libtest replaces named results with dots, losing mandatory-test evidence.
    if subcommand == "check" {
        args.push("--quiet".into());
    }
    args.extend(["-p", package].map(OsString::from));
    args
}

fn probe_ops(probe: &Probe, scope: &Scope) -> Result<Vec<OsString>, SandboxError> {
    match probe {
        Probe::Stat { path } => {
            ensure_present(STAT)?;
            if !path.is_absolute() {
                return Err(SandboxError::NotAbsolute { path: path.clone() });
            }
            let path = if path.starts_with(Path::new("/workspace")) {
                path.clone()
            } else if path.starts_with(scope.worktree()) {
                let validated = scope.validate(path, crate::sandbox::paths::Root::Worktree)?;
                let relative = validated
                    .strip_prefix(scope.worktree())
                    .map_err(|_| SandboxError::PathEscape { path: path.clone() })?;
                Path::new("/workspace").join(relative)
            } else {
                path.clone()
            };
            Ok(vec![OsString::from(STAT), path.into_os_string()])
        }
        Probe::Tcp { port } => {
            ensure_present(CURL)?;
            Ok([
                CURL,
                "--max-time",
                "2",
                "--silent",
                "--output",
                "/dev/null",
                &format!("http://127.0.0.1:{port}/"),
            ]
            .into_iter()
            .map(OsString::from)
            .collect())
        }
        Probe::Sleep { millis } => {
            ensure_present(SLEEP)?;
            Ok(vec![
                OsString::from(SLEEP),
                OsString::from(seconds_arg(*millis)),
            ])
        }
    }
}

fn seconds_arg(millis: u64) -> String {
    format!("{}.{:03}", millis / 1000, millis % 1000)
}

fn package_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn filter_char(c: char) -> bool {
    package_char(c) || c == ':'
}

fn validate_name(value: &str, allowed: fn(char) -> bool) -> Result<(), SandboxError> {
    let valid = !value.is_empty() && value.len() <= NAME_MAX_LEN && value.chars().all(allowed);
    if valid {
        Ok(())
    } else {
        Err(SandboxError::InvalidName {
            value: value.to_string(),
        })
    }
}

fn validate_filter(value: &str) -> Result<(), SandboxError> {
    // A leading '-' makes cargo or libtest parse the filter as a flag
    // (--doc, --release, --nocapture), collapsing the filtered command
    // identity into a different run; only positional name filters keep
    // "test this package, only these names".
    if value.starts_with('-') {
        return Err(SandboxError::InvalidName {
            value: value.to_string(),
        });
    }
    validate_name(value, filter_char)
}

fn ensure_present(path: &str) -> Result<(), SandboxError> {
    fs::metadata(path)
        .map(|_| ())
        .map_err(|_| SandboxError::MissingTool {
            path: PathBuf::from(path),
        })
}

pub fn ensure_isolated_root() -> Result<(), SandboxError> {
    static CHECKED: std::sync::LazyLock<Result<(), SandboxError>> =
        std::sync::LazyLock::new(probe_isolated_root);
    CHECKED.clone()
}

fn probe_isolated_root() -> Result<(), SandboxError> {
    ensure_present(BWRAP)?;
    ensure_present(SH)?;
    let output = run_probe(
        None,
        "test -x /usr/bin/sh && test ! -e /home && test ! -e /etc/passwd",
    )?;
    if !output.status.success() {
        return Err(SandboxError::Isolation {
            message: format!(
                "the bubblewrap jail does not hide the host root (status {}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }
    // Every job mounts its compiler image from an open directory handed over
    // on stdin, which needs `--ro-bind-fd`.
    let directory = fs::File::open("/usr").map_err(|error| SandboxError::Isolation {
        message: format!("could not open /usr for the bubblewrap descriptor probe: {error}"),
    })?;
    let output = run_probe(Some(directory), "test -x /pinned/bin/sh")?;
    if output.status.success() {
        return Ok(());
    }
    Err(SandboxError::Isolation {
        message: format!(
            "bubblewrap 0.10.0 or newer is required for --ro-bind-fd (status {}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    })
}

fn run_probe(
    directory: Option<fs::File>,
    script: &str,
) -> Result<std::process::Output, SandboxError> {
    #[expect(clippy::disallowed_methods, reason = "this is the sandbox launcher")]
    let mut command = std::process::Command::new(BWRAP);
    command
        .arg("--unshare-all")
        .arg("--cap-drop")
        .arg("ALL")
        .arg("--die-with-parent")
        .arg("--clearenv")
        .arg("--ro-bind")
        .arg("/usr")
        .arg("/usr");
    for (target, link) in merged_usr_symlinks() {
        command.arg("--symlink").arg(target).arg(link);
    }
    if let Some(directory) = directory {
        command
            .stdin(std::process::Stdio::from(directory))
            .args(["--ro-bind-fd", "0", "/pinned"]);
    }
    command.arg("--").arg(SH).arg("-c").arg(script);
    command.output().map_err(|error| SandboxError::Isolation {
        message: format!("could not run the bubblewrap isolation probe: {error}"),
    })
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::ffi::{OsStr, OsString};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tempfile::TempDir;

    use crate::sandbox::paths::Scope;
    use crate::sandbox::{AllowedRoots, JobRequest, JobSpec, Probe, SandboxError, Toolchain};

    use super::{BwrapPlan, absolute_target, seconds_arg};

    fn build_with(
        request: JobRequest,
    ) -> Result<(BwrapPlan, Scope, TempDir, TempDir), Box<dyn Error>> {
        let worktree = TempDir::new()?;
        let temp = TempDir::new()?;
        let roots = AllowedRoots {
            worktree: worktree.path().to_path_buf(),
            temp: temp.path().to_path_buf(),
        };
        let scope = Scope::new(AllowedRoots {
            worktree: roots.worktree.clone(),
            temp: roots.temp.clone(),
        })?;
        let spec = JobSpec {
            directory: None,
            roots,
            toolchain: Toolchain {
                cargo: PathBuf::from("/staged/cargo"),
                rustc: PathBuf::from("/staged/rustc"),
            },
            request,
            timeout: Duration::from_secs(1),
            output_limit_bytes: 1024,
            staging_limit_bytes: crate::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
            cpu_seconds: None,
            resources: crate::sandbox::ResourceLimits::default(),
        };
        let plan = BwrapPlan::build(&spec, &scope)?;
        Ok((plan, scope, worktree, temp))
    }

    fn lib64_symlink_ops() -> Vec<OsString> {
        match std::fs::read_link("/lib64") {
            Ok(target) => vec![
                OsString::from("--symlink"),
                absolute_target(target),
                OsString::from("/lib64"),
            ],
            Err(_) => Vec::new(),
        }
    }

    #[test]
    fn cargo_check_argv_is_exact_policy_shape() -> Result<(), Box<dyn Error>> {
        let (plan, scope, _worktree, _temp) = build_with(JobRequest::CargoCheck {
            package: "tiny".into(),
        })?;
        let mut expected: Vec<OsString> = vec![
            "/usr/bin/bwrap".into(),
            "--unshare-all".into(),
            "--cap-drop".into(),
            "ALL".into(),
            "--die-with-parent".into(),
            "--new-session".into(),
            "--proc".into(),
            "/proc".into(),
            "--dev".into(),
            "/dev".into(),
            "--size".into(),
            "268435456".into(),
            "--tmpfs".into(),
            "/dev/shm".into(),
            "--remount-ro".into(),
            "/dev".into(),
            "--size".into(),
            "268435456".into(),
            "--tmpfs".into(),
            "/tmp".into(),
            "--ro-bind".into(),
            "/usr".into(),
            "/usr".into(),
            "--symlink".into(),
            "/usr/bin".into(),
            "/bin".into(),
            "--symlink".into(),
            "/usr/lib".into(),
            "/lib".into(),
        ];
        expected.extend(lib64_symlink_ops());
        if Path::new("/etc/alternatives").is_dir() {
            expected.extend(
                ["--ro-bind", "/etc/alternatives", "/etc/alternatives"].map(OsString::from),
            );
        }
        expected.extend(vec![
            "--ro-bind".into(),
            scope.worktree().as_os_str().to_owned(),
            OsStr::new("/workspace").to_owned(),
            "--bind".into(),
            scope.temp().as_os_str().to_owned(),
            scope.temp().as_os_str().to_owned(),
            "--bind".into(),
            scope.temp().join("target").into_os_string(),
            OsStr::new("/target").to_owned(),
            "--ro-bind".into(),
            scope.temp().join("toolchain").into_os_string(),
            OsStr::new("/toolchain").to_owned(),
            "--dir".into(),
            scope.temp().join("home").into_os_string(),
            "--dir".into(),
            scope.temp().join("tmp").into_os_string(),
            "--dir".into(),
            scope.temp().join("cargo").into_os_string(),
            "--remount-ro".into(),
            "/".into(),
        ]);
        expected.extend(vec![
            "--chdir".into(),
            "/workspace".into(),
            "--setenv".into(),
            "PATH".into(),
            {
                let mut value = PathBuf::from("/toolchain/bin").into_os_string();
                value.push(":");
                value.push("/usr/bin");
                value
            },
            "--setenv".into(),
            "HOME".into(),
            scope.temp().join("home").into_os_string(),
            "--setenv".into(),
            "TMPDIR".into(),
            scope.temp().join("tmp").into_os_string(),
            "--setenv".into(),
            "CARGO_HOME".into(),
            scope.temp().join("cargo").into_os_string(),
            "--setenv".into(),
            "CARGO_TARGET_DIR".into(),
            PathBuf::from("/target").into_os_string(),
            "--setenv".into(),
            "CARGO_NET_OFFLINE".into(),
            "true".into(),
            "--setenv".into(),
            "RUSTC".into(),
            PathBuf::from("/toolchain/bin/rustc").into_os_string(),
            "--setenv".into(),
            "RUSTDOC".into(),
            PathBuf::from("/toolchain/bin/rustdoc").into_os_string(),
            "--setenv".into(),
            "RUSTC_WRAPPER".into(),
            "".into(),
            "--setenv".into(),
            "RUSTC_WORKSPACE_WRAPPER".into(),
            "".into(),
        ]);
        for runner in super::runner_variables() {
            expected.extend(["--setenv".into(), runner.into(), "/usr/bin/env".into()]);
        }
        expected.extend(vec![
            "--".into(),
            "/usr/bin/prlimit".into(),
            "--as=17179869184".into(),
            "--nproc=1024".into(),
            "--core=0".into(),
            "--".into(),
            "/usr/bin/choom".into(),
            "--adjust=1000".into(),
            "--".into(),
            "cargo".into(),
            "check".into(),
            "--locked".into(),
            "--offline".into(),
            "--quiet".into(),
            "-p".into(),
            "tiny".into(),
        ]);
        assert_eq!(plan.argv(), expected.as_slice());
        Ok(())
    }

    #[test]
    fn pinned_toolchain_uses_open_fd_instead_of_cache_path() -> Result<(), Box<dyn Error>> {
        let (_older, scope, worktree, temp) = build_with(JobRequest::CargoCheck {
            package: "tiny".into(),
        })?;
        let spec = JobSpec {
            directory: None,
            roots: AllowedRoots {
                worktree: worktree.path().to_path_buf(),
                temp: temp.path().to_path_buf(),
            },
            toolchain: Toolchain {
                cargo: PathBuf::from("/staged/cargo"),
                rustc: PathBuf::from("/staged/rustc"),
            },
            request: JobRequest::CargoCheck {
                package: "tiny".into(),
            },
            timeout: Duration::from_secs(1),
            output_limit_bytes: 1024,
            staging_limit_bytes: crate::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
            cpu_seconds: None,
            resources: crate::sandbox::ResourceLimits::default(),
        };
        let plan = BwrapPlan::build_with_pinned_toolchain(&spec, &scope)?;
        let argv = plan.argv();
        assert!(argv.windows(3).any(|args| {
            args[0] == OsStr::new("--ro-bind-fd")
                && args[1] == OsStr::new("0")
                && args[2] == OsStr::new("/toolchain")
        }));
        assert!(
            !argv
                .iter()
                .any(|arg| arg == &scope.temp().join("toolchain").into_os_string())
        );
        Ok(())
    }

    #[test]
    fn only_the_alternatives_directory_is_bound_from_etc() -> Result<(), Box<dyn Error>> {
        let host = TempDir::new()?;
        let present = host.path().join("alternatives");
        assert!(super::alternatives_ops(&present).is_empty());
        std::fs::create_dir(&present)?;
        assert_eq!(
            super::alternatives_ops(&present),
            [
                OsStr::new("--ro-bind"),
                present.as_os_str(),
                present.as_os_str()
            ]
        );
        let (plan, _scope, _worktree, _temp) = build_with(JobRequest::CargoCheck {
            package: "tiny".into(),
        })?;
        assert!(plan.argv().iter().all(|arg| {
            !Path::new(arg).starts_with("/etc") || arg == OsStr::new("/etc/alternatives")
        }));
        Ok(())
    }

    #[test]
    fn request_args_never_form_a_shell_string() -> Result<(), Box<dyn Error>> {
        let (plan, _scope, _worktree, _temp) = build_with(JobRequest::CargoTest {
            package: "tiny".into(),
            filter: Some("mod::tests::harmless".into()),
        })?;
        let argv = plan.argv();
        assert!(
            argv.iter().all(|arg| !arg.to_string_lossy().contains(' ')),
            "shell-joined argument found in {argv:?}"
        );
        let Some(dash) = argv
            .iter()
            .position(|arg| arg.as_os_str() == OsStr::new("--"))
        else {
            return Err("-- separator missing".into());
        };
        let tail: &[OsString] = &argv[dash + 1..];
        assert_eq!(
            tail,
            [
                OsString::from("/usr/bin/prlimit"),
                OsString::from("--as=17179869184"),
                OsString::from("--nproc=1024"),
                OsString::from("--core=0"),
                OsString::from("--"),
                OsString::from("/usr/bin/choom"),
                OsString::from("--adjust=1000"),
                OsString::from("--"),
                OsString::from("cargo"),
                OsString::from("test"),
                OsString::from("--locked"),
                OsString::from("--offline"),
                OsString::from("-p"),
                OsString::from("tiny"),
                OsString::from("mod::tests::harmless"),
            ]
        );
        Ok(())
    }

    #[test]
    fn invalid_package_names_are_rejected() -> Result<(), Box<dyn Error>> {
        let worktree = TempDir::new()?;
        let temp = TempDir::new()?;
        let scope = Scope::new(AllowedRoots {
            worktree: worktree.path().to_path_buf(),
            temp: temp.path().to_path_buf(),
        })?;
        let spec = |package: &str| JobSpec {
            directory: None,
            roots: AllowedRoots {
                worktree: worktree.path().to_path_buf(),
                temp: temp.path().to_path_buf(),
            },
            toolchain: Toolchain {
                cargo: PathBuf::from("/staged/cargo"),
                rustc: PathBuf::from("/staged/rustc"),
            },
            request: JobRequest::CargoCheck {
                package: package.to_string(),
            },
            timeout: Duration::from_secs(1),
            output_limit_bytes: 1024,
            staging_limit_bytes: crate::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
            cpu_seconds: None,
            resources: crate::sandbox::ResourceLimits::default(),
        };
        let long = "a".repeat(65);
        for bad in [
            "",
            "tiny crate",
            "tiny;rm",
            "a/b",
            "a.b",
            "$x",
            long.as_str(),
        ] {
            assert!(
                matches!(
                    BwrapPlan::build(&spec(bad), &scope),
                    Err(SandboxError::InvalidName { value }) if value == bad
                ),
                "expected InvalidName for {bad:?}"
            );
        }
        let boundary = "a".repeat(64);
        assert!(BwrapPlan::build(&spec(&boundary), &scope).is_ok());
        Ok(())
    }

    #[test]
    fn invalid_filter_names_are_rejected() -> Result<(), Box<dyn Error>> {
        let worktree = TempDir::new()?;
        let temp = TempDir::new()?;
        let scope = Scope::new(AllowedRoots {
            worktree: worktree.path().to_path_buf(),
            temp: temp.path().to_path_buf(),
        })?;
        let spec = |filter: Option<&str>| JobSpec {
            directory: None,
            roots: AllowedRoots {
                worktree: worktree.path().to_path_buf(),
                temp: temp.path().to_path_buf(),
            },
            toolchain: Toolchain {
                cargo: PathBuf::from("/staged/cargo"),
                rustc: PathBuf::from("/staged/rustc"),
            },
            request: JobRequest::CargoTest {
                package: "tiny".into(),
                filter: filter.map(str::to_string),
            },
            timeout: Duration::from_secs(1),
            output_limit_bytes: 1024,
            staging_limit_bytes: crate::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
            cpu_seconds: None,
            resources: crate::sandbox::ResourceLimits::default(),
        };
        let long = "a".repeat(65);
        for bad in [
            Some(""),
            Some("mod test"),
            Some(long.as_str()),
            // A leading '-' turns the filter into a cargo/libtest flag,
            // replacing the filtered run with a different command.
            Some("--exact"),
            Some("--doc"),
            Some("--release"),
            Some("--"),
            Some("-"),
        ] {
            assert!(matches!(
                BwrapPlan::build(&spec(bad), &scope),
                Err(SandboxError::InvalidName { value }) if value == bad.unwrap_or("")
            ));
        }
        assert!(BwrapPlan::build(&spec(Some("mod::tests")), &scope).is_ok());
        assert!(BwrapPlan::build(&spec(Some("kebab-case::tests")), &scope).is_ok());
        Ok(())
    }

    #[test]
    fn stat_probe_requires_absolute_path() -> Result<(), Box<dyn Error>> {
        let worktree = TempDir::new()?;
        let temp = TempDir::new()?;
        let scope = Scope::new(AllowedRoots {
            worktree: worktree.path().to_path_buf(),
            temp: temp.path().to_path_buf(),
        })?;
        let spec = JobSpec {
            directory: None,
            roots: AllowedRoots {
                worktree: worktree.path().to_path_buf(),
                temp: temp.path().to_path_buf(),
            },
            toolchain: Toolchain {
                cargo: PathBuf::from("/staged/cargo"),
                rustc: PathBuf::from("/staged/rustc"),
            },
            request: JobRequest::Probe(Probe::Stat {
                path: PathBuf::from("src/lib.rs"),
            }),
            timeout: Duration::from_secs(1),
            output_limit_bytes: 1024,
            staging_limit_bytes: crate::sandbox::DEFAULT_STAGING_LIMIT_BYTES,
            cpu_seconds: None,
            resources: crate::sandbox::ResourceLimits::default(),
        };
        assert!(matches!(
            BwrapPlan::build(&spec, &scope),
            Err(SandboxError::NotAbsolute { path }) if path == Path::new("src/lib.rs")
        ));
        let outside = build_with(JobRequest::Probe(Probe::Stat {
            path: PathBuf::from("/etc/hostname"),
        }))?;
        let argv = outside.0.argv();
        assert_eq!(
            argv[argv.len() - 2..],
            [OsStr::new("/usr/bin/stat"), OsStr::new("/etc/hostname")]
        );
        Ok(())
    }

    #[test]
    fn tcp_and_sleep_probe_argv_are_exact() -> Result<(), Box<dyn Error>> {
        let tcp = build_with(JobRequest::Probe(Probe::Tcp { port: 11001 }))?;
        let argv = tcp.0.argv();
        assert_eq!(
            argv[argv.len() - 7..],
            [
                OsStr::new("/usr/bin/curl"),
                OsStr::new("--max-time"),
                OsStr::new("2"),
                OsStr::new("--silent"),
                OsStr::new("--output"),
                OsStr::new("/dev/null"),
                OsStr::new("http://127.0.0.1:11001/"),
            ]
        );
        let sleep = build_with(JobRequest::Probe(Probe::Sleep { millis: 1500 }))?;
        let argv = sleep.0.argv();
        assert_eq!(
            argv[argv.len() - 2..],
            [OsStr::new("/usr/bin/sleep"), OsStr::new("1.500")]
        );
        assert_eq!(seconds_arg(0), "0.000");
        assert_eq!(seconds_arg(50), "0.050");
        assert_eq!(seconds_arg(1500), "1.500");
        assert_eq!(seconds_arg(999_999), "999.999");
        Ok(())
    }

    #[test]
    fn cwd_is_the_validated_worktree() -> Result<(), Box<dyn Error>> {
        let (plan, scope, _worktree, _temp) = build_with(JobRequest::CargoCheck {
            package: "tiny".into(),
        })?;
        assert_eq!(plan.cwd(), Path::new("/workspace"));
        let argv = plan.argv();
        let Some(position) = argv
            .iter()
            .position(|arg| arg.as_os_str() == OsStr::new("--chdir"))
        else {
            return Err("--chdir missing".into());
        };
        assert_eq!(argv[position + 1].as_os_str(), OsStr::new("/workspace"));
        assert!(scope.worktree().is_absolute());
        Ok(())
    }
}
