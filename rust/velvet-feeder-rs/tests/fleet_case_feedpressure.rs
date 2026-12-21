use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "support/factory_fixture.rs"]
mod factory_fixture;

use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT_ID: &str = "25f2524e-439f-4a78-b524-c13801228534";
const READY: &str = r#"[
    {"id":"vb-a001","title":"First queued task","description":"First","priority":1,"issue_type":"task","status":"open","created_at":"2026-01-01T00:00:00Z"},
    {"id":"vb-a002","title":"Second queued task","description":"Second","priority":2,"issue_type":"task","status":"open","created_at":"2026-01-02T00:00:00Z"},
    {"id":"vb-a003","title":"Third queued task","description":"Third","priority":3,"issue_type":"task","status":"open","created_at":"2026-01-03T00:00:00Z"},
    {"id":"vb-a004","title":"Fourth queued task","description":"Fourth","priority":4,"issue_type":"task","status":"open","created_at":"2026-01-04T00:00:00Z"}
]"#;

struct ScratchHome(PathBuf);

impl ScratchHome {
    fn new() -> Result<Self, std::io::Error> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).map_err(std::io::Error::other)?.as_nanos();
        let root = std::env::temp_dir().join(format!("velvet-feedpressure-{}-{nonce}", std::process::id()));
        fs::create_dir_all(root.join("bin"))?;
        fs::create_dir_all(root.join("checkout"))?;
        fs::create_dir_all(root.join("workspace"))?;
        Ok(Self(root))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn configure(home: &ScratchHome, project_prefix: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let root = home.path();
    let config_path = root.join(format!("fleet-{}.json", project_prefix.replace('-', "_")));
    let config = json!({
        "active": true,
        "policy": {
            "globalCap": 4,
            "solLowAutoRatio": 99,
            "budgets": {"builds": 4, "gpuSlots": 4, "memoryBytes": 1000000000, "diskBytes": 1000000000}
        },
        "lanes": [{
            "key": "pressure-test",
            "projectId": PROJECT_ID,
            "projectName": "velvet-ballistics",
            "projectPrefix": project_prefix,
            "modelPrefix": "local-5090/",
            "repoId": "fixture-repository",
            "ownerId": "fixture-owner",
            "owner": "Lewis",
            "actor": "scarlett-factory",
            "workspaceRoot": root.join("workspace"),
            "checkout": root.join("checkout"),
            "stateFile": root.join("state/feeder.json"),
            "gpuSlots": 3,
            "maxActive": 4,
            "maxParked": 1,
            "pressure": {"lowDiskBytes": 1, "lowMemoryBytes": 1, "sampleIntervalSecs": 5, "maxAgeSecs": 15},
            "routes": [{
                "role": "implementer",
                "provider": "ai-deals",
                "model": "auto",
                "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1, "diskBytes": 1}
            }]
        }]
    });
    fs::write(&config_path, serde_json::to_vec(&config)?)?;
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> {log}\nif [ \"$1\" = \"--actor\" ]; then shift 2; fi\ncase \"$1\" in\n  ready) printf '%s\\n' '{ready}';;\n  show)\n    case \"$2\" in\n      vb-a001) printf '%s\\n' '[{{\"id\":\"vb-a001\",\"title\":\"First queued task\",\"description\":\"First\",\"priority\":1,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"scarlett-factory\",\"created_at\":\"2026-01-01T00:00:00Z\"}}]';;\n      vb-a002) printf '%s\\n' '[{{\"id\":\"vb-a002\",\"title\":\"Second queued task\",\"description\":\"Second\",\"priority\":2,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"scarlett-factory\",\"created_at\":\"2026-01-02T00:00:00Z\"}}]';;\n      vb-a003) printf '%s\\n' '[{{\"id\":\"vb-a003\",\"title\":\"Third queued task\",\"description\":\"Third\",\"priority\":3,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"scarlett-factory\",\"created_at\":\"2026-01-03T00:00:00Z\"}}]';;\n      vb-a004) printf '%s\\n' '[{{\"id\":\"vb-a004\",\"title\":\"Fourth queued task\",\"description\":\"Fourth\",\"priority\":4,\"issue_type\":\"task\",\"status\":\"in_progress\",\"assignee\":\"scarlett-factory\",\"created_at\":\"2026-01-04T00:00:00Z\"}}]';;\n      *) printf '%s\\n' '[]';;\n    esac;;\nesac\nexit 0\n",
        log = root.join("bd.log").display(),
        ready = READY.replace('\'', "'\\''")
    );
    let bd = root.join("bin/bd");
    fs::write(&bd, script)?;
    fs::set_permissions(&bd, fs::Permissions::from_mode(0o755))?;
    Ok(config_path)
}

