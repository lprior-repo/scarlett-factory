use super::*;

pub(super) async fn run_with_provider(base: &str, key: &str) -> TestResult {
    let name = std::thread::current()
        .name()
        .ok_or("unnamed contract")?
        .to_owned();
    let output = timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &name, "--nocapture"])
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").ok_or("missing PostgreSQL tool path")?,
            )
            .env("SCARLETT_LOOPBACK_CONTRACT", &name)
            .env("OPENAI_API_KEY", key)
            .env("OPENAI_BASE_URL", base)
            .env("SCARLETT_TURN_PROVIDER_URL", base)
            .env("SCARLETT_TURN_PROVIDER_KEY", key)
            .env("SCARLETT_TURN_MODEL", "openai/gentitle-test-model")
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true")
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "provider child exited with {}\nstderr:\n{stderr}\nstdout:\n{stdout}",
        output.status
    );
    eprint!("{stderr}");
    Ok(())
}
