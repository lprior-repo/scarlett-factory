use std::collections::HashMap;
use std::str::FromStr;

use serde_json::{Value, json};

use super::configuration_validation::{
    environment_canonical_bytes, environment_revision, mcp_revision, validate_environment,
};
use super::*;

fn settings() -> EnvironmentSettings {
    EnvironmentSettings {
        provider: "docker".to_owned(),
        allow_local: false,
        cwd: Some("/workspace".to_owned()),
        image: ImageSettings {
            docker: Some("alpine:3.20".to_owned()),
            dockerfile: Some(DockerfileSource::Inline {
                value: "FROM alpine".to_owned(),
            }),
        },
        resources: ResourceSettings {
            cpu: Some(2),
            memory: Some(Size::from_str("4GB").expect("size")),
            disk: Some(Size::from_str("20GB").expect("size")),
        },
        network: NetworkSettings {
            mode: NetworkMode::Block,
            allow: vec![],
        },
        lifecycle: LifecycleSettings {
            preserve: true,
            stop_on_terminal: false,
            auto_stop: Some(Duration::from_str("90m").expect("duration")),
        },
        labels: HashMap::from([
            ("z".to_owned(), "last".to_owned()),
            ("a".to_owned(), "first".to_owned()),
        ]),
        env: HashMap::from([("TOKEN".to_owned(), "${TOKEN}".to_owned())]),
    }
}

#[test]
fn environment_revision_uses_upstream_canonical_toml() {
    let actual = environment_canonical_bytes(&settings()).expect("canonical environment");
    let expected = br#"provider = "docker"
cwd = "/workspace"

[image]
docker = "alpine:3.20"
dockerfile = "FROM alpine"

[resources]
cpu = 2
memory = "4GB"
disk = "20GB"

[network]
mode = "block"

[lifecycle]
preserve = true
stop_on_terminal = false
auto_stop = "90m"

[labels]
a = "first"
z = "last"

[env]
TOKEN = "${TOKEN}"
"#;
    assert_eq!(actual, expected);
    assert_eq!(
        environment_revision(&settings())
            .expect("revision")
            .as_str(),
        "c24bc52223f0ebbbef8ac13bc7438bfd3ff1cadb1d909a49348998a918fc1fcb"
    );
}

#[test]
fn environment_revision_sorts_maps_and_omits_default_tables() {
    let mut value = settings();
    value.cwd = None;
    value.image = ImageSettings::default();
    value.resources = ResourceSettings::default();
    value.network = NetworkSettings::default();
    value.lifecycle = LifecycleSettings::default();
    value.labels = HashMap::from([
        ("z".to_owned(), "last".to_owned()),
        ("a".to_owned(), "first".to_owned()),
    ]);
    value.env = HashMap::new();
    assert_eq!(
        environment_canonical_bytes(&value).expect("canonical"),
        b"provider = \"docker\"\n\n[labels]\na = \"first\"\nz = \"last\"\n"
    );
}

#[test]
fn mcp_revision_hashes_canonical_transport_with_secret_values() {
    let replacement = McpServerReplace {
        display_name: "Sentry".to_owned(),
        description: None,
        transport: McpTransport::Http {
            protocol: McpHttpProtocol::StreamableHttp,
            url: "https://example.com/mcp".to_owned(),
            headers: HashMap::from([("X-Org".to_owned(), "run_api".to_owned())]),
        },
        startup_timeout_secs: 10,
        tool_timeout_secs: 60,
    };
    let revision = mcp_revision(&replacement).expect("revision");
    assert_eq!(revision.as_str().len(), 64);
    let changed = McpServerReplace {
        transport: McpTransport::Http {
            protocol: McpHttpProtocol::StreamableHttp,
            url: "https://example.com/mcp".to_owned(),
            headers: HashMap::from([("X-Org".to_owned(), "different".to_owned())]),
        },
        ..replacement
    };
    assert_ne!(revision, mcp_revision(&changed).expect("changed revision"));
}

#[test]
fn scalar_parsing_matches_upstream_units_and_saturation() {
    assert_eq!(Size::from_str(" 1 GB ").expect("size").to_string(), "1GB");
    assert_eq!(Size::from_str("0").expect("zero").to_string(), "0B");
    assert_eq!(
        serde_json::from_value::<Size>(json!(u64::MAX))
            .expect("saturated size")
            .as_bytes(),
        u64::MAX
    );
    assert_eq!(
        Duration::from_str("1h30m")
            .expect_err("composed")
            .to_string(),
        "duration \"1h30m\": composed values like 1h30m are not supported; use the smallest needed unit instead"
    );
    assert!(serde_json::from_value::<Size>(json!(-1)).is_err());
    assert_eq!(
        Duration::from_str("90m").expect("duration").to_string(),
        "90m"
    );
    assert_eq!(
        Duration::from_str("24h").expect("duration").to_string(),
        "1d"
    );
    assert_eq!(
        Duration::from_str("1500ms").expect("duration").to_string(),
        "1500ms"
    );
    assert_eq!(
        Duration::from_str("18446744073709551615d")
            .expect("saturated")
            .as_millis(),
        u64::MAX
    );
}

