use scarlett_runtime::settings::initial_state::{BootSnapshot, ProjectInfo};
use scarlett_runtime::settings::model::Settings;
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

    let state = snapshot.initial_state(&project(), &[], None, ".scarlettcode");

    assert_eq!(state["yolo"], json!(false));
    assert_eq!(state["subagentModelId"], json!("m1"));
    assert_eq!(state["subagentModelId_explore"], json!("m2"));
    assert_eq!(state["configDir"], json!(".scarlettcode"));
    assert!(!state.contains_key("observerModelSelection"));
}

#[test]
fn a_null_yolo_preference_keeps_the_session_default() {
    let snapshot = BootSnapshot::new(&Settings::defaults(), &[], true);
    let state = snapshot.initial_state(&project(), &[], None, ".scarlettcode");
    assert_eq!(state["yolo"], json!(true));
}

#[test]
fn config_initial_overrides_the_boot_seed_and_config_dir_always_wins() {
    let mut settings = Settings::defaults();
    settings.doc["preferences"]["yolo"] = json!(false);
    let snapshot = BootSnapshot::new(&settings, &[], true);
    let config = json!({"yolo": "config", "configDir": "ignored"});
    let config = config.as_object().cloned();

    let state = snapshot.initial_state(&project(), &[], config.as_ref(), ".scarlettcode");

    assert_eq!(state["yolo"], json!("config"));
    assert_eq!(state["configDir"], json!(".scarlettcode"));
}
