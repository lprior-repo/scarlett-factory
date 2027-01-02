use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use crate::cluster::{self, Cluster, Spec, Storage, lab_port, require_tool};
use crate::error::{BenchError, Result};

const PROFILES: [&str; 2] = ["release", "production"];
const UNLIMITED_US: &str = "1000000000";
const REPORT_LINES: usize = 80;
const STATEMENTS_SQL: &str = "SELECT round((total_exec_time + total_plan_time)::numeric, 1) AS total_ms, calls, plans, round((total_plan_time / greatest(plans, 1))::numeric, 4) AS plan_ms_each, round((total_exec_time / greatest(calls, 1))::numeric, 4) AS exec_ms_each, round(shared_blks_hit::numeric / greatest(calls, 1), 1) AS hit_each, round(wal_bytes::numeric / greatest(calls, 1)) AS wal_bytes_each, left(regexp_replace(query, '\\s+', ' ', 'g'), 70) AS statement FROM pg_stat_statements WHERE query NOT LIKE '%pg_stat_statements%' ORDER BY total_exec_time + total_plan_time DESC LIMIT 12";
const WAL_SQL: &str = "SELECT context, writes, round(write_time::numeric, 1) AS write_ms, fsyncs, round(fsync_time::numeric, 1) AS fsync_ms FROM pg_stat_io WHERE object = 'wal' AND (writes > 0 OR fsyncs > 0)";

fn usage(message: &str) -> BenchError {
    BenchError::Usage(String::from(message))
}

fn target_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| usage("executable is not inside a cargo target directory"))
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn build(profile: &str) -> Result<()> {
    let cargo = match std::env::var_os("SCARLETT_CARGO") {
        Some(path) => path,
        None => "cargo".into(),
    };
    let status = Command::new(cargo)
        .current_dir(workspace_root())
        .args(["build", "--locked", "-j", "4", "--profile", profile])
        .args([
            "-p",
            "scarlett-latency",
            "-p",
            "scarlett-server",
            "--bin",
            "scarlett-latency",
            "--bin",
            "dev",
        ])
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(BenchError::Prerequisite(format!(
            "cargo build --profile {profile} failed"
        )))
    }
}

fn check_profile(profile: &str) -> Result<()> {
    if PROFILES.contains(&profile) {
        Ok(())
    } else {
        Err(usage("--profile must be release, production or both"))
    }
}

struct Bench {
    storage: Storage,
    profiles: Vec<String>,
    forward: Vec<String>,
}

fn parse_bench(args: &[String]) -> Result<Bench> {
    let (storage, flags) = args
        .split_first()
        .ok_or_else(|| usage("bench needs tmpfs or disk"))?;
    let storage = Storage::parse(storage)?;
    let mut profiles = PROFILES
        .iter()
        .map(|name| String::from(*name))
        .collect::<Vec<_>>();
    let mut forward = Vec::new();
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        let value = flags
            .next()
            .ok_or_else(|| BenchError::Usage(format!("{flag} needs a value")))?;
        match (flag.as_str(), value.as_str()) {
            ("--profile", "both") => {}
            ("--profile", single) => {
                check_profile(single)?;
                profiles = vec![String::from(single)];
            }
            ("--storage" | "--sync-dir" | "--database-url" | "--server-bin", _) => {
                return Err(BenchError::Usage(format!("{flag} is chosen by the tool")));
            }
            _ => forward.extend([String::from(flag.as_str()), String::from(value.as_str())]),
        }
    }
    if profiles.len() != 1
        && forward.chunks_exact(2).any(|pair| {
            matches!(
                pair.first().map(String::as_str),
                Some("--baseline" | "--save-baseline")
            )
        })
    {
        return Err(usage("a saved baseline requires a single --profile"));
    }
    Ok(Bench {
        storage,
        profiles,
        forward,
    })
}

fn exit_code(status: std::process::ExitStatus) -> u8 {
    status
        .code()
        .map_or(2, |code| u8::try_from(code).map_or(2, |byte| byte))
}

fn wait_registered(child: &mut Child) -> Result<std::process::ExitStatus> {
    let pid = child.id();
    cluster::register_pid(pid);
    let waited = child.wait();
    if waited.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    cluster::unregister_pid(pid);
    waited.map_err(Into::into)
}

fn measure_command(binary: &Path, profile: &str, storage: Storage, cluster: &Cluster) -> Command {
    let dir = binary.parent().map_or_else(PathBuf::new, PathBuf::from);
    let mut command = Command::new(binary);
    command
        .arg("measure")
        .args(["--profile", profile, "--storage", storage.label()])
        .arg("--sync-dir")
        .arg(cluster.work())
        .arg("--server-bin")
        .arg(dir.join("dev"))
        .arg("--database-url")
        .arg(cluster.url())
        .env(cluster::IDENTITY_ENV, cluster.identity())
        .env(cluster::URL_ENV, cluster.url())
        .env_remove("DATABASE_URL");
    command
}

