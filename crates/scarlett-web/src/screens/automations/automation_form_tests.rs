#[cfg(test)]
mod tests {
    use super::super::automation_form::*;
    use serde_json::json;

    use super::super::api::{Automation, Environment};
    use super::super::*;

    #[test]
    fn upstream_presets_validation_and_slug_match() {
        assert_eq!(kebabify(" Fix   Build--v2! "), "fix-build-v2");
        assert!(valid_sha(""));
        assert!(valid_sha(&"a".repeat(40)));
        assert!(!valid_sha("abc"));
        assert_eq!(CronPreset::Weekdays.expression(), Some("0 9 * * 1-5"));
        assert_eq!(describe_cron("bad"), "Waiting for a valid expression…");
        assert_eq!(describe_cron("0 9 * * 1-5"), "Weekdays 9:00");
        assert_eq!(describe_cron("15 2 * * *"), "Computed when saved");
        assert!(valid_cron("*/15 0-23/2 1,15 * 1-5"));
        assert!(valid_cron("0 9 * * 7"));
        assert!(!valid_cron("999 999 999 999 999"));
        assert!(!valid_cron("0 24 * * *"));
        assert!(!valid_cron("0 9 * * 1-"));
        assert!(!valid_cron("0 9 * * 5-1"));
        assert!(!valid_cron("0 9 * * */0"));
        assert!(!valid_cron("0 9 * * 1,,2"));
        assert!(!valid_cron("+1 9 * * *"));
        assert!(!valid_cron("0 9 * * * /2"));
        assert_eq!(
            describe_cron("999 999 999 999 999"),
            "Waiting for a valid expression…"
        );
        let mut values = AutomationFormValues::default();
        assert!(!is_form_valid(&values));
        values.rename("Fix Build".into());
        values.target_repository = "example-org/engine".into();
        values.workflow = "patch-cves".into();
        values.environment_id = "daytona-smoke".into();
        assert!(is_form_valid(&values));
        assert_eq!(values.id, "fix-build");
    }

    #[test]
    fn request_body_has_create_id_but_replace_omits_it() {
        let mut values = AutomationFormValues::default();
        values.id = "fix-build".into();
        values.name = "Fix Build".into();
        values.environment_id = "docker".into();
        values.target_repository = "acme/orders".into();
        values.workflow = "patch-cves".into();
        values.target_sha = "ABCDEF".repeat(6).chars().take(40).collect();
        values.schedule_enabled = true;
        values.cron = "0 9 * * 1-5".into();
        let body = serde_json::to_value(values.input()).unwrap();
        assert_eq!(body["id"], "fix-build");
        assert_eq!(body["target"]["sha"], values.target_sha.to_lowercase());
        assert_eq!(body["triggers"][0]["type"], "api");
        assert_eq!(body["triggers"][1]["id"], "schedule");
        let mut replacement = values.input();
        replacement.id = None;
        assert!(
            serde_json::to_value(replacement)
                .unwrap()
                .get("id")
                .is_none()
        );
    }

