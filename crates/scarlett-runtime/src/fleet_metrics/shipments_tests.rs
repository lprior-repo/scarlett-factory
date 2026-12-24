use std::fs;

use serde_json::json;
use tempfile::tempdir;

use super::verified_shipments_in_window;
use crate::fleet_config::FleetConfig;

fn config(root: &std::path::Path, state: &std::path::Path) -> serde_json::Value {
    json!({
        "active": true,
        "policy": {"globalCap": 4, "solLowAutoRatio": 99,
            "budgets": {"builds": 8, "gpuSlots": 4, "memoryBytes": 9000, "diskBytes": 9000}},
        "lanes": [{
            "key": "lane", "projectId": "p1", "projectName": "Project One",
            "projectPrefix": "P", "modelPrefix": "ai-deals/auto", "repoId": "repo1",
            "ownerId": "owner1", "owner": "Owner", "workspaceRoot": root,
            "checkout": root, "stateFile": state, "gpuSlots": 2, "maxActive": 4,
            "maxParked": 4,
            "pressure": {"lowDiskBytes": 100, "lowMemoryBytes": 200,
                "sampleIntervalSecs": 5, "maxAgeSecs": 15},
            "publication": {"target": "owner/repo", "base": "main"},
            "routes": [{"role": "implementer", "provider": "ai-deals", "model": "auto",
                "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1000, "diskBytes": 2000}}]
        }]
    })
}

fn receipt(sha: &str) -> serde_json::Value {
    json!({
        "mergeSha": sha, "target": "owner/repo", "base": "main",
        "baseSha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "pullRequest": "42", "headSha": "cccccccccccccccccccccccccccccccccccccccc",
        "verifiedAt": "2026-12-20T12:00:00.000Z", "laneKey": "lane",
        "projectId": "p1", "ownerId": "owner1"
    })
}

fn configured_lane() -> (tempfile::TempDir, FleetConfig, std::path::PathBuf) {
    let temp = tempdir().expect("temporary root");
    let root = temp.path().join("workspace");
    fs::create_dir(&root).expect("workspace directory");
    let state = root.join("state.json");
    let config_path = temp.path().join("fleet.json");
    fs::write(&config_path, config(&root, &state).to_string()).expect("config file");
    let config = FleetConfig::load(&config_path).expect("valid config");
    (temp, config, state.with_extension("merge.json"))
}

#[test]
fn counts_only_verified_receipts_in_the_requested_window() {
    let (_temp, config, receipt_path) = configured_lane();
    let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    fs::write(
        &receipt_path,
        json!({"verifiedMerges": {(sha): receipt(sha)}}).to_string(),
    )
    .expect("receipt file");

    let metrics = verified_shipments_in_window(Some(&config), 1_797_768_000_000, 60_000)
        .expect("complete receipt state");
    assert_eq!(metrics.verified_shipments, 1);
    assert_eq!(metrics.verified_shipments_per_minute, 1.0);
    let outside_window = verified_shipments_in_window(Some(&config), 1_797_768_002_000, 1_000)
        .expect("complete receipt state");
    assert_eq!(outside_window.verified_shipments, 0);
}

#[test]
fn empty_receipt_state_requires_a_coverage_marker() {
    let (_temp, config, path) = configured_lane();
    fs::write(&path, json!({"verifiedMerges": {}}).to_string()).expect("empty receipt state");
    assert_eq!(
        verified_shipments_in_window(Some(&config), 1_797_768_000_000, 60_000),
        None
    );

    fs::write(
        &path,
        json!({
            "verifiedMerges": {}, "verifiedMergesThrough": "2026-12-20T11:00:00.000Z"
        })
        .to_string(),
    )
    .expect("covered empty receipt state");
    let metrics = verified_shipments_in_window(Some(&config), 1_797_768_000_000, 60_000)
        .expect("coverage marker proves empty window");
    assert_eq!(metrics.verified_shipments, 0);

    fs::write(
        &path,
        json!({
            "verifiedMerges": {}, "verifiedMergesThrough": "2026-12-20T12:00:00.000Z"
        })
        .to_string(),
    )
    .expect("inclusive window boundary marker");
    assert_eq!(
        verified_shipments_in_window(Some(&config), 1_797_768_000_000, 60_000),
        None
    );
}

#[test]
fn equal_coverage_marker_is_incomplete_for_inclusive_window_start() {
    let (_temp, config, path) = configured_lane();
    fs::write(
        &path,
        json!({
            "verifiedMerges": {}, "verifiedMergesThrough": "2026-12-20T12:00:00.000Z"
        })
        .to_string(),
    )
    .expect("receipt state");
    assert_eq!(
        verified_shipments_in_window(Some(&config), 1_797_768_000_000, 60_000),
        None
    );
}

#[test]
fn mismatched_receipt_is_unknown() {
    let (_temp, config, path) = configured_lane();
    let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut entry = receipt(sha);
    entry["target"] = json!("other/repo");
    fs::write(&path, json!({"verifiedMerges": {(sha): entry}}).to_string()).expect("receipt file");
    assert_eq!(
        verified_shipments_in_window(Some(&config), 1_797_768_000_000, 60_000),
        None
    );
}
