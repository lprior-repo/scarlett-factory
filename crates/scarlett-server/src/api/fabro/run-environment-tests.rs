use serde_json::{Value, json};

use super::{
    EnvironmentResolutionError, RemoteProvider, ResolvedRunEnvironment, from_pinned,
};
use sandbox_driver::{NetworkPolicy, SandboxSource};

#[test]
fn remote_providers_round_trip_their_wire_names() {
    assert_eq!(RemoteProvider::ALL.len(), 2);
    for provider in RemoteProvider::ALL {
        assert_eq!(RemoteProvider::parse(provider.as_str()), Some(provider));
    }
    assert_eq!(RemoteProvider::parse("local"), None);
    assert_eq!(RemoteProvider::parse("podman"), None);
}

fn remote_row(provider: &str) -> Value {
    json!({
        "provider": provider,
        "cwd": "/workspace",
        "image_docker": "alpine:3.20",
        "image_dockerfile_inline": Value::Null,
        "resources_cpu": 2,
        "resources_memory": "4GB",
        "resources_disk": "20GB",
        "network_mode": "allow_all",
        "network_allow_json": [],
        "lifecycle_preserve": false,
        "lifecycle_stop_on_terminal": true,
        "lifecycle_auto_stop": "90m",
        "labels_json": {"team": "platform"},
        "env_json": {"TOKEN": "${TOKEN}"},
        "allow_local": false
    })
}

fn local_row() -> Value {
    let mut row = remote_row("local");
    row["network_mode"] = Value::String("allow_all".to_owned());
    row
}

#[test]
fn local_allow_matrix_requires_both_pin_and_host_opt_in() {
    for pinned in [false, true] {
        for host in [false, true] {
            let resolved = from_pinned(&local_row(), pinned, host).expect("local resolution");
            let ResolvedRunEnvironment::Local { allow_local } = resolved else {
                panic!("expected local environment");
            };
            assert_eq!(allow_local, pinned && host);
        }
    }
}

#[test]
fn legacy_rows_without_allow_local_still_resolve_with_default_deny() {
    let mut row = local_row();
    row.as_object_mut().expect("object").remove("allow_local");
    let resolved = from_pinned(&row, false, true).expect("legacy local row");
    let ResolvedRunEnvironment::Local { allow_local } = resolved else {
        panic!("expected local environment");
    };
    assert!(!allow_local);
}

#[test]
fn remote_rows_ignore_local_policy_and_build_a_validated_spec() {
    for pinned in [false, true] {
        let resolved = from_pinned(&remote_row("docker"), pinned, true).expect("docker row");
        let ResolvedRunEnvironment::Remote { environment } = resolved else {
            panic!("expected remote environment");
        };
        assert_eq!(environment.provider.as_str(), "docker");
        assert!(matches!(
            environment.spec.source,
            SandboxSource::Image { ref reference } if reference == "alpine:3.20"
        ));
        assert_eq!(environment.spec.resources.cpu_cores, Some(2));
        assert_eq!(environment.spec.resources.memory_mb, Some(4_000));
        assert_eq!(environment.spec.resources.disk_mb, Some(20_000));
        assert_eq!(environment.spec.network, NetworkPolicy::AllowAll);
        assert!(environment.spec.ephemeral);
        assert_eq!(
            environment.spec.working_directory.as_deref(),
            Some("/workspace")
        );
        assert_eq!(
            environment.spec.timers.auto_stop_after_idle,
            Some(std::time::Duration::from_secs(90 * 60))
        );
        assert_eq!(
            environment.spec.labels.get("team").map(String::as_str),
            Some("platform")
        );
        assert_eq!(
            environment.spec.env.get("TOKEN").map(String::as_str),
            Some("${TOKEN}")
        );
    }
}

#[test]
fn dockerfile_source_is_used_when_no_image_reference_is_pinned() {
    let mut row = remote_row("daytona");
    row["image_docker"] = Value::Null;
    row["image_dockerfile_inline"] = Value::String("FROM alpine".to_owned());
    let resolved = from_pinned(&row, false, false).expect("dockerfile row");
    let ResolvedRunEnvironment::Remote { environment } = resolved else {
        panic!("expected remote environment");
    };
    assert!(matches!(
        environment.spec.source,
        SandboxSource::Dockerfile { ref content } if content == "FROM alpine"
    ));
}

#[test]
fn daytona_cidr_allow_list_is_preserved_but_docker_rejects_it() {
    let mut row = remote_row("daytona");
    row["network_mode"] = Value::String("cidr_allow_list".to_owned());
    row["network_allow_json"] = json!(["10.0.0.0/8"]);
    let resolved = from_pinned(&row, false, false).expect("daytona cidr row");
    let ResolvedRunEnvironment::Remote { environment } = resolved else {
        panic!("expected remote environment");
    };
    assert_eq!(
        environment.spec.network,
        NetworkPolicy::CidrAllowList {
            cidrs: vec!["10.0.0.0/8".to_owned()]
        }
    );

    let mut docker = remote_row("docker");
    docker["network_mode"] = Value::String("cidr_allow_list".to_owned());
    docker["network_allow_json"] = json!(["10.0.0.0/8"]);
    assert_eq!(
        from_pinned(&docker, false, false).expect_err("docker cidr"),
        EnvironmentResolutionError::Invalid
    );
}

#[test]
fn malformed_pinned_rows_are_invalid() {
    for (field, value) in [
        ("provider", json!("podman")),
        ("network_mode", json!("provider_default")),
        ("resources_cpu", json!(0)),
        ("resources_cpu", json!(-1)),
        ("resources_memory", json!("lots")),
        ("lifecycle_auto_stop", json!("eventually")),
        ("labels_json", json!(["not", "a", "map"])),
    ] {
        let mut row = remote_row("docker");
        row[field] = value;
        assert_eq!(
            from_pinned(&row, false, false).expect_err(field),
            EnvironmentResolutionError::Invalid,
            "field {field}"
        );
    }

    let mut missing_image = remote_row("docker");
    missing_image["image_docker"] = Value::Null;
    missing_image["image_dockerfile_inline"] = Value::Null;
    assert_eq!(
        from_pinned(&missing_image, false, false).expect_err("missing image"),
        EnvironmentResolutionError::Invalid
    );

    let mut empty_cidrs = remote_row("daytona");
    empty_cidrs["network_mode"] = Value::String("cidr_allow_list".to_owned());
    empty_cidrs["network_allow_json"] = json!([]);
    assert_eq!(
        from_pinned(&empty_cidrs, false, false).expect_err("empty cidrs"),
        EnvironmentResolutionError::Invalid
    );

    assert_eq!(
        from_pinned(&Value::Null, false, false).expect_err("non object row"),
        EnvironmentResolutionError::Invalid
    );
}