#[test]
fn environment_domain_validation_covers_paths_cidrs_and_provider_capabilities() {
    let cases = [
        (
            json!({"provider":"docker","cwd":"relative","image":{"docker":null,"dockerfile":null},"resources":{},"network":{"mode":"allow_all","allow":[]},"lifecycle":{"preserve":false},"labels":{},"env":{}}),
            "absolute path",
        ),
        (
            json!({"provider":"local","image":{"docker":null,"dockerfile":null},"resources":{},"network":{"mode":"block","allow":[]},"lifecycle":{"preserve":false},"labels":{},"env":{}}),
            "local environments",
        ),
        (
            json!({"provider":"docker","image":{"docker":null,"dockerfile":null},"resources":{},"network":{"mode":"cidr_allow_list","allow":["10.0.0.0/8"]},"lifecycle":{"preserve":false},"labels":{},"env":{}}),
            "docker environments",
        ),
        (
            json!({"provider":"custom","image":{"docker":null,"dockerfile":null},"resources":{},"network":{"mode":"cidr_allow_list","allow":["not-a-cidr"]},"lifecycle":{"preserve":false},"labels":{},"env":{}}),
            "CIDR",
        ),
        (
            json!({"provider":"daytona","image":{"docker":"alpine","dockerfile":{"type":"inline","value":"FROM alpine"}},"resources":{},"network":{"mode":"allow_all","allow":[]},"lifecycle":{"preserve":false},"labels":{},"env":{}}),
            "either image.docker",
        ),
    ];
    for (body, message) in cases {
        let parsed: EnvironmentSettings = serde_json::from_value(body).expect("domain shape");
        let error = validate_environment(&parsed).expect_err("invalid environment");
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[test]
fn wire_models_normalize_provider_and_accept_arbitrary_dockerfile_path_json() {
    let mut body = json!({"provider":" Docker ","image":{"docker":null,"dockerfile":{"type":"path","path":{"private":"never-read"}}},"resources":{},"network":{"mode":"allow_all","allow":[]},"lifecycle":{"preserve":false},"labels":{},"env":{}});
    let parsed: EnvironmentSettings = serde_json::from_value(body.clone()).expect("settings");
    assert_eq!(parsed.provider, "docker");
    assert!(
        validate_environment(&parsed)
            .expect_err("path refusal")
            .to_string()
            .contains("Dockerfile path sources")
    );
    body["unknown"] = Value::Bool(true);
    assert!(serde_json::from_value::<EnvironmentSettings>(body).is_err());
}

#[test]
fn identifiers_and_revisions_reject_foreign_grammar_with_literal_errors() {
    assert_eq!(
        ConfigurationId::new(ConfigurationKind::Environment, "Bad_Id")
            .expect_err("invalid id")
            .to_string(),
        "invalid environment id: environment id \"Bad_Id\" must match [a-z0-9][a-z0-9-]{0,62}"
    );
    assert!(ConfigurationId::new(ConfigurationKind::McpServer, "-a").is_err());
    assert!(ConfigurationId::new(ConfigurationKind::McpServer, "a-").is_ok());
    assert!(ConfigurationRevision::from_str(&"a".repeat(64)).is_ok());
    assert!(ConfigurationRevision::from_str(&"A".repeat(64)).is_err());
}

#[test]
fn allow_local_absent_from_legacy_json_deserializes_false_and_keeps_revision() {
    let legacy = json!({
        "provider": "docker",
        "cwd": "/workspace",
        "image": {"docker": "alpine:3.20", "dockerfile": "FROM alpine"},
        "resources": {"cpu": 2, "memory": "4GB", "disk": "20GB"},
        "network": {"mode": "block", "allow": []},
        "lifecycle": {"preserve": true, "stop_on_terminal": false, "auto_stop": "90m"},
        "labels": {"z": "last", "a": "first"},
        "env": {"TOKEN": "${TOKEN}"}
    });
    let parsed: EnvironmentSettings = serde_json::from_value(legacy).expect("legacy settings");
    assert!(!parsed.allow_local);
    assert_eq!(parsed, settings());
    assert_eq!(
        environment_revision(&parsed).expect("legacy revision"),
        environment_revision(&settings()).expect("explicit revision")
    );
}

#[test]
fn allow_local_true_changes_revision_and_is_rejected_for_remote_providers() {
    let mut allowed = settings();
    allowed.provider = "local".to_owned();
    allowed.allow_local = true;
    assert_ne!(
        environment_revision(&allowed).expect("local revision"),
        environment_revision(&settings()).expect("docker revision")
    );
    let canonical = environment_canonical_bytes(&allowed).expect("local canonical");
    assert!(
        canonical
            .windows(b"allow_local = true".len())
            .any(|window| window == b"allow_local = true")
    );

    let mut remote = settings();
    remote.allow_local = true;
    assert!(
        validate_environment(&remote)
            .expect_err("remote allow_local")
            .to_string()
            .contains("environment.allow_local")
    );
}
