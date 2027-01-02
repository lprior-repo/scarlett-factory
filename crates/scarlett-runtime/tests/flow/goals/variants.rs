use super::*;

#[tokio::test]
async fn variant_policy_tracks_goal_file_changes_and_project_scope() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("goals.json");
    let make_goal = |uncertain| json!({"objectives":[{
        "id":"delivery", "factory_project_id":"p1", "title":"Improve delivery", "domain":"core",
        "uncertain":uncertain, "since":DateTime::from_timestamp_millis(T).unwrap(),
        "key_results":[{"id":"yield", "metric":"run_success", "target_percent":90}]
    }]});
    std::fs::write(&path, make_goal(false).to_string()).unwrap();
    assert!(!scarlett_runtime::goals::variant_allowed(&path, "p1", "delivery").await.unwrap());
    std::fs::write(&path, make_goal(true).to_string()).unwrap();
    assert!(scarlett_runtime::goals::variant_allowed(&path, "p1", "delivery").await.unwrap());
    assert!(!scarlett_runtime::goals::variant_allowed(&path, "p2", "delivery").await.unwrap());
}
