//! A plugin's ref'd interval keeps firing after its load settles, and `clearInterval` from a later callback
//! stops it, as in Node 24.14.0 (`tests/oracle/generate_node_interval_vectors.mjs`). The case runs in a child
//! process: the parent's stderr lines are compared with Node's, and the child waits for the timers to finish
//! after the load returns, as the long-running app does.

use std::fs;
use std::process::Command;
use std::time::Duration;

use mastra_settings::plugin_driver::shutdown;
use mastra_settings::plugin_modules::load_plugin;
use mastra_settings::plugin_url::file_href;
use serde_json::json;

const CHILD_ENV: &str = "MASTRA_PLUGIN_DRIVER_CHILD";

#[test]
fn interval_keeps_firing_after_load_matches_node_24_14() {
    if std::env::var_os(CHILD_ENV).is_some() {
        let dir =
            std::env::temp_dir().join(format!("mastra-settings-driver-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let entry = dir.join("entry.mjs");
        fs::write(
            &entry,
            "process.stderr.write(\"loaded\\n\");\n\
             setTimeout(() => {\n\
               let n = 0;\n\
               const id = setInterval(() => {\n\
                 n += 1;\n\
                 process.stderr.write(`tick ${n}\\n`);\n\
                 if (n === 3) clearInterval(id);\n\
               }, 10);\n\
             }, 300);\n\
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
        assert!(
            outcome.contains("\"active\""),
            "load did not activate: {outcome}"
        );
        std::thread::sleep(Duration::from_millis(600));
        shutdown();
        let _ = fs::remove_dir_all(&dir);
        return;
    }
    let exe = std::env::current_exe().expect("test binary");
    let output = Command::new(exe)
        .args([
            "--exact",
            "interval_keeps_firing_after_load_matches_node_24_14",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .output()
        .expect("spawn child");
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let got: Vec<&str> = stderr
        .lines()
        .filter(|line| *line == "loaded" || line.starts_with("tick "))
        .collect();
    assert_eq!(
        got,
        ["loaded", "tick 1", "tick 2", "tick 3"],
        "stderr differs from Node 24.14.0: {stderr}"
    );
}
const UNREF_CHILD_ENV: &str = "MASTRA_PLUGIN_DRIVER_UNREF_CHILD";

#[test]
fn unref_interval_does_not_keep_loop_alive_matches_node_24_14() {
    if std::env::var_os(UNREF_CHILD_ENV).is_some() {
        let dir =
            std::env::temp_dir().join(format!("mastra-settings-driver-unref-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let entry = dir.join("entry.mjs");
        fs::write(
            &entry,
            "process.stderr.write(\"loaded\\n\");\n\
             const u = setInterval(() => process.stderr.write(\"unref tick\\n\"), 10);\n\
             u.unref();\n\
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
        assert!(
            outcome.contains("\"active\""),
            "load did not activate: {outcome}"
        );
        std::thread::sleep(Duration::from_millis(200));
        shutdown();
        let _ = fs::remove_dir_all(&dir);
        return;
    }
    let exe = std::env::current_exe().expect("test binary");
    let output = Command::new(exe)
        .args([
            "--exact",
            "unref_interval_does_not_keep_loop_alive_matches_node_24_14",
            "--nocapture",
        ])
        .env(UNREF_CHILD_ENV, "1")
        .output()
        .expect("spawn child");
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let got: Vec<&str> = stderr
        .lines()
        .filter(|line| *line == "loaded" || line.starts_with("unref "))
        .collect();
    // Node 24.14.0 exits once the main module finishes, since the unref'd interval does not hold the loop
    // open, so its 10 ms tick never runs.
    assert_eq!(got, ["loaded"], "stderr differs from Node 24.14.0: {stderr}");
}

const TIMER_FAILURE_ENV: &str = "MASTRA_PLUGIN_DRIVER_TIMER_FAILURE";

/// Loads a plugin whose timer runs `source`, which fails, inside the child process.
fn run_timer_failure(name: &str, source: &str) {
    let dir = std::env::temp_dir().join(format!("mastra-settings-driver-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("temp dir");
    let entry = dir.join("entry.mjs");
    fs::write(
        &entry,
        format!(
            "process.stderr.write(\"loaded\\n\");\n\
             setTimeout(() => {{ {source} }}, 5);\n\
             export default {{ id: \"oracle\", instructions: \"done\" }};\n"
        ),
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
    assert!(outcome.contains("\"active\""), "load did not activate: {outcome}");
    std::thread::sleep(Duration::from_millis(200));
    shutdown();
    let _ = fs::remove_dir_all(&dir);
}

fn spawn_timer_failure_child(case: &str) -> String {
    let exe = std::env::current_exe().expect("test binary");
    let output = Command::new(exe)
        .args(["--exact", "timer_failure_child", "--nocapture"])
        .env(TIMER_FAILURE_ENV, case)
        .output()
        .expect("spawn child");
    assert!(output.status.success(), "child failed: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn timer_failure_child() {
    let Some(case) = std::env::var_os(TIMER_FAILURE_ENV) else {
        return;
    };
    let source = match case.to_string_lossy().as_ref() {
        "rejection" => "Promise.reject(new Error(\"boom-rej\"));",
        "proxy" => "Promise.reject(new Proxy({}, { getPrototypeOf() { process.stderr.write(\"TRAP \"); return Object.prototype; }, get() { process.stderr.write(\"TRAP \"); return undefined; } }));",
        "getter" => "Promise.reject(Object.create({ get constructor() { process.stderr.write(\"TRAP \"); return Object; } }));",
        "proxy-ctor" => "Promise.reject({ constructor: new Proxy(function Foo() {}, { getOwnPropertyDescriptor() { process.stderr.write(\"TRAP \"); return undefined; }, get() { process.stderr.write(\"TRAP \"); return undefined; } }) });",
        "tampered-array" => "Object.prototype.toString = () => \"[object Arguments]\"; Array.isArray = () => false; Function.prototype.toString = () => \"tampered\"; Date.prototype.getTime = () => { throw new Error(\"TRAP\"); }; Promise.reject([1]);",
        "tampered-date" => "Date.prototype.getTime = () => { throw new Error(\"TRAP\"); }; Promise.reject(new Date(0));",
        "shape-plain" => "Promise.reject({});",
        "shape-null" => "Promise.reject(Object.create(null));",
        "shape-class" => "class Foo {} Promise.reject(new Foo());",
        "shape-array" => "Promise.reject([1]);",
        "shape-map" => "Promise.reject(new Map());",
        "shape-date" => "Promise.reject(new Date(0));",
        "shape-own-ctor" => "Promise.reject({ constructor: { name: \"Fake\" } });",
        _ => "throw new Error(\"boom-throw\");",
    };
    run_timer_failure(case.to_string_lossy().as_ref(), source);
}

/// Node 24.14.0 prints an uncaught timer error or unhandled rejection with its `Error: message` and frames;
/// this host drops the plugin instead of exiting, and reports the same text.
#[test]
fn timer_failures_report_error_stack_matches_node_24_14() {
    for (case, message) in [("rejection", "boom-rej"), ("throw", "boom-throw")] {
        let stderr = spawn_timer_failure_child(case);
        assert!(
            stderr.contains(&format!("plugin timer failed: Error: {message}\n    at ")),
            "{case}: report differs from Node 24.14.0: {stderr}"
        );
        assert!(
            !stderr.contains("ERR_UNHANDLED_REJECTION"),
            "{case}: an Error reason must not be wrapped: {stderr}"
        );
    }
}

/// Reporting a rejection with a non-Error reason must not run user code: Proxy traps and prototype getters
/// stay untouched, and the report still names the rejection.
#[test]
fn non_error_rejection_report_runs_no_user_code() {
    for case in ["proxy", "getter", "proxy-ctor"] {
        let stderr = spawn_timer_failure_child(case);
        assert!(stderr.contains("plugin timer failed:"), "{case}: no report: {stderr}");
        assert!(!stderr.contains("TRAP"), "{case}: reporting ran user code: {stderr}");
    }
}

/// V8 names a non-Error reason from its constructor chain by data descriptors only; these are the strings Node
/// 24.14.0 prints for each shape.
#[test]
fn non_error_reason_names_match_node_24_14() {
    for (case, expected) in [
        ("shape-plain", "#<Object>"),
        ("shape-null", "[object Object]"),
        ("shape-class", "#<Foo>"),
        ("shape-array", "[object Array]"),
        ("shape-map", "#<Map>"),
        ("shape-date", "[object Date]"),
        ("shape-own-ctor", "[object Object]"),
        ("proxy-ctor", "[object Object]"),
        ("tampered-array", "[object Array]"),
        ("tampered-date", "[object Date]"),
    ] {
        let stderr = spawn_timer_failure_child(case);
        assert!(stderr.contains(expected), "{case}: expected {expected:?} in: {stderr}");
    }
}
