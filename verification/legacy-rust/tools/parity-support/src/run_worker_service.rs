use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use crate::util::{
    Result, SupportError, TempDirGuard, find_in_path, is_executable, realpath_e, sha256_file,
};
use crate::worker_source::stage_worker_source;

const MODES: &[&str] = &[
    "merge",
    "merge-default",
    "merge-active",
    "merge-group-active",
    "feeder",
    "feeder-default",
];

const FLAVORS: &[&str] = &["typescript", "native"];

pub fn run_worker_service(
    repo_root: &Path,
    node_bin: &Path,
    merge_bin: &Path,
    feeder_bin: &Path,
    harness_bin: &Path,
) -> Result<()> {
    let node = realpath_e(node_bin)?;
    let merge = realpath_e(merge_bin)?;
    let feeder = realpath_e(feeder_bin)?;
    let harness = realpath_e(harness_bin)?;

    for exec in [&node, &merge, &feeder, &harness] {
        if !is_executable(exec) {
            return Err(SupportError::new(
                2,
                format!("Not executable: {}", exec.display()),
            ));
        }
    }
    if find_in_path("bwrap").is_none() {
        return Err(SupportError::new(2, "bwrap is required"));
    }

    if env::var("TARGET_REAPER_RUN_ROOT")
        .unwrap_or_default()
        .is_empty()
    {
        let home = env::var("HOME").unwrap_or_default();
        let launcher = env::var("TARGET_REAPER_SCRATCH_LAUNCHER")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{home}/.local/bin/target-reaper-scratch"));
        let self_exe = env::current_exe()?;
        let status = Command::new(launcher)
            .args(["run", "--"])
            .arg(self_exe)
            .args([
                "run-worker-service",
                "--repo-root",
                &repo_root.to_string_lossy(),
            ])
            .arg(&node)
            .arg(&merge)
            .arg(&feeder)
            .arg(&harness)
            .status()?;
        if !status.success() {
            return Err(SupportError::new(
                status.code().unwrap_or(1),
                "target-reaper-scratch run-worker-service failed",
            ));
        }
        std::process::exit(0);
    }

    let lab = TempDirGuard::new("scarlett-worker-service")?;
    fs::create_dir_all(lab.path().join("source"))?;
    fs::create_dir_all(lab.path().join("homes"))?;
    fs::create_dir_all(lab.path().join("work"))?;

    stage_worker_source(
        repo_root,
        lab.path(),
        "scripts/velvet-merge.ts",
        false,
        None,
    )?;
    stage_worker_source(
        repo_root,
        lab.path(),
        "scripts/velvet-factory.ts",
        false,
        None,
    )?;
    stage_worker_source(
        repo_root,
        lab.path(),
        "src/scarlett/work-models.ts",
        true,
        None,
    )?;
    stage_worker_source(
        repo_root,
        lab.path(),
        "scripts/review-approval/eligibility.ts",
        false,
        None,
    )?;

    println!(
        "merge source sha256={}",
        sha256_file(&lab.path().join("source/scripts/velvet-merge.ts"))?
    );
    println!(
        "feeder source sha256={}",
        sha256_file(&lab.path().join("source/scripts/velvet-factory.ts"))?
    );
    println!("merge binary sha256={}", sha256_file(&merge)?);
    println!("feeder binary sha256={}", sha256_file(&feeder)?);

    let no_node = lab.path().join("no-node");
    fs::write(&no_node, b"")?;
    fs::set_permissions(&no_node, fs::Permissions::from_mode(0o000))?;

    for &mode in MODES {
        for &flavor in FLAVORS {
            let binary = if mode.starts_with("feeder") {
                &feeder
            } else {
                &merge
            };
            let home = lab.path().join("homes").join(format!("{mode}-{flavor}"));
            fs::create_dir_all(home.join("tmp"))?;
            let mut cmd = Command::new("bwrap");
            cmd.args([
                "--unshare-net",
                "--unshare-pid",
                "--die-with-parent",
                "--clearenv",
                "--ro-bind",
                "/usr",
                "/usr",
                "--symlink",
                "usr/bin",
                "/bin",
                "--symlink",
                "usr/lib",
                "/lib",
                "--symlink",
                "usr/lib",
                "/lib64",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--bind",
            ])
            .arg(home.join("tmp"))
            .args(["/tmp", "--dir", "/lab", "--dir", "/runtime", "--ro-bind"])
            .arg(lab.path().join("source"))
            .args(["/lab/source", "--ro-bind"])
            .arg(&harness)
            .args(["/lab/worker-service-parity", "--bind"])
            .arg(&home)
            .args(["/lab/home", "--bind"])
            .arg(lab.path().join("work"))
            .arg("/lab/work");

            if flavor == "typescript" {
                cmd.arg("--ro-bind").arg(&node).arg("/runtime/node");
            } else {
                cmd.arg("--ro-bind").arg(binary).arg("/runtime/worker");
                for sys_node in ["/usr/bin/node", "/usr/bin/nodejs"] {
                    if is_executable(Path::new(sys_node)) {
                        cmd.arg("--ro-bind").arg(&no_node).arg(sys_node);
                    }
                }
            }

            cmd.args([
                "--chdir",
                "/lab/home",
                "--setenv",
                "PATH",
                "/usr/bin:/bin",
                "--setenv",
                "HOME",
                "/lab/home",
                "--setenv",
                "LC_ALL",
                "C",
                "--setenv",
                "GIT_CONFIG_NOSYSTEM",
                "1",
                "--setenv",
                "GIT_CONFIG_GLOBAL",
                "/dev/null",
                "--setenv",
                "GIT_ALLOW_PROTOCOL",
                "file",
                "--setenv",
                "GIT_AUTHOR_NAME",
                "Parity Fixture",
                "--setenv",
                "GIT_AUTHOR_EMAIL",
                "fixture@example.test",
                "--setenv",
                "GIT_COMMITTER_NAME",
                "Parity Fixture",
                "--setenv",
                "GIT_COMMITTER_EMAIL",
                "fixture@example.test",
                "--setenv",
                "GIT_AUTHOR_DATE",
                "2025-01-01T00:00:00Z",
                "--setenv",
                "GIT_COMMITTER_DATE",
                "2025-01-01T00:00:00Z",
                "--setenv",
                "RUST_BACKTRACE",
                "0",
                "--setenv",
                "PARITY_FLAVOR",
                flavor,
                "--setenv",
                "PARITY_MODE",
                mode,
                "--",
                "/lab/worker-service-parity",
                mode,
                flavor,
            ]);

            let status = cmd.status()?;
            if !status.success() {
                return Err(SupportError::new(
                    status.code().unwrap_or(1),
                    format!("worker-service-parity failed for {mode}/{flavor}"),
                ));
            }
        }
    }

    for pair in [
        ("merge-active-typescript", "merge-active-native"),
        ("merge-group-active-typescript", "merge-group-active-native"),
    ] {
        let a = fs::read(
            lab.path()
                .join("homes")
                .join(pair.0)
                .join("active-gate.json"),
        )?;
        let b = fs::read(
            lab.path()
                .join("homes")
                .join(pair.1)
                .join("active-gate.json"),
        )?;
        if a != b {
            return Err(SupportError::fail(format!(
                "active-gate.json mismatch between {} and {}",
                pair.0, pair.1
            )));
        }
    }
    Ok(())
}