fn active_card(id: &str, stage: &str) -> Value {
    json!({
        "id": format!("card-{id}"),
        "title": format!("[{id}] existing {stage} work"),
        "revision": 1,
        "stages": [stage],
        "stageHistory": []
    })
}

fn configured_prefix_card() -> Value {
    json!({
        "id": "card-ops-vb-prefix",
        "title": "[ops-vb-prefix] configured prefix work",
        "revision": 1,
        "stages": ["intake"],
        "stageHistory": []
    })
}

fn parked_card() -> Value {
    json!({
        "id": "card-vb-parked",
        "title": "[vb-parked] failed execute work",
        "revision": 1,
        "stages": ["execute"],
        "stageHistory": []
    })
}

fn pass(
    home: &ScratchHome,
    config_path: &Path,
    cards: &[Value],
    parked: bool,
) -> Result<Vec<factory_fixture::Request>, Box<dyn std::error::Error>> {
    let server = factory_fixture::FixtureServer::new();
    for card in cards {
        server.add_work_item(card.clone());
    }
    if parked {
        server.add_work_item(parked_card());
        if !home.path().join("reported.json").exists() {
            fs::write(home.path().join("reported.json"), r#"{"reported":{"decision-parked":"2026-01-01T00:00:00Z"}}"#)?;
        }
        server.set_decisions(vec![json!({
            "id": "decision-parked",
            "workItemId": "card-vb-parked",
            "role": "execute",
            "status": "failed",
            "canRetry": false,
            "failureCode": "build_error",
            "lastError": "fixture failure",
            "createdAt": "2026-01-01T00:00:00Z"
        })]);
    }
    if parked && !home.path().join("state/feeder.json").exists() {
        fs::create_dir_all(home.path().join("state"))?;
        fs::copy(home.path().join("reported.json"), home.path().join("state/feeder.json"))?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_velvet-feeder"))
        .args(["feed", "--once"])
        .env_clear()
        .env("HOME", home.path())
        .env("PATH", format!("{}:/usr/bin:/bin", home.path().join("bin").display()))
        .env("FACTORY_URL", server.url())
        .env("SCARLETT_FLEET_CONFIG", config_path)
        .current_dir(home.path().join("checkout"))
        .output()?;
    assert!(
        output.status.success(),
        "feeder failed; stdout: {}; stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(server.requests())
}

fn dispatched_ids(requests: &[factory_fixture::Request]) -> Vec<String> {
    requests
        .iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/work-items"))
        .filter_map(|request| {
            request
                .body
                .as_ref()?
                .get("externalSource")?
                .get("externalId")?
                .as_str()?
                .strip_prefix("beads:")
                .map(str::to_owned)
        })
        .collect()
}

fn check_caps(
    requests: &[factory_fixture::Request],
    initial_gpu_cards: usize,
    initial_active_cards: usize,
    expected_dispatches: &[&str],
) {
    assert_eq!(
        dispatched_ids(requests),
        expected_dispatches,
        "unexpected backlog refill or priority order"
    );
    assert!(initial_gpu_cards + expected_dispatches.len() <= 3, "GPU-slot cap exceeded across this pass");
    assert!(initial_active_cards + expected_dispatches.len() <= 4, "active-card cap exceeded across this pass");
    let transitioned = requests
        .iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/transition"))
        .count();
    assert_eq!(transitioned, expected_dispatches.len(), "every created task must be dispatched exactly once");
    let created_titles: Vec<_> = requests
        .iter()
        .filter(|request| request.method == "POST" && request.path.ends_with("/work-items"))
        .filter_map(|request| request.body.as_ref()?.get("title")?.as_str())
        .collect();
    let expected_titles: Vec<_> = expected_dispatches
        .iter()
        .map(|id| match *id {
            "vb-a001" => "[vb-a001] First queued task",
            "vb-a002" => "[vb-a002] Second queued task",
            "vb-a003" => "[vb-a003] Third queued task",
            "vb-a004" => "[vb-a004] Fourth queued task",
            _ => "unrecognized expected task",
        })
        .collect();
    assert_eq!(created_titles, expected_titles, "dispatched bead must match FIFO backlog priority");
}

#[test]
fn parked_pressure_suppresses_refill_then_refills_within_gpu_and_active_caps() -> TestResult {
    let home = ScratchHome::new()?;
    let config_path = configure(&home, "vb-")?;

    let parked_threshold = vec![
        active_card("vb-running", "execute"),
        active_card("vb-review1", "review"),
        active_card("vb-review2", "pr-review"),
    ];
    let alternate_home = ScratchHome::new()?;
    let alternate_prefix_config = configure(&alternate_home, "ops-")?;
    let prefixed = pass(&alternate_home, &alternate_prefix_config, &[configured_prefix_card()], false)?;
    assert!(prefixed.iter().any(|request| {
        request.method == "POST"
            && request.path.ends_with("/card-ops-vb-prefix/transition")
    }), "configured project prefix must identify existing work items for intake progression");

    let requests = pass(&home, &config_path, &parked_threshold, true)?;
    check_caps(&requests, 1, 3, &[]);
    let restart_pressure = vec![active_card("vb-review1", "review")];
    let restarted_parked = pass(&home, &config_path, &restart_pressure, true)?;
    assert!(dispatched_ids(&restarted_parked).is_empty(),
        "a persisted report keyed by decision id must keep its work item parked across restart");


    let below_parked_threshold = vec![
        active_card("vb-running", "execute"),
        active_card("vb-review1", "review"),
        active_card("vb-review2", "pr-review"),
        active_card("vb-parked", "done"),
    ];
    let requests = pass(&home, &config_path, &below_parked_threshold, false)?;
    check_caps(&requests, 1, 3, &["vb-a001"]);

    let active_limit_reached = vec![
        active_card("vb-running", "execute"),
        active_card("vb-review1", "review"),
        active_card("vb-review2", "pr-review"),
        active_card("vb-parked", "done"),
        active_card("vb-a001", "planning"),
    ];
    let requests = pass(&home, &config_path, &active_limit_reached, false)?;
    check_caps(&requests, 2, 4, &[]);

    let capacity_reopens = vec![
        active_card("vb-running", "execute"),
        active_card("vb-review1", "review"),
        active_card("vb-review2", "done"),
        active_card("vb-parked", "done"),
        active_card("vb-a001", "planning"),
    ];
    let requests = pass(&home, &config_path, &capacity_reopens, false)?;
    check_caps(&requests, 2, 3, &["vb-a002"]);

    let gpu_limit_reached = vec![
        active_card("vb-running", "execute"),
        active_card("vb-gpu2", "execute"),
        active_card("vb-gpu3", "execute"),
    ];
    let requests = pass(&home, &config_path, &gpu_limit_reached, false)?;
    check_caps(&requests, 3, 3, &[]);

    let both_limits_reached = vec![
        active_card("vb-running", "execute"),
        active_card("vb-review1", "review"),
        active_card("vb-review2", "done"),
        active_card("vb-parked", "done"),
        active_card("vb-a001", "planning"),
        active_card("vb-a002", "planning"),
    ];
    let requests = pass(&home, &config_path, &both_limits_reached, false)?;
    check_caps(&requests, 3, 4, &[]);
    Ok(())
}
