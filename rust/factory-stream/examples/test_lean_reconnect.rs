use factory_stream::live_display::{LiveDisplayReducer, default_display_state};
use serde_json::json;

fn main() {
    let mut reducer = LiveDisplayReducer::new(
        default_display_state(),
        json!({"totalTokens": 0})
    );
    reducer.apply(&json!({"type": "agent_start"}));
    let reconnect = reducer.lean_reconnect_events();
    println!("reconnect events count: {}", reconnect.len());
    for e in &reconnect {
        println!("event type: {:?}", e["type"]);
    }
}
