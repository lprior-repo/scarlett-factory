use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::util::{
    Result, SupportError, TempDirGuard, copy_dir_all, is_executable, make_temp_dir_in, realpath_e,
};
use crate::worker_source::stage_worker_source;

pub fn run_worker(
    repo_root: &Path,
    worker: &str,
    node_bin: &Path,
    recorder_bin: &Path,
    driver_bin: &Path,
    candidate_bin: Option<&Path>,
) -> Result<PathBuf> {
    let entry = match worker {
        "merge" => "velvet-merge",
        "feeder" => "velvet-factory",
        _ => {
            return Err(SupportError::new(
                2,
                "usage: parity-support run-worker <merge|feeder> <node-bin> <native-rust-anything-bin> <rust-replay-driver> [rust-worker-bin]",
            ));
        }
    };

    let node = realpath_e(node_bin)?;
    let recorder = realpath_e(recorder_bin)?;
    let driver = realpath_e(driver_bin)?;
    let candidate = match candidate_bin {
        Some(p) => Some(realpath_e(p)?),
        None => None,
    };

    for exec in [&node, &recorder, &driver]
        .into_iter()
        .chain(candidate.iter())
    {
        if !is_executable(exec) {
            return Err(SupportError::new(
                2,
                format!("Not executable: {}", exec.display()),
            ));
        }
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
        let mut cmd = Command::new(launcher);
        cmd.args(["run", "--"])
            .arg(self_exe)
            .args([
                "run-worker",
                "--repo-root",
                &repo_root.to_string_lossy(),
                worker,
            ])
            .arg(&node)
            .arg(&recorder)
            .arg(&driver);
        if let Some(ref c) = candidate {
            cmd.arg(c);
        }
        let status = cmd.status()?;
        if !status.success() {
            return Err(SupportError::new(
                status.code().unwrap_or(1),
                "target-reaper-scratch run-worker failed",
            ));
        }
        std::process::exit(0);
    }

    let lab = TempDirGuard::new(&format!("scarlett-{worker}-parity"))?;
    let recording = lab.path().join("recording");
    fs::create_dir_all(&recording)?;
    fs::create_dir_all(lab.path().join("tmp/home"))?;
    fs::create_dir_all(lab.path().join("source"))?;

    stage_worker_source(
        repo_root,
        lab.path(),
        &format!("scripts/{entry}.ts"),
        false,
        None,
    )?;
    if worker == "merge" {
        stage_worker_source(
            repo_root,
            lab.path(),
            "scripts/review-approval/eligibility.ts",
            false,
            None,
        )?;
    } else {
        stage_worker_source(
            repo_root,
            lab.path(),
            "src/scarlett/work-models.ts",
            true,
            None,
        )?;
    }

    let inputs_rel = format!("rust/parity/{worker}-worker-inputs.jsonl");
    let inputs_dst = lab.path().join("source").join(&inputs_rel);
    if let Some(parent) = inputs_dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(repo_root.join(&inputs_rel), &inputs_dst)?;

    let base_bwrap = |cmd: &mut Command| {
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
        .arg(lab.path().join("tmp"))
        .args(["/tmp", "--ro-bind"])
        .arg(&recorder)
        .args(["/runtime/rust-anything", "--ro-bind"])
        .arg(&driver)
        .args(["/runtime/driver", "--bind"])
        .arg(&recording)
        .args([
            "/lab/recording",
            "--chdir",
            "/lab/recording",
            "--setenv",
            "PATH",
            "/runtime:/usr/bin",
            "--setenv",
            "HOME",
            "/tmp/home",
            "--setenv",
            "SCARLETT_PARITY_LOCAL_GIT",
            "yes",
            "--setenv",
            "SCARLETT_PARITY_FEEDER",
            "yes",
        ]);
    };

    let mut rec_cmd = Command::new("bwrap");
    base_bwrap(&mut rec_cmd);
    rec_cmd
        .arg("--ro-bind")
        .arg(&node)
        .arg("/runtime/node")
        .arg("--ro-bind")
        .arg(lab.path().join("source"))
        .arg("/lab/source")
        .args([
            "--",
            "/runtime/rust-anything",
            "app",
            "record",
            ".",
            "--name",
            entry,
            "--inputs",
            &format!("/lab/source/rust/parity/{worker}-worker-inputs.jsonl"),
            "--normalize",
            "timestamps",
            "--timeout",
            "10",
            "--",
            "/runtime/driver",
            "--oracle",
            "/runtime/node",
            &format!("/lab/source/scripts/{entry}.ts"),
        ]);
    let st1 = rec_cmd.status()?;
    if !st1.success() {
        return Err(SupportError::new(
            st1.code().unwrap_or(1),
            "worker oracle record failed",
        ));
    }

    let mut rep_cmd = Command::new("bwrap");
    base_bwrap(&mut rep_cmd);
    rep_cmd
        .arg("--ro-bind")
        .arg(&node)
        .arg("/runtime/node")
        .arg("--ro-bind")
        .arg(lab.path().join("source"))
        .arg("/lab/source")
        .args(["--", "/runtime/rust-anything", "app", "replay", "."]);
    let st2 = rep_cmd.status()?;
    if !st2.success() {
        return Err(SupportError::new(
            st2.code().unwrap_or(1),
            "worker oracle replay failed",
        ));
    }

    if let Some(ref cand) = candidate {
        let no_node = lab.path().join("no-node");
        fs::write(&no_node, b"")?;
        fs::set_permissions(&no_node, fs::Permissions::from_mode(0o000))?;
        let mut cand_cmd = Command::new("bwrap");
        base_bwrap(&mut cand_cmd);
        for sys_node in ["/usr/bin/node", "/usr/bin/nodejs"] {
            if is_executable(Path::new(sys_node)) {
                cand_cmd.arg("--ro-bind").arg(&no_node).arg(sys_node);
            }
        }
        cand_cmd
            .arg("--ro-bind")
            .arg(cand)
            .arg("/runtime/worker-candidate")
            .args([
                "--",
                "/runtime/rust-anything",
                "app",
                "replay",
                ".",
                "--build",
                "/runtime/driver /runtime/worker-candidate",
            ]);
        let st3 = cand_cmd.status()?;
        if !st3.success() {
            return Err(SupportError::new(
                st3.code().unwrap_or(1),
                "native worker candidate replay failed",
            ));
        }
    }

    let artifact_root = env::var("TARGET_REAPER_ARTIFACT_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| SupportError::fail("missing scratch evidence directory"))?;
    let evidence = make_temp_dir_in(Path::new(&artifact_root), &format!("{worker}-parity"))?;
    copy_dir_all(
        &recording.join("rust/app-cases"),
        &evidence.join("app-cases"),
    )?;
    Ok(evidence)
}
