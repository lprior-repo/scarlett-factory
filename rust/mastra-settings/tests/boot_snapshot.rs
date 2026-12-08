use mastra_settings::initial_state::{BootSnapshot, ProjectInfo};
use mastra_settings::model::Settings;
use serde_json::json;

fn project() -> ProjectInfo {
    ProjectInfo {
        root_path: "/work/app".to_owned(),
        name: Some("app".to_owned()),
        git_branch: None,
    }
}

#[test]
fn session_state_takes_yolo_and_subagent_models_from_boot_settings() {
    let mut settings = Settings::defaults();
    settings.doc["preferences"]["yolo"] = json!(false);
    settings.doc["models"]["subagentModels"] = json!({"default": "m1", "explore": "m2"});
    let snapshot = BootSnapshot::new(&settings, &[], true);

    let state = snapshot.initial_state(&project(), &[], None, ".mastracode");

    assert_eq!(state["yolo"], json!(false));
    assert_eq!(state["subagentModelId"], json!("m1"));
    assert_eq!(state["subagentModelId_explore"], json!("m2"));
    assert_eq!(state["configDir"], json!(".mastracode"));
    assert!(!state.contains_key("observerModelSelection"));
}

#[test]
fn a_null_yolo_preference_keeps_the_session_default() {
    let snapshot = BootSnapshot::new(&Settings::defaults(), &[], true);
    let state = snapshot.initial_state(&project(), &[], None, ".mastracode");
    assert_eq!(state["yolo"], json!(true));
}

#[test]
fn config_initial_overrides_the_boot_seed_and_config_dir_always_wins() {
    let mut settings = Settings::defaults();
    settings.doc["preferences"]["yolo"] = json!(false);
    let snapshot = BootSnapshot::new(&settings, &[], true);
    let config = json!({"yolo": "config", "configDir": "ignored"});
    let config = config.as_object().cloned();

    let state = snapshot.initial_state(&project(), &[], config.as_ref(), ".mastracode");

    assert_eq!(state["yolo"], json!("config"));
    assert_eq!(state["configDir"], json!(".mastracode"));
}

#[test]
fn a_new_session_starts_in_build_with_the_default_openai_build_model() {
    let snapshot = BootSnapshot::new(&Settings::defaults(), &[], true);
    let state = snapshot.initial_state(&project(), &[], None, ".mastracode");
    assert_eq!(state["currentModeId"], json!("build"));
    assert_eq!(state["currentModelId"], json!("openai/gpt-5.6-sol"));
}

#[test]
fn the_active_builtin_pack_supplies_the_build_model() {
    let mut settings = Settings::defaults();
    settings.doc["models"]["activeModelPackId"] = json!("anthropic");
    let snapshot = BootSnapshot::new(&settings, &[], true);
    let state = snapshot.initial_state(&project(), &[], None, ".mastracode");
    assert_eq!(state["currentModelId"], json!("anthropic/claude-fable-5"));
}

#[test]
fn a_configured_build_mode_default_wins_over_the_pack() {
    let mut settings = Settings::defaults();
    settings.doc["models"]["activeModelPackId"] = json!("anthropic");
    settings.doc["models"]["modeDefaults"] = json!({"build": "github-copilot/gpt-4.1"});
    let snapshot = BootSnapshot::new(&settings, &[], true);
    let state = snapshot.initial_state(&project(), &[], None, ".mastracode");
    assert_eq!(state["currentModelId"], json!("github-copilot/gpt-4.1"));
}

#[test]
fn an_empty_or_unknown_default_falls_back_rather_than_seeding_nothing() {
    let mut settings = Settings::defaults();
    settings.doc["models"]["modeDefaults"] = json!({"build": ""});
    settings.doc["models"]["activeModelPackId"] = json!("no-such-pack");
    let snapshot = BootSnapshot::new(&settings, &[], true);
    let state = snapshot.initial_state(&project(), &[], None, ".mastracode");
    assert_eq!(state["currentModelId"], json!("openai/gpt-5.6-sol"));
}

#[test]
fn global_seed_defaults_yolo_true_when_preference_is_null() {
    let snapshot = BootSnapshot::new(&Settings::defaults(), &[], true);
    assert_eq!(snapshot.global_seed()["yolo"], json!(true));
}

#[test]
fn global_seed_carries_an_explicit_yolo_preference() {
    let mut settings = Settings::defaults();
    settings.doc["preferences"]["yolo"] = json!(false);
    let snapshot = BootSnapshot::new(&settings, &[], true);
    assert_eq!(snapshot.global_seed()["yolo"], json!(false));
}
