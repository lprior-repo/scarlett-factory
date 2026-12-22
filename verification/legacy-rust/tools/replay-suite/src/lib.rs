pub mod guard;
pub mod json;
pub mod manifest;
pub mod runner;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::thread;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use crate::guard;
    use crate::json::{self, JsonValue};
    use crate::manifest::{ReplayKind, SuiteManifest};
    use crate::runner::{self, RunOptions};

    #[test]
    fn json_roundtrip_handles_all_types_and_escapes() {
        let src = r#"{"a":null,"b":true,"c":false,"d":42,"e":"hi\n\"\\\/","f":[1,2,3],"g":{"nested":"\u0041"}}"#;
        let parsed = json::parse(src).expect("valid JSON must parse");
        let obj = parsed.as_object().expect("top-level object");
        assert!(obj.get("a").expect("a").is_null());
        assert_eq!(obj.get("b").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(obj.get("c").and_then(JsonValue::as_bool), Some(false));
        assert_eq!(obj.get("d").and_then(JsonValue::as_u64), Some(42));
        assert_eq!(obj.get("e").and_then(JsonValue::as_str), Some("hi\n\"\\/"));
        assert_eq!(
            obj.get("g")
                .and_then(JsonValue::as_object)
                .and_then(|m| m.get("nested"))
                .and_then(JsonValue::as_str),
            Some("A")
        );
        let serialized = parsed.to_json_string();
        let reparsed = json::parse(&serialized).expect("serialized JSON must reparse");
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn json_rejects_malformed_inputs() {
        for bad in [
            "",
            "{",
            "[1,]",
            r#"{"a":1} trailing"#,
            r#""unterminated"#,
            "tru",
        ] {
            assert!(json::parse(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn default_manifest_loads_and_validates_all_129_retired_scripts() {
        let manifest = SuiteManifest::load_default().expect("load default manifest");
        manifest.validate().expect("manifest must validate cleanly");
        assert_eq!(manifest.retired_replay_scripts, 127);
        assert_eq!(manifest.retired_fixture_scripts, 2);
        assert_eq!(manifest.retired_total, 129);
        assert_eq!(manifest.cases.len(), 127);
        assert_eq!(manifest.fixtures.len(), 2);

        let counts = manifest.kind_counts();
        assert_eq!(counts.get("http_recorder"), Some(&95));
        assert_eq!(counts.get("http_direct"), Some(&17));
        assert_eq!(counts.get("cargo_test"), Some(&5));
        assert_eq!(counts.get("test_binary"), Some(&4));
        assert_eq!(counts.get("delegate"), Some(&3));
        assert_eq!(counts.get("session_null_ref"), Some(&2));
        assert_eq!(counts.get("node_eval"), Some(&1));

        assert!(manifest.find_case("native-http").is_none());
        assert!(manifest.find_case("test-binary").is_none());
        assert!(manifest.find_case("api-root").is_some());
        assert!(manifest.find_case("controller-approval").is_some());
        assert!(manifest.find_case("factory-intake-dry-run").is_some());
        assert!(manifest.find_case("working-pull-request").is_some());
    }

    #[test]
    fn all_inline_sql_and_fixture_bundles_are_readable_and_non_empty() {
        let manifest = SuiteManifest::load_default().expect("load default manifest");
        let mut inline_count = 0usize;
        for case in &manifest.cases {
            if let Some(sql) = manifest
                .load_inline_sql(case)
                .expect("inline SQL must load")
            {
                assert!(!sql.trim().is_empty(), "empty SQL for {}", case.id);
                inline_count += 1;
            }
        }
        assert_eq!(inline_count, 55);

        for bundle_id in [
            "factory-intake-dry-run-fixtures",
            "factory-intake-test-fixtures",
        ] {
            let sql = manifest
                .load_fixture_sql(bundle_id)
                .expect("fixture bundle SQL must load");
            assert!(sql.contains("BEGIN;"));
            assert!(sql.contains("COMMIT;"));
        }
    }

    #[test]
    fn execution_plans_cover_every_case_with_zero_shell_invocations() {
        let manifest = SuiteManifest::load_default().expect("load default manifest");
        let opts = RunOptions {
            lab_dir: Some(PathBuf::from("/tmp/mock-lab")),
            recorder_bin: Some(PathBuf::from("/tmp/mock-recorder")),
            candidate_bin: Some(PathBuf::from("/tmp/mock-candidate")),
            test_binary: None,
            out_dir: Some(PathBuf::from("/tmp/mock-out")),
            parity_dir: Some(PathBuf::from("rust/parity")),
            skip_guards: true,
        };
        for case in &manifest.cases {
            let plan = runner::build_execution_plan(&manifest, case, &opts)
                .expect("plan must build for every case");
            assert!(!plan.commands.is_empty(), "empty plan for {}", case.id);
            for cmd in &plan.commands {
                assert_ne!(cmd.program, "bash");
                assert_ne!(cmd.program, "sh");
                assert_ne!(cmd.program, "/bin/bash");
                assert_ne!(cmd.program, "/bin/sh");
            }
        }

        let api_root = manifest.find_case("api-root").expect("api-root");
        let plan = runner::build_execution_plan(&manifest, api_root, &opts).expect("plan");
        assert_eq!(plan.kind, ReplayKind::HttpRecorder);
        assert_eq!(plan.commands.len(), 2);
        assert_eq!(plan.commands[0].program, "/tmp/mock-recorder");
        assert_eq!(plan.commands[0].args[0], "app");
        assert_eq!(plan.commands[0].args[1], "record");
        assert_eq!(plan.commands[1].args[1], "replay");
    }

    #[test]
    fn guard_checks_disposable_db_loopback_and_env_files() {
        let ok_url = "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity";
        assert!(
            guard::verify_disposable_db_env(
                Some("yes"),
                Some(ok_url),
                54339,
                "scarlett_rust_parity"
            )
            .is_ok()
        );
        assert!(
            guard::verify_disposable_db_env(None, Some(ok_url), 54339, "scarlett_rust_parity")
                .is_err()
        );
        assert!(
            guard::verify_disposable_db_env(
                Some("yes"),
                Some("postgres://prod/db"),
                54339,
                "scarlett_rust_parity"
            )
            .is_err()
        );

        let lo_only = "Inter-|   Receive\n face |bytes\n    lo: 123 0\n";
        assert!(guard::verify_loopback_only_interfaces(lo_only).is_ok());

        let with_eth0 = "Inter-|   Receive\n face |bytes\n    lo: 123 0\n  eth0: 456 0\n";
        assert!(guard::verify_loopback_only_interfaces(with_eth0).is_err());

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("replay-suite-guard-{nonce}"));
        fs::create_dir_all(&tmp).expect("create tmp");
        fs::write(tmp.join(".env.example"), "PORT=4171\n").expect("write example");
        assert!(guard::check_lab_no_runtime_env_files(&tmp).is_ok());

        fs::write(tmp.join(".env.local"), "SECRET=1\n").expect("write local");
        assert!(guard::check_lab_no_runtime_env_files(&tmp).is_err());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn clean_env_builder_sets_deterministic_defaults_and_overrides() {
        let mut overrides = BTreeMap::new();
        overrides.insert(
            "FACTORY_STATE_SECRET".to_owned(),
            "scarlett-test".to_owned(),
        );
        let env_map = guard::build_clean_env(
            &PathBuf::from("/tmp/home"),
            54339,
            "scarlett_rust_parity",
            Some(4171),
            &overrides,
        );
        assert_eq!(env_map.get("TZ").map(String::as_str), Some("UTC"));
        assert_eq!(env_map.get("PORT").map(String::as_str), Some("4171"));
        assert_eq!(
            env_map.get("FACTORY_STATE_SECRET").map(String::as_str),
            Some("scarlett-test")
        );
        assert_eq!(
            env_map
                .get("SCARLETT_PARITY_DISPOSABLE_DB")
                .map(String::as_str),
            Some("yes")
        );
    }

    #[test]
    fn wait_http_ready_detects_local_server() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });
        let status = runner::wait_http_ready(port, "/health", Duration::from_secs(2))
            .expect("health check should succeed");
        assert_eq!(status, 200);
        let _ = handle.join();
    }
}
