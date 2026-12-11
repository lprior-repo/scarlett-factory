#![allow(clippy::expect_used)]
//! `NODE_DEBUG` from the app's environment reaches Node's debuglog, which writes to stderr with Node's
//! line format. The case runs in a child process whose environment sets `NODE_DEBUG=timer`, and the
//! parent compares the child's stderr with what Node 24.14.0 prints for `setTimeout(() => {}, 1)`.

use std::fs;
use std::process::Command;
use std::time::Duration;

use mastra_settings::plugin_driver::shutdown;
use mastra_settings::plugin_modules::load_plugin;
use mastra_settings::plugin_url::file_href;
use serde_json::json;

const CHILD_ENV: &str = "MASTRA_NODE_DEBUG_CHILD";

#[test]
fn node_debug_env_matches_node_24_14() {
    if std::env::var_os(CHILD_ENV).is_some() {
        let dir =
            std::env::temp_dir().join(format!("mastra-settings-node-debug-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let entry = dir.join("entry.mjs");
        fs::write(
            &entry,
            "setTimeout(() => {}, 1);\n\
             export default { id: \"oracle\", instructions: \"done\" };\n",
        )
        .expect("entry");
        let input = json!({
            "record": { "id": "oracle", "scope": "project", "config": {} },
            "entryPath": file_href(&entry),
            "pluginDir": dir.to_string_lossy(),
            "projectRoot": dir.to_string_lossy(),
            "skillPaths": [],
            "commandPaths": [],
        });
        let outcome = load_plugin(&input.to_string()).expect("load");
        // The app keeps its plugin loop running after the load; the timer fires there.
        std::thread::sleep(Duration::from_millis(50));
        shutdown();
        let _ = fs::remove_dir_all(&dir);
        assert!(
            outcome.contains("\"active\""),
            "load did not activate: {outcome}"
        );
        return;
    }
    let exe = std::env::current_exe().expect("test binary");
    let output = Command::new(exe)
        .args([
            "--exact",
            "node_debug_env_matches_node_24_14",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .env("NODE_DEBUG", "timer")
        .output()
        .expect("spawn child");
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Node 24.14.0 prints these four lines, `TIMER <pid>: <message>`, for the program above. The pid differs
    // per run, and the `process timer lists` count is the loop's clock reading.
    let expected = [
        "no 1 list was found in insert, creating a new one",
        "process timer lists N",
        "timeout callback 1",
        "1 list empty",
    ];
    let got: Vec<String> = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("TIMER "))
        .map(|rest| {
            let (pid, msg) = rest
                .split_once(": ")
                .expect("TIMER line has a pid and message");
            assert!(
                pid.parse::<u32>().is_ok(),
                "pid field is not a number: {rest}"
            );
            if msg.starts_with("process timer lists ") {
                "process timer lists N".to_string()
            } else {
                msg.to_string()
            }
        })
        .collect();
    assert_eq!(got, expected, "stderr differs from Node 24.14.0: {stderr}");
}
