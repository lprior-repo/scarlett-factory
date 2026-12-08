// Calls the native `complete_text` with the same turns the original recorder
// (rust/parity/complete-text-wire-orig.mjs) sends, so the fake provider logs both wires.
// Usage: cargo run -p factory-turn --example complete_text_wire -- <providerId> <modelId>
// This example is the only place that reads credentials and base urls from the
// environment; `complete_text` takes both explicitly.
// Key: `mastra` uses MASTRA_GATEWAY_API_KEY; every other provider uses its registry
// `apiKeyEnvVar` (first non-empty), with no gateway fallback.
// Base: `mastra` uses MASTRA_GATEWAY_URL; other providers use `<PROVIDER>_BASE_URL`. When unset,
// `complete_text` falls back to the model override, then the registry url.
use factory_turn::complete_text::complete_text;
use factory_turn::models_dev::registry_entry;
use factory_turn::provider_resolution::SecretKey;
use factory_turn::rig_boundary::{Speaker, Turn};
use serde_json::Value;

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn env_key(provider: &str) -> Option<String> {
    if provider == "mastra" {
        return non_empty_env("MASTRA_GATEWAY_API_KEY");
    }
    let names: Vec<&str> = match registry_entry(provider).and_then(|entry| entry.get("apiKeyEnvVar")) {
        Some(Value::String(name)) => vec![name.as_str()],
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    names.into_iter().find_map(non_empty_env)
}

fn env_base(provider: &str) -> Option<String> {
    if provider == "mastra" {
        return non_empty_env("MASTRA_GATEWAY_URL");
    }
    let env_name = format!("{}_BASE_URL", provider.to_ascii_uppercase().replace('-', "_"));
    non_empty_env(&env_name)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(provider), Some(model)) = (args.first(), args.get(1)) else {
        eprintln!("usage: complete_text_wire <providerId> <modelId>");
        std::process::exit(2);
    };
    let Some(key) = env_key(provider) else {
        eprintln!("no API key in the environment for provider {provider}");
        std::process::exit(2);
    };
    let key = SecretKey::from(key);
    let base = env_base(provider);
    let system = ["Name this session."];
    let user = ["Fix the login bug"];
    let turns = [
        Turn {
            speaker: Speaker::System,
            parts: &system,
        },
        Turn {
            speaker: Speaker::User,
            parts: &user,
        },
    ];
    match complete_text(provider, model, &key, base.as_deref(), &turns).await {
        Ok(text) => println!("{text}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