    #[test]
    fn edit_values_preserve_locked_target_and_remote_source() {
        let automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main", "tag": "v1"},
            "workflow": "patch-cves", "workflow_source": {"repo": "acme/workflows", "branch": "main"},
            "triggers": [{"id": "manual", "type": "api", "enabled": false}]
        })).unwrap();
        let values = AutomationFormValues::from_automation(&automation);
        assert_eq!(values.revision.as_deref(), Some("r1"));
        assert!(values.uses_remote_workflow);
        assert!(!values.manual_enabled);
        assert_eq!(values.input().target.tag.as_deref(), Some("v1"));
    }

    #[test]
    fn run_prefill_uses_git_target() {
        let _automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
            "workflow": "patch-cves",
            "triggers": [{"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"}]
        })).unwrap();
        let run: api::AutomationRun = serde_json::from_value(json!({
            "id": "run-1", "title": "Fix Build", "lifecycle": {"status": {"kind": "succeeded"}},
            "timestamps": {"created_at": "2027-01-01T00:00:00Z"}, "workflow": {"slug": "patch-cves"}
        }))
        .unwrap();
        let state = json!({"spec": {"target": {"kind": "git", "repo": "acme/orders", "branch": "release"}}});
        let prefilled = values_from_run(&run, Some(&state), None, &[]);
        assert_eq!(prefilled.id, "fix-build");
        assert_eq!(prefilled.target_branch, "release");
        assert_eq!(prefilled.workflow, "patch-cves");
    }
    fn edit_values_preserve_all_triggers_and_only_change_visible_controls() {
        let automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
            "workflow": "patch-cves",
            "triggers": [
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ]
        }))
        .unwrap();
        let mut values = AutomationFormValues::from_automation(&automation);
        values.rename("Renamed".into());
        values.manual_enabled = true;
        values.schedule_enabled = true;
        values.cron = "0 10 * * *".into();
        let untouched = serde_json::to_value(values.input()).unwrap();
        assert_eq!(
            untouched["triggers"],
            json!([
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ])
        );
        values.api_edited = true;
        values.schedule_edited = true;
        let body = serde_json::to_value(values.input()).unwrap();
        assert_eq!(
            body["triggers"],
            json!([
                {"id": "api-custom", "type": "api", "enabled": true},
                {"id": "nightly", "type": "schedule", "enabled": true, "expression": "0 10 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ])
        );
    }

    #[test]
    fn editing_one_trigger_type_leaves_the_other_untouched() {
        let automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
            "workflow": "patch-cves",
            "triggers": [
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"}
            ]
        }))
        .unwrap();
        let mut values = AutomationFormValues::from_automation(&automation);
        assert!(!values.manual_enabled);
        assert!(!values.schedule_enabled);
        values.cron = "0 10 * * *".into();
        values.schedule_edited = true;
        assert_eq!(
            serde_json::to_value(values.input()).unwrap()["triggers"],
            json!([
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 10 * * *"}
            ])
        );
    }

    #[test]
    fn disabled_triggers_survive_a_name_only_edit() {
        let automation: Automation = serde_json::from_value(json!({
            "id": "fix-build", "revision": "r1", "name": "Fix Build", "environment_id": "docker",
            "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
            "workflow": "patch-cves",
            "triggers": [
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ]
        }))
        .unwrap();
        let mut values = AutomationFormValues::from_automation(&automation);
        values.rename("Renamed".into());
        assert_eq!(
            serde_json::to_value(values.input()).unwrap()["triggers"],
            json!([
                {"id": "api-custom", "type": "api", "enabled": false},
                {"id": "nightly", "type": "schedule", "enabled": false, "expression": "0 9 * * *"},
                {"id": "weekend", "type": "schedule", "enabled": true, "expression": "0 8 * * 6"}
            ])
        );
    }

    #[test]
    fn unrelated_refresh_preserves_same_source_edits() {
        let mut draft = AutomationFormValues {
            name: "User edit".into(),
            ..Default::default()
        };
        let refreshed = AutomationFormValues {
            name: "Server refresh".into(),
            ..Default::default()
        };
        if let Some(replacement) = reset_values("run-a", "run-a", &refreshed) {
            draft = replacement;
        }
        assert_eq!(draft.name, "User edit");
    }

    #[test]
    fn changed_source_replaces_edits_with_only_that_source() {
        let mut draft = AutomationFormValues {
            name: "User edit".into(),
            ..Default::default()
        };
        let source_b = AutomationFormValues {
            name: "Source B".into(),
            target_branch: "release".into(),
            ..Default::default()
        };
        if let Some(replacement) = reset_values("run-a", "run-b", &source_b) {
            draft = replacement;
        }
        assert_eq!(draft, source_b);
    }

    #[test]
    fn removing_source_clears_the_previous_prefill() {
        let mut draft = AutomationFormValues {
            name: "Source A".into(),
            ..Default::default()
        };
        if let Some(replacement) = reset_values("run-a", "", &AutomationFormValues::default()) {
            draft = replacement;
        }
        assert_eq!(draft, AutomationFormValues::default());
    }

    #[test]
    fn environment_options_keep_only_compatible_and_sorted() {
        let environments = vec![
            Environment {
                id: "zeta".into(),
                provider: "docker".into(),
            },
            Environment {
                id: "local".into(),
                provider: "local".into(),
            },
            Environment {
                id: "alpha".into(),
                provider: "daytona".into(),
            },
        ];
        let options = compatible_environments(&environments);
        assert_eq!(
            options
                .iter()
                .map(|environment| environment.id.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "zeta"]
        );
        assert!(
            environments
                .iter()
                .any(|environment| !environment.compatible())
        );
    }

    #[test]
    fn prefill_environment_is_selected_only_when_available() {
        let run: api::AutomationRun = serde_json::from_value(json!({
            "id": "run-2", "title": "Fix Build", "lifecycle": {"status": {"kind": "succeeded"}},
            "timestamps": {"created_at": "2027-01-01T00:00:00Z"}, "workflow": {"slug": "patch-cves"}
        }))
        .unwrap();
        let settings = json!({"run": {"environment": {"id": "docker"}}});
        let available = Environment {
            id: "docker".into(),
            provider: "docker".into(),
        };
        let local = Environment {
            id: "local".into(),
            provider: "local".into(),
        };
        let with_available = values_from_run(
            &run,
            Some(&settings),
            None,
            std::slice::from_ref(&available),
        );
        assert_eq!(with_available.environment_id, "docker");
        let without_available =
            values_from_run(&run, Some(&settings), None, std::slice::from_ref(&local));
        assert_eq!(without_available.environment_id, "");
    }
}
