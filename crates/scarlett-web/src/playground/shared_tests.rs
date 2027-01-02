use super::*;

#[test]
fn shared_resource_routes_keep_the_project() {
    for route in [Route::SharedResources { project: Some("alpha".into()) }, Route::SharedInstructions { project: Some("alpha".into()) }, Route::SharedMemory { project: Some("alpha".into()) }] {
        assert_eq!(route.to_string().parse::<Route>().unwrap(), route);
        assert!(route.to_string().contains("project=alpha"));
    }
}

#[test]
fn memory_catalogue_reads_published_agent_options() {
    let page: MemoryPage = serde_json::from_value(serde_json::json!({
        "configurations": [{"agentId":"writer", "options":{"lastMessages":14}}], "nextCursor": null
    })).unwrap();
    assert_eq!(page.configurations[0].agent_id, "writer");
    assert_eq!(page.configurations[0].options["lastMessages"], 14);
}
