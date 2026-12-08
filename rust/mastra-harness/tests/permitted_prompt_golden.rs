//! The base prompt and the provider payload for a real permission configuration. The tool
//! guidance is the original `buildToolGuidance` output for that configuration, and the prompt is
//! the original `buildBasePrompt` output with it, both captured from the reference sources.

use mastra_harness::messages::UserTurn;
use mastra_harness::prompt::{BasePrompt, CoAuthor, render_base};
use mastra_harness::request::{anthropic, turn_body};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/permitted-prompt-golden.json");

const CO_AUTHOR: CoAuthor<'static> = CoAuthor {
    name: "mastra-platform[bot]",
    email: "284800079+mastra-platform[bot]@users.noreply.github.com",
};

struct Case {
    tool_guidance: String,
    prompt: String,
}

fn case(name: &str) -> Result<Case, Box<dyn std::error::Error>> {
    let all: Value = serde_json::from_str(FIXTURE)?;
    let entry = all.get(name).ok_or("missing case")?;
    let field = |key: &str| -> Result<String, Box<dyn std::error::Error>> {
        Ok(entry
            .get(key)
            .and_then(Value::as_str)
            .ok_or("missing field")?
            .to_owned())
    };
    Ok(Case {
        tool_guidance: field("tool_guidance")?,
        prompt: field("prompt")?,
    })
}

fn build_prompt<'a>(mode: &'a str, guidance: &'a str, has_subagents: bool) -> BasePrompt<'a> {
    BasePrompt {
        product_name: "Mastra Code",
        project_path: "/work/app",
        project_name: "app",
        git_branch: Some("main"),
        platform: "linux",
        common_binaries: &[],
        date: "2026-12-08",
        mode,
        tool_guidance: guidance,
        has_subagents,
        plan_approval_starts_goal: true,
        co_author: Some(CO_AUTHOR),
    }
}

#[test]
fn build_mode_with_denied_tools_matches_original() -> Result<(), Box<dyn std::error::Error>> {
    let c = case("build_deny_exec_websearch")?;
    let rendered = render_base(&build_prompt("build", &c.tool_guidance, true));
    assert_eq!(rendered, c.prompt);
    Ok(())
}

#[test]
fn plan_mode_all_tools_matches_original() -> Result<(), Box<dyn std::error::Error>> {
    let c = case("plan_all")?;
    let rendered = render_base(&build_prompt("plan", &c.tool_guidance, false));
    assert_eq!(rendered, c.prompt);
    Ok(())
}

#[test]
fn provider_payload_carries_the_rendered_prompt_as_system() -> Result<(), Box<dyn std::error::Error>>
{
    let c = case("build_deny_exec_websearch")?;
    let system = render_base(&build_prompt("build", &c.tool_guidance, true));
    let body = turn_body(&anthropic(), &system, &UserTurn::text("hi"), &[])?;
    assert_eq!(body["system"][0]["text"].as_str(), Some(c.prompt.as_str()));
    Ok(())
}
