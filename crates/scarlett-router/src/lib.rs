//! The model router Scarlett hosts in its own process.
//!
//! Imported from billion-token-router 6b8098d, without its CLI, deal alerts,
//! signal handling and OpenSSL client.
#![deny(clippy::print_stderr)]

pub mod benchmark;
pub mod embedded;
pub mod heartbeat;
pub mod net;
pub mod plan;
pub mod scrub;
pub mod serve;

pub const FLOOR: f64 = 35.0;
pub const FREE_GLM: &str = "z-ai/glm-5.3:free";
pub const OCTOBER: &str = "deepseek-v4.1-flash-1017";
pub const LUNA: &str = "gpt-6-luna";
pub const SURPLUS: &str = "https://api.surplusintelligence.ai";

pub const TARGETS: [&str; 15] = [
    "claude-fable-5.2",
    "claude-opus-5.5",
    "deepseek-v4.1-flash",
    LUNA,
    OCTOBER,
    "deepseek-v4.1-flash-1214",
    "glm-5.4",
    "gpt-6.3-astra",
    "gpt-6.2-astra",
    "gpt-6-astra",
    "gpt-6.2-sol",
    "gpt-6.1-sol",
    "gpt-6-sol",
    "gpt-6.1-terra",
    "kimi-k3.1-pro",
];

pub fn valid(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 160
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}
