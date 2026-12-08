// Calls the native `complete_text` with the same turns the original recorder
// (rust/parity/complete-text-wire-orig.mjs) sends, so the fake provider logs both wires.
// Usage: cargo run -p factory-turn --example complete_text_wire -- <providerId> <modelId> [apiKey]
// Each provider's base url is taken from `<PROVIDER>_BASE_URL` (see models_dev::base_url).
use factory_turn::complete_text::complete_text;
use factory_turn::rig_boundary::{Speaker, Turn};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(provider), Some(model)) = (args.first(), args.get(1)) else {
        eprintln!("usage: complete_text_wire <providerId> <modelId>");
        std::process::exit(2);
    };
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
    match complete_text(provider, model, &turns).await {
        Ok(text) => println!("{text}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
