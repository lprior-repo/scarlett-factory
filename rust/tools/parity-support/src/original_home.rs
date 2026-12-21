use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::util::{Result, SupportError, http_request, make_temp_dir};

pub const ORIGINAL_READY_SECONDS: u64 = 120;

pub fn original_home() -> Result<PathBuf> {
    Ok(make_temp_dir("original-home")?)
}

pub fn copy_factory_index(root: &Path, dest: &Path) -> Result<()> {
    let primary = root.join("src/scarlett/public/factory/index.html");
    let source = if primary.is_file() {
        primary
    } else {
        root.join("node_modules/scarlett/dist/factory/index.html")
    };
    if !source.is_file() {
        return Err(SupportError::fail(format!(
            "factory index.html not found under {}",
            root.display()
        )));
    }
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::copy(&source, dest)?;
    Ok(())
}

pub fn record_original_http(
    recorder: &Path,
    lab: &Path,
    recording: &Path,
    name: &str,
    inputs: &Path,
    extra_env: &[String],
) -> Result<()> {
    let home =
        env::var("ORIGINAL_HOME").map_err(|_| SupportError::fail("ORIGINAL_HOME must be set"))?;
    let mut cmd = Command::new(recorder);
    cmd.args([
        "app",
        "record",
        &recording.to_string_lossy(),
        "--name",
        name,
        "--http",
        "--no-traps",
        "--inputs",
        &inputs.to_string_lossy(),
        "--ready",
        "GET /health",
        "--ready-timeout",
        &ORIGINAL_READY_SECONDS.to_string(),
        "--",
        "env",
    ]);
    cmd.args(extra_env);
    cmd.arg(format!("HOME={home}"));
    cmd.arg("SCARLETT_AUTO_REFRESH_PROVIDERS=false");
    cmd.args(["npm", "--prefix", &lab.to_string_lossy(), "run", "dev"]);
    let status = cmd.status()?;
    if !status.success() {
        return Err(SupportError::new(
            status.code().unwrap_or(1),
            "record_original_http failed",
        ));
    }
    Ok(())
}

pub fn start_replay_server(
    log_path: &Path,
    base_url: &str,
    lab: Option<&Path>,
    cmd_args: &[String],
) -> Result<u32> {
    let port = base_url
        .rsplit_once(':')
        .map(|(_, p)| p.split('/').next().unwrap_or(p))
        .ok_or_else(|| SupportError::fail(format!("invalid base URL: {base_url}")))?;
    let (attempts, args): (usize, Vec<String>) = if cmd_args.is_empty() {
        let home = env::var("ORIGINAL_HOME")
            .map_err(|_| SupportError::fail("ORIGINAL_HOME must be set"))?;
        let lab_dir = lab.ok_or_else(|| {
            SupportError::fail("lab directory required when no command is specified")
        })?;
        (
            (ORIGINAL_READY_SECONDS as usize) * 10,
            vec![
                "env".to_string(),
                format!("HOME={home}"),
                "SCARLETT_AUTO_REFRESH_PROVIDERS=false".to_string(),
                "npm".to_string(),
                "--prefix".to_string(),
                lab_dir.to_string_lossy().into_owned(),
                "run".to_string(),
                "dev".to_string(),
            ],
        )
    } else {
        (200, cmd_args.to_vec())
    };

    if let Some(parent) = log_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let log_out = File::create(log_path)?;
    let log_err = log_out.try_clone()?;

    let mut child = Command::new("setsid")
        .args(&args)
        .env("PORT", port)
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err))
        .spawn()?;
    let pid = child.id();
    let health_url = format!("{}/health", base_url.trim_end_matches('/'));
    for _ in 0..attempts {
        if let Ok((status, _)) = http_request("GET", &health_url, &[], None, Duration::from_secs(1))
            && (200..400).contains(&status)
        {
            return Ok(pid);
        }
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if let Ok(log_text) = fs::read_to_string(log_path) {
        eprint!("{log_text}");
    }
    Err(SupportError::fail("replay server did not become healthy"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDirGuard;

    #[test]
    fn original_home_creates_unique_directory() {
        let p = original_home().unwrap();
        assert!(p.is_dir());
        let _ = fs::remove_dir_all(&p);
    }

    #[test]
    fn copy_factory_index_prefers_src_and_falls_back_to_node_modules() {
        let dir = TempDirGuard::new("factory-index-test").unwrap();
        let nm = dir.path().join("node_modules/scarlett/dist/factory");
        fs::create_dir_all(&nm).unwrap();
        fs::write(nm.join("index.html"), "from-nm").unwrap();
        let dest = dir.path().join("out/index.html");
        copy_factory_index(dir.path(), &dest).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "from-nm");

        let src = dir.path().join("src/scarlett/public/factory");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("index.html"), "from-src").unwrap();
        copy_factory_index(dir.path(), &dest).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "from-src");
    }
}
