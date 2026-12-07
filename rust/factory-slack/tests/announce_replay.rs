#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_announce.jsonl`, captured from the original JS
//! (`channel-thread-announcements.js`, `links.js`, `slack/channel-reply-processor.js`,
//! `slack/tool-settings.js`). Capture method: rust/MAP.md ("factory-slack").

use factory_slack::announce::{MERGED_MESSAGE_COUNT, merged_message};
use factory_slack::links::{
    SESSION_LINK_LABEL, SessionLinkInput, factory_reply_instructions, factory_ui_origin,
    memory_settings_link, model_settings_link, session_link, voice_settings_link,
};
use factory_slack::tool_settings::{default_slack_tool_settings, parse_slack_tool_settings};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_announce.jsonl");

fn str_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[test]
fn announce_fixtures_replay_against_original_js() {
    let mut checked = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let input = &case["input"];
        let expected = &case["expected"];
        let fn_name = str_of(&case, "fn").unwrap();
        let got: Value = match fn_name {
            "merged_message" => {
                let index = input["index"].as_u64().unwrap() as usize;
                json!(merged_message(index, str_of(input, "url").unwrap()).unwrap())
            }
            "merged_count" => json!(MERGED_MESSAGE_COUNT),
            "opened_message" => json!(format!(
                "Pull request opened: {}",
                str_of(input, "url").unwrap()
            )),
            "tool_settings_default" => default_slack_tool_settings().to_json(),
            "tool_settings_parse" => match parse_slack_tool_settings(input) {
                Some(settings) => json!({ "ok": true, "value": settings.to_json() }),
                None => json!({ "ok": false }),
            },
            "session_link" => {
                let origin = factory_ui_origin(str_of(input, "origin"));
                let link = session_link(
                    origin.as_deref(),
                    &SessionLinkInput {
                        thread_id: str_of(input, "threadId").unwrap(),
                        session_id: str_of(input, "sessionId").unwrap(),
                        resource_id: str_of(input, "resourceId").unwrap(),
                        factory_project_id: str_of(input, "factoryProjectId"),
                    },
                );
                json!(link)
            }
            "settings_links" => {
                let origin = factory_ui_origin(str_of(input, "origin"));
                let project = str_of(input, "factoryProjectId");
                let (models, memory, voice) = match project {
                    Some(project) => (
                        model_settings_link(origin.as_deref(), project),
                        memory_settings_link(origin.as_deref(), project),
                        voice_settings_link(origin.as_deref(), project),
                    ),
                    None => (None, None, None),
                };
                json!({ "models": models, "memory": memory, "voice": voice })
            }
            "reply_instructions" => {
                json!(factory_reply_instructions(
                    input["canReply"].as_bool().unwrap()
                ))
            }
            "session_link_label" => json!(SESSION_LINK_LABEL),
            other => panic!("unknown fixture fn {other}"),
        };
        assert_eq!(&got, expected, "fixture: {line}");
        checked += 1;
    }
    assert_eq!(checked, 46);
}

#[test]
fn merge_reacts_only_on_slack_threads_with_a_root_ts() {
    use factory_slack::announce::{Milestone, announcement};
    let url = "https://github.com/o/r/pull/1";
    let slack = announcement("slack:C1:1.5", Milestone::Merged, url, 0);
    assert_eq!(slack.check_reaction_ts.as_deref(), Some("1.5"));
    assert_eq!(slack.markdown, merged_message(0, url).unwrap());
    assert_eq!(
        announcement("slack:C1:", Milestone::Merged, url, 0).check_reaction_ts,
        None
    );
    assert_eq!(
        announcement("teams:C1:1.5", Milestone::Merged, url, 0).check_reaction_ts,
        None
    );
    let opened = announcement("slack:C1:1.5", Milestone::Opened, url, 0);
    assert_eq!(opened.markdown, format!("Pull request opened: {url}"));
    assert_eq!(opened.check_reaction_ts, None);
}
