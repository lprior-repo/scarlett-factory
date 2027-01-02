use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use rquickjs::{Context, Function, Runtime};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

pub(super) const ID: &str = "run-script";
const SCRIPT_LIMIT: usize = 32_768;
const RESULT_LIMIT: usize = 262_144;
static CAPACITY: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(4)));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    script: String,
}

pub(super) async fn execute(data: &Value) -> (StatusCode, Value) {
    let input = match Input::deserialize(data) {
        Ok(input) if !input.script.is_empty() && input.script.len() <= SCRIPT_LIMIT => input,
        _ => return (StatusCode::BAD_REQUEST, json!({"error":"Invalid script"})),
    };
    let permit = match Arc::clone(&CAPACITY).try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => return (StatusCode::SERVICE_UNAVAILABLE, json!({"error":"Script capacity exhausted"})),
    };
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        evaluate(&input.script)
    }).await {
        Ok(Ok(result)) => (StatusCode::OK, json!({"result":result})),
        Ok(Err(())) => (StatusCode::BAD_REQUEST, json!({"error":"Script failed or exceeded its limits"})),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Script execution failed"})),
    }
}

fn evaluate(script: &str) -> Result<Value, ()> {
    let runtime = Runtime::new().map_err(|_| ())?;
    runtime.set_memory_limit(16 * 1024 * 1024);
    runtime.set_max_stack_size(512 * 1024);
    let deadline = Instant::now() + Duration::from_millis(250);
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = Context::full(&runtime).map_err(|_| ())?;
    context.with(|ctx| {
        let calls = std::cell::Cell::new(0usize);
        let tool = Function::new(ctx.clone(), move |input: String| -> String {
            let count = calls.get();
            calls.set(count.saturating_add(1));
            if count >= 16 || input.len() > RESULT_LIMIT {
                return json!({"error":"Tool call limit exceeded"}).to_string();
            }
            let data = match serde_json::from_str::<Value>(&input) {
                Ok(data) => data,
                Err(_) => return json!({"error":"Invalid tool input"}).to_string(),
            };
            let (_, result) = super::document_tool::execute(&data);
            result.to_string()
        }).map_err(|_| ())?;
        ctx.globals().set("chunkDocument", tool).map_err(|_| ())?;
        let result: rquickjs::Value = ctx.eval(script).map_err(|_| ())?;
        let encoded = ctx.json_stringify(result).map_err(|_| ())?.ok_or(())?.to_string().map_err(|_| ())?;
        if encoded.len() > RESULT_LIMIT {
            return Err(());
        }
        serde_json::from_str(&encoded).map_err(|_| ())
    })
}
