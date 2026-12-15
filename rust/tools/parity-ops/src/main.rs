mod capture_controller;
mod capture_web;
mod effects;
mod http;
mod json;
mod labs;
mod record;
mod regen;
mod util;

use std::env;
use std::process::ExitCode;

use crate::capture_controller::LabSuite;

pub const PORTED_COMMANDS: &[&str] = &[
    "capture-controller-abort-glm",
    "capture-controller-active-run-glm",
    "capture-controller-goal-view-glm",
    "capture-controller-http",
    "capture-controller-lab",
    "capture-controller-model-select-glm",
    "capture-controller-om-overview-glm",
    "capture-controller-om-read-glm",
    "capture-controller-perm-view-glm",
    "capture-controller-permissions-write-5090",
    "capture-controller-resource-view-glm",
    "capture-controller-state-write-glm",
    "capture-controller-steer",
    "capture-controller-thread-clone-glm",
    "capture-controller-thread-create-glm",
    "capture-controller-thread-owner-glm",
    "capture-controller-thread-switch-glm",
    "capture-controller-tool-suspension-glm",
    "capture-live-controller-http",
    "capture-thread-messages",
    "capture-web-config-providers",
    "capture-web-custom-providers",
    "capture-web-intake-read",
    "capture-web-project-source-control",
    "capture-web-provider-key",
    "capture-web-voice",
    "decision-replay-lab",
    "factory-observer-replay",
    "intake-read-provider-standin",
    "integration-readiness-seed",
    "inventory-mastra-upstream",
    "jira-platform-status-postgres",
    "project-delete-reset",
    "project-patch-effects",
    "provider-check-effects",
    "provider-removal-effects",
    "provider-save-effects",
    "record-factory-intake-route-again-live-rules",
    "record-github-pat",
    "record-gitlab-issue-read",
    "record-gitlab-merge-request-read",
    "record-gitlab-projects",
    "record-gitlab-status",
    "record-gitlab-subscriptions",
    "record-integration-readiness",
    "record-integration-readiness-origin",
    "record-jira-platform-status",
    "record-model-catalog",
    "record-webhook-ingress-original",
    "refresh-factory-provider-registries",
    "regen-factory-mastra-api-scores",
    "regen-factory-status-voice-versions",
    "run-dispatch-turn",
    "run-factory-agent-stream-cancel-native-only",
    "run-rust-anything-app-replay",
    "run-scoped-turn-lab",
    "run-slice-02-replay",
    "run-slice-03-approved-tool",
    "run-ui-native-only-smoke",
    "session-activity-null-ref",
    "slice-turn-lab",
    "work-item-cursor-checks",
];

