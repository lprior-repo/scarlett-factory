//! Web UI links into Factory entities (`links.js`) and the Slack-specific link
//! builders (`integrations/slack/channel-reply-processor.js`). Every builder
//! returns `None` when no public origin is configured.

use crate::js::js_trim;

/// `encodeURIComponent`: percent-encodes UTF-8 bytes outside the unreserved set.
pub fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The configured web UI origin: trimmed, without trailing slashes; `None` when
/// unset or blank (`factoryUiOrigin`).
pub fn factory_ui_origin(raw: Option<&str>) -> Option<String> {
    let trimmed = js_trim(raw?).trim_end_matches('/');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn factory_url(origin: Option<&str>, factory_project_id: &str, path: &str) -> Option<String> {
    let origin = factory_ui_origin(origin)?;
    Some(format!(
        "{origin}/factories/{}{path}",
        encode_uri_component(factory_project_id)
    ))
}

/// A settings page such as `models`, or `connections/slack` (`factorySettingsUrl`).
pub fn factory_settings_url(
    origin: Option<&str>,
    factory_project_id: &str,
    section: &str,
) -> Option<String> {
    let path = section
        .split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/");
    factory_url(origin, factory_project_id, &format!("/settings/{path}"))
}

/// Inputs to the session link (`sessionLink`). Empty ids count as unset.
pub struct SessionLinkInput<'a> {
    pub thread_id: &'a str,
    pub session_id: &'a str,
    pub resource_id: &'a str,
    pub factory_project_id: Option<&'a str>,
}

/// The web URL for a Slack-linked session (`sessionLink`).
pub fn session_link(origin: Option<&str>, input: &SessionLinkInput<'_>) -> Option<String> {
    let origin = factory_ui_origin(origin)?;
    let is_chat_only = input.resource_id.starts_with("channel:");
    let session_param = format!("?sessionId={}", encode_uri_component(input.session_id));
    let thread = encode_uri_component(input.thread_id);
    match input.factory_project_id.filter(|id| !id.is_empty()) {
        None => Some(format!("{origin}/threads/{thread}{session_param}")),
        Some(project) => {
            let workspace = if is_chat_only {
                "channel".to_owned()
            } else {
                encode_uri_component(input.session_id)
            };
            let query = if is_chat_only {
                session_param
            } else {
                String::new()
            };
            Some(format!(
                "{origin}/factories/{}/workspaces/{workspace}/threads/{thread}{query}",
                encode_uri_component(project)
            ))
        }
    }
}

/// Factory's own lines for channel agents (`factoryReplyInstructions`).
pub fn factory_reply_instructions(can_reply: bool) -> Vec<&'static str> {
    let mut lines = Vec::new();
    if can_reply {
        lines.push("When you open a pull request, its link is posted to this thread for you, and again when it merges, so don't post the link yourself.");
    }
    lines.push("Agent shorthand includes checkpoint counts and RED → GREEN or STOPPED.");
    lines.push("Build GitHub and GitLab links from the repository the reference belongs to, from the repositories listed in your environment or a tool result; with more than one repository, don't assume which one a bare number belongs to. Build Linear links from the workspace URL pattern in the `linear_get_issue` tool description, or from a URL a tool returned.");
    lines.push("Link Factory work items and sessions with the `url` the Factory tools return: [#123](<item url>). When something needs a person, ask them for it here and link the item; only send them to the web UI when the channel cannot do it, and then link the exact page.");
    lines
}

/// Label of the session link button (`SESSION_LINK_LABEL`).
pub const SESSION_LINK_LABEL: &str = "Open session ↗";

/// The project's models settings page.
pub fn model_settings_link(origin: Option<&str>, factory_project_id: &str) -> Option<String> {
    factory_settings_url(origin, factory_project_id, "models")
}

/// The project's memory settings page.
pub fn memory_settings_link(origin: Option<&str>, factory_project_id: &str) -> Option<String> {
    factory_settings_url(origin, factory_project_id, "memory")
}

/// The voice section of the models page (`VOICE_INPUT_ANCHOR`).
pub fn voice_settings_link(origin: Option<&str>, factory_project_id: &str) -> Option<String> {
    model_settings_link(origin, factory_project_id).map(|models| format!("{models}#voice-input"))
}
