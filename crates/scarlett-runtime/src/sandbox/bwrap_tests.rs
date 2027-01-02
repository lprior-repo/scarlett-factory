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
