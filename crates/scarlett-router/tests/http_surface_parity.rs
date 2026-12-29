const SCARLETT_HTTP: &str = include_str!("../../../verification/scarlett-v4/ScarlettHTTP.tla");
const ROUTE_REGISTRY: &str =
    include_str!("../../../crates/scarlett-server/src/api/factory-route-registry.generated.rs");

#[test]
fn superseded_a2a_operations_are_absent_from_model_and_router_metadata() {
    for operation in [
        "get_api_well_known_agentId_agent_card_json",
        "post_api_a2a_agentId",
    ] {
        assert!(
            !SCARLETT_HTTP.contains(operation),
            "superseded operation {operation} remains in ScarlettHTTP"
        );
    }
    for path in [
        "/api/.well-known/:agentId/agent-card.json",
        "/api/a2a/:agentId",
    ] {
        assert!(
            !ROUTE_REGISTRY.contains(path),
            "superseded route {path} remains in router metadata"
        );
    }
}
