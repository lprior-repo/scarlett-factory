use scarlett_runtime::settings::initial_state::{
    Obj, PluginState, ProjectInfo, build_initial_state, subagent_model_seed,
};
use serde_json::{Value, json};

fn obj(value: Value) -> Obj {
    assert!(value.is_object(), "expected object, got {value}");
    value.as_object().cloned().unwrap_or_default()
}

fn project() -> ProjectInfo {
    ProjectInfo {
        root_path: "/work/app".to_owned(),
        name: Some("app".to_owned()),
        git_branch: Some("main".to_owned()),
    }
}

#[test]
fn only_active_plugins_contribute_paths_and_non_empty_instructions() {
    let plugins = [
        PluginState {
            active: true,
            skill_paths: vec!["/p1/skills".to_owned()],
            command_paths: vec!["/p1/cmds".to_owned()],
            instructions: Some("be terse".to_owned()),
        },
        PluginState {
            active: false,
            skill_paths: vec!["/off/skills".to_owned()],
            command_paths: vec!["/off/cmds".to_owned()],
            instructions: Some("ignored".to_owned()),
        },
        PluginState {
            active: true,
            skill_paths: vec![],
            command_paths: vec![],
            instructions: None,
        },
    ];

    let state = build_initial_state(&project(), &plugins, &Obj::new(), None, ".scarlettcode");

    assert_eq!(state["pluginSkillPaths"], json!(["/p1/skills"]));
    assert_eq!(state["pluginCommandPaths"], json!(["/p1/cmds"]));
    assert_eq!(state["pluginInstructions"], json!(["be terse"]));
}

#[test]
fn project_fields_missing_in_js_are_omitted() {
    let project = ProjectInfo {
        root_path: "/work/app".to_owned(),
        name: None,
        git_branch: None,
    };

    let state = build_initial_state(&project, &[], &Obj::new(), None, ".scarlettcode");

    assert!(!state.contains_key("projectName"));
    assert!(!state.contains_key("gitBranch"));
    assert_eq!(state["projectPath"], json!("/work/app"));
}

#[test]
fn spread_order_lets_config_override_global_and_config_dir_win() {
    let global = obj(json!({ "yolo": false, "omScope": "global" }));
    let config = obj(json!({ "omScope": "config", "configDir": "ignored" }));

    let state = build_initial_state(&project(), &[], &global, Some(&config), ".custom");

    assert_eq!(state["yolo"], json!(false));
    assert_eq!(state["omScope"], json!("config"));
    assert_eq!(state["configDir"], json!(".custom"));
}

#[test]
fn yolo_defaults_true_when_no_seed_overrides_it() {
    let state = build_initial_state(&project(), &[], &Obj::new(), None, ".scarlettcode");
    assert_eq!(state["yolo"], json!(true));
}

#[test]
fn subagent_default_keys_last_one_wins_in_insertion_order() {
    let models = obj(json!({ "default": "m1", "_default": "m2", "explore": "m3" }));

    let seed = subagent_model_seed(&models);

    assert_eq!(seed["subagentModelId"], json!("m2"));
    assert_eq!(seed["subagentModelId_explore"], json!("m3"));
    assert_eq!(seed.len(), 2);
}
