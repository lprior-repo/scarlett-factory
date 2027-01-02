use serde_json::Value;

#[test]
fn registry_snapshot_parses() {
    assert!(
        super::REGISTRY_SNAPSHOT
            .get("agents")
            .is_some_and(Value::is_object)
    );
}

#[test]
fn agent_prompts_carry_todays_utc_date_in_every_view() {
    let before = format!("\nDate: {}\n", chrono::Utc::now().date_naive());
    for view in ["agents", "partialAgents", "agentDetails"] {
        let registry = super::rendered_agents(view);
        let single = super::rendered_agent(view, "code-agent");
        let after = format!("\nDate: {}\n", chrono::Utc::now().date_naive());
        if before == after {
            assert_eq!(registry.get("code-agent"), single.as_ref());
        }
        let instructions = registry
            .pointer("/code-agent/instructions")
            .and_then(Value::as_str);
        assert!(
            instructions.is_some_and(|text| text.contains(&before) || text.contains(&after)),
            "{view} prompt is not dated today"
        );
    }
}

#[test]
fn date_prompt_leaves_a_non_date_line_alone() {
    let original = "Platform: linux\nDate: unknown\nCurrent mode: build";
    let mut text = String::from(original);
    super::date_prompt(&mut text, "2026-12-07");
    assert_eq!(text, original);
}

#[test]
fn set_common_binaries_replaces_only_the_segment() {
    let mut text = String::from("before\nCommon binaries: old, stale\nDate: 2026-12-06\nafter");
    super::set_common_binaries(&mut text, "git: /usr/bin/git");
    assert_eq!(
        text,
        "before\nCommon binaries: git: /usr/bin/git\nDate: 2026-12-06\nafter"
    );
}

#[test]
fn set_common_binaries_is_a_noop_without_both_markers() {
    for original in [
        "before\nDate: 2026-12-06",
        "before\nCommon binaries: stale\nafter",
    ] {
        let mut text = String::from(original);
        super::set_common_binaries(&mut text, "git: /usr/bin/git");
        assert_eq!(text, original);
    }
}

#[test]
fn binaries_line_uses_executables_and_realpaths_the_directory() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::{SystemTime, UNIX_EPOCH};

    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let root = std::env::temp_dir().join(format!(
        "scarlett-common-binaries-{}-{suffix}",
        std::process::id()
    ));
    let real_dir = root.join("real");
    let alias = root.join("alias");
    std::fs::create_dir_all(&real_dir).unwrap();
    symlink(&real_dir, &alias).unwrap();
    let git = real_dir.join("git");
    std::fs::write(&git, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let node = real_dir.join("node");
    std::fs::write(&node, b"not executable").unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o644)).unwrap();

    let line = super::binaries_line(Some(alias.as_os_str()));
    let expected_git = std::fs::canonicalize(&real_dir)
        .map(|dir| dir.join("git"))
        .unwrap();
    assert!(line.contains(&format!("git: {}", expected_git.display())));
    assert!(line.contains("node: not found"));
    assert_eq!(line.split(", ").count(), super::COMMON_BINARIES.len());
    std::fs::remove_dir_all(root).unwrap();
}
