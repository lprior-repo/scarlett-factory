//! The base system prompt matches the original's `buildBasePrompt` byte for byte.

use mastra_harness::prompt::{BasePrompt, Binary, CoAuthor, render_base};
use serde_json::Value;

const GOLDEN: &str = include_str!("fixtures/base-prompt-golden.json");
const TOOL_GUIDANCE: &str = "TOOL_GUIDANCE_PLACEHOLDER";

fn golden(case: &str) -> Result<String, Box<dyn std::error::Error>> {
    let all: Value = serde_json::from_str(GOLDEN)?;
    let text = all
        .get(case)
        .and_then(Value::as_str)
        .ok_or("missing golden case")?;
    Ok(text.to_owned())
}

const CO_AUTHOR: CoAuthor<'static> = CoAuthor {
    name: "mastra-platform[bot]",
    email: "284800079+mastra-platform[bot]@users.noreply.github.com",
};

#[test]
fn build_mode_with_binaries_and_subagents_matches_original() -> Result<(), Box<dyn std::error::Error>> {
    let binaries = [
        Binary { name: "git", path: Some("/usr/bin/git") },
        Binary { name: "gh", path: None },
    ];
    let ctx = BasePrompt {
        product_name: "Mastra Code",
        project_path: "/work/app",
        project_name: "app",
        git_branch: Some("main"),
        platform: "linux",
        common_binaries: &binaries,
        date: "2026-12-08",
        mode: "build",
        tool_guidance: TOOL_GUIDANCE,
        has_subagents: true,
        plan_approval_starts_goal: true,
        co_author: Some(CO_AUTHOR),
    };
    assert_same(&render_base(&ctx), &golden("build_with_binaries_subagents")?);
    Ok(())
}

#[test]
fn plan_mode_without_git_or_subagents_matches_original() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = BasePrompt {
        product_name: "Mastra Code",
        project_path: "/work/app",
        project_name: "unknown",
        git_branch: None,
        platform: "darwin",
        common_binaries: &[],
        date: "2026-01-02",
        mode: "plan",
        tool_guidance: TOOL_GUIDANCE,
        has_subagents: false,
        plan_approval_starts_goal: false,
        co_author: None,
    };
    assert_same(&render_base(&ctx), &golden("plan_no_git_no_subagents")?);
    Ok(())
}

fn assert_same(actual: &str, expected: &str) {
    if actual == expected {
        return;
    }
    let at = actual
        .bytes()
        .zip(expected.bytes())
        .position(|(a, e)| a != e)
        .unwrap_or(actual.len().min(expected.len()));
    let window = |text: &str| text.get(at.saturating_sub(60)..(at + 60).min(text.len())).unwrap_or("").to_owned();
    panic!("prompt differs at byte {at}\nactual:   {:?}\nexpected: {:?}", window(actual), window(expected));
}
