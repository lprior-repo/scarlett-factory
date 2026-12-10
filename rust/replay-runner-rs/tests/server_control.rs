use std::time::Duration;

use replay_runner_rs::effects::{ServerControl, StdServerControl};
use replay_runner_rs::plan::ReplayPlan;

fn marker_running(marker: &str) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        std::fs::read(entry.path().join("cmdline"))
            .map(|bytes| String::from_utf8_lossy(&bytes).contains(marker))
            .unwrap_or(false)
    })
}

async fn wait_for(marker: &str, expected: bool) -> bool {
    for _ in 0..200 {
        if marker_running(marker) == expected {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn stop_kills_the_whole_server_process_group() -> Result<(), Box<dyn std::error::Error>> {
    let script =
        std::env::temp_dir().join(format!("replay-server-control-{}.sh", std::process::id()));
    std::fs::write(&script, "sleep 297\nwait\n")?;
    let marker = script.to_string_lossy().into_owned();
    let plan = ReplayPlan::new(
        String::from("http://127.0.0.1:1"),
        String::from("postgres://unused"),
        vec![String::from("sh"), marker.clone()],
        std::env::temp_dir(),
        String::from("SELECT 1"),
    )?;
    let mut control = StdServerControl::new();
    control.start(&plan).await?;
    assert!(wait_for(&marker, true).await, "server group never started");
    control.stop().await?;
    assert!(
        wait_for("sleep 297", false).await,
        "a group member survived the stop"
    );
    let _ = std::fs::remove_file(&script);
    Ok(())
}
