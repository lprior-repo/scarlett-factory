//! GitHub subscription identifiers and reviewer bot options from pinned Factory.

use crate::js_whitespace;

/// Builds the key without normalizing the installation, repository, or request identifiers.
pub fn change_request_target_key(
    installation_id: &str,
    repository_id: &str,
    request_id: &str,
) -> String {
    format!("change-request:{installation_id}:{repository_id}:{request_id}")
}

const DEFAULT_AUTHORIZED_BOTS: [&str; 2] = ["coderabbitai[bot]", "devin-ai-integration[bot]"];

/// Splits a deployment setting, preserving the case and order of nonblank entries.
pub fn parse_authorized_bots_env(value: Option<&str>) -> Option<Vec<&str>> {
    let bots: Vec<_> = value?
        .split(',')
        .map(|bot| bot.trim_matches(js_whitespace))
        .filter(|bot| !bot.is_empty())
        .collect();
    (!bots.is_empty()).then_some(bots)
}

/// Returns the normalized union in insertion order, with built-in reviewer bots first.
pub fn resolve_authorized_bots(extra: &[&str]) -> Vec<String> {
    let mut bots: Vec<_> = DEFAULT_AUTHORIZED_BOTS
        .into_iter()
        .map(str::to_owned)
        .collect();
    for bot in extra {
        let bot = bot.trim_matches(js_whitespace);
        if !bot.is_empty() {
            let normalized = bot.to_lowercase();
            if !bots.contains(&normalized) {
                bots.push(normalized);
            }
        }
    }
    bots
}

#[cfg(test)]
mod tests {
    use super::{change_request_target_key, parse_authorized_bots_env, resolve_authorized_bots};
    use serde_json::{Value, json};

    #[test]
    fn matches_patched_factory_subscription_options() -> Result<(), Box<dyn std::error::Error>> {
        let source = include_str!("../parity/github_subscription_keys.jsonl");
        for line in source.lines().skip(2) {
            let case: Value = serde_json::from_str(line)?;
            let input = &case["input"];
            let actual = match case["contract"].as_str() {
                Some("target_key") => json!(change_request_target_key(
                    field(input, "installationExternalId")?,
                    field(input, "repositoryExternalId")?,
                    field(input, "changeRequestId")?,
                )),
                Some("parse_bots_env") => json!(parse_authorized_bots_env(input["value"].as_str())),
                Some("resolve_bots") => {
                    let extra = input["extra"].as_array().map_or(&[][..], Vec::as_slice);
                    let extra: Vec<_> = extra.iter().map(text).collect::<Result<_, _>>()?;
                    json!(resolve_authorized_bots(&extra))
                }
                _ => {
                    return Err(
                        std::io::Error::other("unknown subscription fixture contract").into(),
                    );
                }
            };
            assert_eq!(actual, case["expected"], "{}", case["name"]);
        }
        Ok(())
    }

    fn field<'a>(input: &'a Value, key: &str) -> Result<&'a str, std::io::Error> {
        text(&input[key])
    }

    fn text(value: &Value) -> Result<&str, std::io::Error> {
        value
            .as_str()
            .ok_or_else(|| std::io::Error::other("invalid subscription fixture text"))
    }
}