fn dispatch(cmd: &str, args: &[String]) -> Result<(), String> {
    match cmd {
        "list" => {
            for name in PORTED_COMMANDS {
                println!("{name}");
            }
            Ok(())
        }
        "-h" | "--help" | "help" => {
            println!(
                "parity-ops: std-only Rust parity operations tool ({} commands)",
                PORTED_COMMANDS.len()
            );
            println!("Usage: parity-ops <command> [args...]");
            println!("Run 'parity-ops list' to view all commands.");
            Ok(())
        }
        "capture-controller-http" => capture_controller::cmd_capture_controller_http(args),
        "capture-controller-lab" => capture_controller::cmd_capture_controller_lab(args),
        "capture-controller-abort-glm" => {
            capture_controller::cmd_thin_glm_suite(LabSuite::Abort, args)
        }
        "capture-controller-active-run-glm" => {
            capture_controller::cmd_thin_glm_suite(LabSuite::ActiveRun, args)
        }
        "capture-controller-goal-view-glm" => {
            capture_controller::cmd_thin_glm_suite(LabSuite::GoalView, args)
        }
        "capture-controller-model-select-glm" => {
            capture_controller::cmd_thin_glm_suite(LabSuite::ModelSelect, args)
        }
        "capture-controller-om-overview-glm" => {
            capture_controller::cmd_thin_glm_suite(LabSuite::OmOverview, args)
        }
        "capture-controller-om-read-glm" => {
            capture_controller::cmd_thin_glm_suite(LabSuite::OmRead, args)
        }
        "capture-controller-resource-view-glm" => {
            capture_controller::cmd_thin_glm_suite(LabSuite::ResourceView, args)
        }
        "capture-controller-thread-owner-glm" => {
            capture_controller::cmd_thin_glm_suite(LabSuite::ThreadOwner, args)
        }
        "capture-controller-thread-switch-glm" => {
            capture_controller::cmd_thin_glm_suite(LabSuite::ThreadSwitch, args)
        }
        "capture-controller-perm-view-glm" => {
            capture_controller::cmd_capture_controller_perm_view_glm(args)
        }
        "capture-controller-permissions-write-5090" => {
            capture_controller::cmd_capture_controller_permissions_write_5090(args)
        }
        "capture-controller-state-write-glm" => {
            capture_controller::cmd_capture_controller_state_write_glm(args)
        }
        "capture-controller-steer" => capture_controller::cmd_capture_controller_steer(args),
        "capture-controller-thread-clone-glm" => {
            capture_controller::cmd_capture_controller_thread_clone_glm(args)
        }
        "capture-controller-thread-create-glm" => {
            capture_controller::cmd_capture_controller_thread_create_glm(args)
        }
        "capture-controller-tool-suspension-glm" => {
            capture_controller::cmd_capture_controller_tool_suspension_glm(args)
        }
        "capture-live-controller-http" => {
            capture_controller::cmd_capture_live_controller_http(args)
        }
        "capture-thread-messages" => capture_controller::cmd_capture_thread_messages(args),
        "capture-web-config-providers" => capture_web::cmd_capture_web_config_providers(args),
        "capture-web-custom-providers" => capture_web::cmd_capture_web_custom_providers(args),
        "capture-web-intake-read" => capture_web::cmd_capture_web_intake_read(args),
        "capture-web-project-source-control" => {
            capture_web::cmd_capture_web_project_source_control(args)
        }
        "capture-web-provider-key" => capture_web::cmd_capture_web_provider_key(args),
        "capture-web-voice" => capture_web::cmd_capture_web_voice(args),
        "intake-read-provider-standin" => capture_web::cmd_intake_read_provider_standin(args),
        "project-delete-reset" => effects::cmd_project_delete_reset(args),
        "project-patch-effects" => effects::cmd_project_patch_effects(args),
        "provider-check-effects" => effects::cmd_provider_check_effects(args),
        "provider-removal-effects" => effects::cmd_provider_removal_effects(args),
        "provider-save-effects" => effects::cmd_provider_save_effects(args),
        "regen-factory-mastra-api-scores" => regen::cmd_regen_factory_mastra_api_scores(args),
        "regen-factory-status-voice-versions" => {
            regen::cmd_regen_factory_status_voice_versions(args)
        }
        "refresh-factory-provider-registries" => {
            regen::cmd_refresh_factory_provider_registries(args)
        }
        "inventory-mastra-upstream" => regen::cmd_inventory_mastra_upstream(args),
        "integration-readiness-seed" => record::cmd_integration_readiness_seed(args),
        "jira-platform-status-postgres" => record::cmd_jira_platform_status_postgres(args),
        "record-webhook-ingress-original" => record::cmd_record_webhook_ingress_original(args),
        "record-integration-readiness" => record::cmd_record_integration_readiness(args),
        "record-integration-readiness-origin" => {
            record::cmd_record_integration_readiness_origin(args)
        }
        "record-jira-platform-status" => record::cmd_record_jira_platform_status(args),
        "record-github-pat" => record::cmd_record_github_pat(args),
        "record-gitlab-issue-read" => record::cmd_record_gitlab_issue_read(args),
        "record-gitlab-merge-request-read" => record::cmd_record_gitlab_merge_request_read(args),
        "record-gitlab-projects" => record::cmd_record_gitlab_projects(args),
        "record-gitlab-status" => record::cmd_record_gitlab_status(args),
        "record-gitlab-subscriptions" => record::cmd_record_gitlab_subscriptions(args),
        "record-model-catalog" => record::cmd_record_model_catalog(args),
        "record-factory-intake-route-again-live-rules" => {
            record::cmd_record_factory_intake_route_again_live_rules(args)
        }
        "decision-replay-lab" => labs::cmd_decision_replay_lab(args),
        "factory-observer-replay" => labs::cmd_factory_observer_replay(args),
        "run-dispatch-turn" => labs::cmd_run_dispatch_turn(args),
        "run-factory-agent-stream-cancel-native-only" => {
            labs::cmd_run_factory_agent_stream_cancel_native_only(args)
        }
        "run-rust-anything-app-replay" => labs::cmd_run_rust_anything_app_replay(args),
        "run-scoped-turn-lab" => labs::cmd_run_scoped_turn_lab(args),
        "run-slice-02-replay" => labs::cmd_run_slice_02_replay(args),
        "run-slice-03-approved-tool" => labs::cmd_run_slice_03_approved_tool(args),
        "run-ui-native-only-smoke" => labs::cmd_run_ui_native_only_smoke(args),
        "session-activity-null-ref" => labs::cmd_session_activity_null_ref(args),
        "slice-turn-lab" => labs::cmd_slice_turn_lab(args),
        "work-item-cursor-checks" => labs::cmd_work_item_cursor_checks(args),
        other => Err(format!("unknown parity-ops command: {other}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        eprintln!("Usage: parity-ops <command> [args...] (run 'parity-ops list' for commands)");
        return ExitCode::from(2);
    };
    match dispatch(cmd, &args[1..]) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashMap};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    use crate::capture_controller::{LabSuite, normalize_uuid_v4_id_field, suite_rows_sql};
    use crate::capture_web::{
        build_web_config_providers_receipt, normalize_custom_provider_json,
        normalize_custom_provider_wire, normalize_source_control_value, standin_handle_request,
    };
    use crate::http::run_capture_controller_http_jsonl;
    use crate::json::{JsonValue, parse_json, parse_jsonl};
    use crate::labs::{
        build_observer_fake_provider_script, build_observer_inputs_jsonl, cursor_etag_suffix,
        fnv1a_32, parse_iso_utc_millis, setup_slice_sandbox, work_item_wire_check,
    };
    use crate::record::{hmac_sha256_hex, parse_integration_readiness_seeds};
    use crate::regen::{
        build_status_voice_versions, canonicalize_scores_registry, extract_openrouter_catalog,
        parse_pnpm_workspace_patterns, resolve_status_voice_node_version, workspace_membership,
    };
    use crate::util::{
        TempDir, check_disposable_db, ensure_no_runtime_env_files, is_uuid_v4,
        normalize_uuids_and_timestamps, parse_loopback_only, sha256_hex,
    };
    use crate::{PORTED_COMMANDS, dispatch};

    #[test]
    fn registry_has_all_62_unique_commands() {
        assert_eq!(PORTED_COMMANDS.len(), 62);
        let unique: BTreeSet<&str> = PORTED_COMMANDS.iter().copied().collect();
        assert_eq!(unique.len(), 62);
        assert!(dispatch("list", &[]).is_ok());
        assert!(dispatch("--help", &[]).is_ok());
        assert!(dispatch("nonexistent-command", &[]).is_err());
    }

    #[test]
    fn json_parse_and_canonical_sort() -> Result<(), String> {
        let parsed = parse_json(r#"{"b":1,"a":[true,null,"hi\n\"\\"]}"#)?;
        assert_eq!(
            parsed.to_canonical_string(),
            r#"{"a":[true,null,"hi\n\"\\"],"b":1}"#
        );
        let rows = parse_jsonl("{\"k\":1}\n\n{\"k\":2}\n")?;
        assert_eq!(rows.len(), 2);
        Ok(())
    }

    #[test]
    fn sha256_and_hmac_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let key = [0x0bu8; 20];
        assert_eq!(
            hmac_sha256_hex(&key, b"Hi There"),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn safety_guards_work() -> Result<(), String> {
        let lo_only =
            "Inter-| Receive\n face |bytes\n    lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n";
        let with_eth = "Inter-| Receive\n face |bytes\n    lo: 0 0\n  eth0: 0 0\n";
        assert!(parse_loopback_only(lo_only));
        assert!(!parse_loopback_only(with_eth));

        let url = "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity";
        assert!(check_disposable_db(Some("yes"), Some(url), url).is_ok());
        assert!(check_disposable_db(Some("no"), Some(url), url).is_err());
        assert!(check_disposable_db(Some("yes"), Some("postgres://other"), url).is_err());

        let dir = TempDir::new("env-guard-test")?;
        fs::write(dir.path().join(".env.example"), "OK=1\n").map_err(|e| e.to_string())?;
        assert!(ensure_no_runtime_env_files(dir.path()).is_ok());
        fs::write(dir.path().join(".env.local"), "SECRET=1\n").map_err(|e| e.to_string())?;
        assert!(ensure_no_runtime_env_files(dir.path()).is_err());
        Ok(())
    }

    #[test]
    fn controller_suites_and_normalizers() -> Result<(), String> {
        assert_eq!(LabSuite::from_name("abort"), Some(LabSuite::Abort));
        assert_eq!(
            LabSuite::Abort.output_filename(),
            "rust-controller-abort-glm-original.json"
        );
        assert_eq!(
            LabSuite::WebProviderKey.output_filename(),
            "web-provider-key-original.json"
        );
        assert!(suite_rows_sql(LabSuite::ModelSelect).contains("ms-%"));

        let uuid = "12345678-1234-4abc-8def-1234567890ab";
        assert!(is_uuid_v4(uuid));
        let arr = parse_json(&format!(r#"[{{"name":"c","body":{{"id":"{uuid}"}}}}]"#))?;
        let norm = normalize_uuid_v4_id_field(arr);
        assert_eq!(
            norm.as_array()
                .and_then(|a| a.first())
                .and_then(|v| v.get("body"))
                .and_then(|b| b.get("id"))
                .and_then(JsonValue::as_str),
            Some("<uuid>")
        );

        let mut map = HashMap::new();
        assert_eq!(
            normalize_uuids_and_timestamps("2026-03-10T12:34:56.789Z", None, &mut map),
            "<time>"
        );
        assert_eq!(
            normalize_uuids_and_timestamps("2026-02-01T00:00:00.000Z", None, &mut map),
            "2026-02-01T00:00:00.000Z"
        );
        let sc = parse_json(&format!(
            r#"{{"fixed":"5c000000-0000-4000-8000-000000000001","dyn":"{uuid}"}}"#
        ))?;
        let mut sc_map = HashMap::new();
        let sc_norm = normalize_source_control_value(&sc, &mut sc_map);
        assert_eq!(
            sc_norm.get("fixed").and_then(JsonValue::as_str),
            Some("5c000000-0000-4000-8000-000000000001")
        );
        assert_eq!(
            sc_norm.get("dyn").and_then(JsonValue::as_str),
            Some("<uuid-0>")
        );
        Ok(())
    }

    #[test]
    fn web_config_receipt_and_custom_provider_normalizers() -> Result<(), String> {
        let input = r#"{"requests":[{"name":"m","body":{"models":[{"b":2,"a":1}]}}]}"#;
        let receipt = build_web_config_providers_receipt(input)?;
        let expected_hash = sha256_hex(br#"[{"a":1,"b":2}]"#);
        let models_obj = receipt
            .get("requests")
            .and_then(JsonValue::as_array)
            .and_then(|a| a.first())
            .and_then(|r| r.get("body"))
            .and_then(|b| b.get("models"))
            .ok_or_else(|| "missing models summary".to_string())?;
        assert_eq!(
            models_obj.get("length").and_then(JsonValue::as_u64),
            Some(1)
        );
        assert_eq!(
            models_obj.get("sha256").and_then(JsonValue::as_str),
            Some(expected_hash.as_str())
        );

        let cp = parse_json(r#"{"check":{"ok":true,"at":"2026-05-01T00:00:00Z","latencyMs":42}}"#)?;
        let cp_norm = normalize_custom_provider_json(&cp);
        let check = cp_norm
            .get("check")
            .ok_or_else(|| "missing check".to_string())?;
        assert_eq!(check.get("latencyMs").and_then(JsonValue::as_u64), Some(0));
        assert_eq!(
            check.get("at").and_then(JsonValue::as_str),
            Some("normalized")
        );

        let wire = normalize_custom_provider_wire(
            r#"{"method":"GET","path":"/v1/models","body":"","headers":[["Authorization","Bearer k"],["Host","127.0.0.1"],["X-Custom","v"]]}"#,
        )?;
        let first = wire
            .as_array()
            .and_then(|a| a.first())
            .ok_or_else(|| "missing wire entry".to_string())?;
        let hdrs = first
            .get("headers")
            .ok_or_else(|| "missing headers".to_string())?;
        assert_eq!(
            hdrs.get("authorization").and_then(JsonValue::as_str),
            Some("Bearer k")
        );
        assert_eq!(hdrs.get("x-custom").and_then(JsonValue::as_str), Some("v"));
        assert!(hdrs.get("host").is_none());
        Ok(())
    }

    #[test]
    fn intake_read_standin_github_and_gitlab() -> Result<(), String> {
        let (log, status, body) = standin_handle_request(
            "github",
            "GET",
            "/repos/acme/alpha/issues?state=open&page=1",
            &[("Authorization".to_string(), "Bearer tok".to_string())],
        );
        assert_eq!(log, "GET yes /repos/acme/alpha/issues?state=open&page=1");
        assert_eq!(status, "200 OK");
        let parsed = parse_json(&body)?;
        assert_eq!(parsed.as_array().map(|a| a.len()), Some(3));

        let (_, forbidden_status, _) =
            standin_handle_request("github", "GET", "/repos/acme/forbidden/issues?page=1", &[]);
        assert_eq!(forbidden_status, "403 Forbidden");

        let (gl_log, gl_status, gl_body) = standin_handle_request(
            "gitlab",
            "GET",
            "/api/v4/projects/9901/issues?state=opened&page=1",
            &[("PRIVATE-TOKEN".to_string(), "glpat".to_string())],
        );
        assert_eq!(
            gl_log,
            "GET yes /api/v4/projects/9901/issues?state=opened&page=1"
        );
        assert_eq!(gl_status, "200 OK");
        assert_eq!(parse_json(&gl_body)?.as_array().map(|a| a.len()), Some(2));
        Ok(())
    }

    #[test]
    fn work_item_wire_check_and_etag() -> Result<(), String> {
        assert_eq!(
            parse_iso_utc_millis("2026-02-01T00:00:05.000Z"),
            Some(1_769_904_005_000)
        );
        let board = r#"{"workItems":[{"id":"item-1","changedAt":"2026-02-01T00:00:05.000Z"},{"id":"item-2","changedAt":null}]}"#;
        let expected_sum = fnv1a_32("item-1:1769904005000").wrapping_add(fnv1a_32("item-2:"));
        assert_eq!(work_item_wire_check(board)?, format!("2.{expected_sum}"));
        let suffix = cursor_etag_suffix("1769904005000");
        assert_eq!(suffix.len(), 43);
        Ok(())
    }

    #[test]
    fn regen_refresh_inventory_and_seed_helpers() -> Result<(), String> {
        assert_eq!(
            canonicalize_scores_registry(r#" { "b": 2, "a": 1 } "#)?,
            "{\"a\":1,\"b\":2}\n"
        );
        assert!(canonicalize_scores_registry("[]").is_err());
        assert_eq!(
            resolve_status_voice_node_version(Some(r#"{"nodeVersion":"v22.19.0"}"#), None),
            "v22.19.0"
        );
        assert_eq!(
            resolve_status_voice_node_version(
                Some(r#"{"nodeVersion":"v22.19.0"}"#),
                Some("v24.14.0")
            ),
            "v24.14.0"
        );
        assert_eq!(resolve_status_voice_node_version(None, None), "v24.14.0");

        let versions = build_status_voice_versions(
            r#"[{"name":"@mastra/z","version":"2.0.0"},{"name":"@mastra/a","version":"1.0.0"}]"#,
            "v20.20.2",
        )?;
        assert_eq!(
            versions.get("nodeVersion").and_then(JsonValue::as_str),
            Some("v20.20.2")
        );
        assert_eq!(
            versions
                .get("packages")
                .and_then(JsonValue::as_array)
                .and_then(|a| a.first())
                .and_then(|p| p.get("name"))
                .and_then(JsonValue::as_str),
            Some("@mastra/a")
        );

        let extracted = extract_openrouter_catalog(
            r#"{"providers":{"openrouter":{"models":["m1"],"modelReleaseDates":{"m1":"2026-01-01"}}}}"#,
        )?;
        assert_eq!(
            extracted.trim(),
            r#"{"modelReleaseDates":{"m1":"2026-01-01"},"models":["m1"]}"#
        );

        let pats = parse_pnpm_workspace_patterns(
            "packages:\n  - packages/*\n  - stores/*\nother:\n  - x\n",
        );
        assert_eq!(pats, vec!["packages/*", "stores/*"]);
        assert_eq!(workspace_membership("package.json", &pats), "root");
        assert_eq!(
            workspace_membership("packages/core/package.json", &pats),
            "workspace"
        );
        assert_eq!(
            workspace_membership("examples/demo/package.json", &pats),
            "outside-workspace"
        );

        let seeds = parse_integration_readiness_seeds(
            "running 1 test\nINTEGRATION_READINESS_SEEDS={\"healthy\":\"a\",\"corrupt\":\"b\",\"mismatch\":\"c\"}\ntest result: ok\n",
        )?;
        assert_eq!(seeds.get("healthy").and_then(JsonValue::as_str), Some("a"));

        assert_eq!(build_observer_inputs_jsonl().len(), 9);
        assert_eq!(
            build_observer_fake_provider_script()
                .as_array()
                .map(|a| a.len()),
            Some(6)
        );

        let dir = TempDir::new("slice-sandbox-test")?;
        setup_slice_sandbox(dir.path())?;
        assert!(dir.path().join("worktree/Cargo.toml").is_file());
        assert!(
            dir.path()
                .join("worktree/approved-tool-fixture/src/lib.rs")
                .is_file()
        );
        Ok(())
    }

    #[test]
    fn http_jsonl_runner_against_loopback_listener() -> Result<(), String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let handle = thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let resp = if req.starts_with("GET /health ") {
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}"
                    } else {
                        "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nVary: Origin\r\nAccess-Control-Allow-Origin: http://localhost\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n10\r\n{\"echo\":\"chunk\"}\r\n0\r\n\r\n"
                    };
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let jsonl = concat!(
            "{\"name\":\"health_check\",\"method\":\"GET\",\"path\":\"/health\",\"expect_status\":200}\n",
            "{\"name\":\"create_item\",\"method\":\"POST\",\"path\":\"/items\",\"headers\":{\"Origin\":\"{{BASE}}\"},\"body_repeat\":{\"byte\":65,\"length\":4},\"response\":\"cors\"}\n"
        );
        let res =
            run_capture_controller_http_jsonl(jsonl, "127.0.0.1", port, Duration::from_secs(5))?;
        let _ = handle.join();
        let arr = res.as_array().ok_or_else(|| "expected array".to_string())?;
        assert_eq!(arr.len(), 1);
        assert_eq!(
            arr[0].get("name").and_then(JsonValue::as_str),
            Some("create_item")
        );
        assert_eq!(arr[0].get("status").and_then(JsonValue::as_u64), Some(201));
        assert_eq!(
            arr[0]
                .get("headers")
                .and_then(|h| h.get("access-control-allow-origin"))
                .and_then(JsonValue::as_str),
            Some("http://localhost")
        );
        assert_eq!(
            arr[0]
                .get("body")
                .and_then(|b| b.get("echo"))
                .and_then(JsonValue::as_str),
            Some("chunk")
        );
        Ok(())
    }
}