pub fn bench(args: &[String]) -> Result<u8> {
    let bench = parse_bench(args)?;
    let port = lab_port()?;
    let mut worst = 0_u8;
    for profile in &bench.profiles {
        build(profile)?;
        let spec = Spec {
            storage: bench.storage,
            port,
            target_dir: target_dir()?,
            perf_out: None,
        };
        let cluster = Cluster::start(&spec, false)?;
        eprintln!(
            "profile={profile} storage={} device={} fsync=on synchronous_commit=on full_page_writes=on",
            bench.storage.label(),
            cluster.device()?
        );
        let binary = target_dir()?.join(profile).join("scarlett-latency");
        let mut child = measure_command(&binary, profile, bench.storage, &cluster)
            .args(&bench.forward)
            .spawn()?;
        let status = wait_registered(&mut child)?;
        worst = worst.max(exit_code(status));
    }
    Ok(worst)
}

struct Profile {
    storage: Storage,
    operation: String,
    profile: String,
    scale: String,
}

fn parse_profile(args: &[String]) -> Result<Profile> {
    let [storage, operation, flags @ ..] = args else {
        return Err(usage("profile needs tmpfs|disk and an operation name"));
    };
    let mut profile = Profile {
        storage: Storage::parse(storage)?,
        operation: String::from(operation.as_str()),
        profile: String::from("release"),
        scale: String::from("20"),
    };
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        let value = flags
            .next()
            .ok_or_else(|| BenchError::Usage(format!("{flag} needs a value")))?;
        match flag.as_str() {
            "--profile" => {
                check_profile(value)?;
                profile.profile = String::from(value.as_str());
            }
            "--scale-percent" => profile.scale = String::from(value.as_str()),
            other => return Err(BenchError::Usage(format!("unknown flag {other}"))),
        }
    }
    Ok(profile)
}

fn write_query(cluster: &Cluster, sql: &str, path: &Path) -> Result<()> {
    let output = Command::new("psql")
        .args(["-XAq", "-F", " | ", "-h", "127.0.0.1", "-p"])
        .arg(cluster.port().to_string())
        .args(["-U", "scarlett", "-d", "postgres", "-c", sql])
        .output()?;
    if !output.status.success() {
        return Err(BenchError::Engine(format!(
            "psql failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    std::fs::write(path, output.stdout)?;
    Ok(())
}

fn write_perf_report(data: &Path, sort: &str, path: &Path) -> Result<()> {
    let output = Command::new("perf")
        .args(["report", "-i"])
        .arg(data)
        .args(["--no-children", "--sort", sort, "--stdio"])
        .output()?;
    if !output.status.success() {
        return Err(BenchError::Engine(format!(
            "perf report failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let head: Vec<&str> = text.lines().take(REPORT_LINES).collect();
    std::fs::write(path, head.join("\n"))?;
    Ok(())
}

pub fn profile(args: &[String]) -> Result<u8> {
    let request = parse_profile(args)?;
    require_tool("perf")?;
    let port = lab_port()?;
    build(&request.profile)?;
    let root = match std::env::var_os("LATENCY_PROFILE_OUT") {
        Some(path) => PathBuf::from(path),
        None => crate::server::work_root()?.join("latency-profile"),
    };
    let out = root.join(format!(
        "{}-{}-{}",
        request.profile,
        request.storage.label(),
        request.operation
    ));
    std::fs::create_dir_all(&out)?;
    let spec = Spec {
        storage: request.storage,
        port,
        target_dir: target_dir()?,
        perf_out: Some(PathBuf::from(&out)),
    };
    let mut cluster = Cluster::start(&spec, true)?;
    cluster.psql("CREATE EXTENSION pg_stat_statements")?;
    let binary = target_dir()?
        .join(&request.profile)
        .join("scarlett-latency");
    let result = std::fs::File::create(out.join("result.txt"))?;
    let errors = std::fs::File::create(out.join("bench.err"))?;
    let mut inner = measure_command(&binary, &request.profile, request.storage, &cluster);
    inner.args([
        "--only",
        &request.operation,
        "--scale-percent",
        &request.scale,
        "--limit-us",
        UNLIMITED_US,
    ]);
    let mut child = under_perf(&inner, &out.join("bench.data"))
        .stdout(result)
        .stderr(errors)
        .spawn()?;
    let status = wait_registered(&mut child)?;
    let code = exit_code(status);
    let later = (|| -> Result<()> {
        write_query(&cluster, STATEMENTS_SQL, &out.join("statements.txt"))?;
        write_query(&cluster, WAL_SQL, &out.join("wal.txt"))?;
        std::fs::copy(
            cluster.work().join("postgres.log"),
            out.join("postgres.log"),
        )?;
        cluster.stop();
        write_perf_report(
            &out.join("bench.data"),
            "dso,sym",
            &out.join("bench-report.txt"),
        )?;
        write_perf_report(
            &out.join("postgres.data"),
            "comm,dso,sym",
            &out.join("postgres-report.txt"),
        )?;
        Ok(())
    })();
    if let Err(error) = later {
        eprintln!("{error}");
        if code != 0 {
            return Ok(code);
        }
        return Err(error);
    }
    eprintln!("profile output in {}", out.display());
    Ok(code)
}

fn under_perf(inner: &Command, data: &Path) -> Command {
    let mut perf = Command::new("perf");
    perf.args(["record", "-q", "-F", "1999", "-e", "cpu-clock:u", "-o"])
        .arg(data)
        .arg("--")
        .arg(inner.get_program())
        .args(inner.get_args());
    for (key, value) in inner.get_envs() {
        if let Some(value) = value {
            perf.env(key, value);
        }
    }
    perf
}
