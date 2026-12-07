//! Slack tool settings: what sessions may do in Slack (`tool-settings.js`).
//! Parsing follows the zod schema: strict enums, a channel-id pattern, unknown
//! keys dropped, and every field required.

use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackToolSettings {
    pub channels: Channels,
    pub channel_ids: Vec<String>,
    pub channel_access: ChannelAccess,
    pub direct_messages: DirectMessages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channels {
    Session,
    Selected,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelAccess {
    Read,
    Post,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectMessages {
    None,
    Anyone,
}

/// Only the session's own channel, and no DMs, unless a deployment grants more.
pub fn default_slack_tool_settings() -> SlackToolSettings {
    SlackToolSettings {
        channels: Channels::Session,
        channel_ids: Vec::new(),
        channel_access: ChannelAccess::Post,
        direct_messages: DirectMessages::None,
    }
}

impl SlackToolSettings {
    /// The JSON shape the original schema outputs, with keys in its order.
    pub fn to_json(&self) -> Value {
        json!({
            "channels": match self.channels {
                Channels::Session => "session",
                Channels::Selected => "selected",
                Channels::All => "all",
            },
            "channelIds": self.channel_ids,
            "channelAccess": match self.channel_access {
                ChannelAccess::Read => "read",
                ChannelAccess::Post => "post",
            },
            "directMessages": match self.direct_messages {
                DirectMessages::None => "none",
                DirectMessages::Anyone => "anyone",
            },
        })
    }
}

/// `^[CG][A-Z0-9]+$`: a Slack channel id, one of `C`/`G` then at least one more character.
fn is_channel_id(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some('C' | 'G')) && {
        let rest = chars.as_str();
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    }
}

/// Parse and validate tool settings. `None` when the schema would reject the input.
pub fn parse_slack_tool_settings(input: &Value) -> Option<SlackToolSettings> {
    let object: &Map<String, Value> = input.as_object()?;
    let channels = match object.get("channels")?.as_str()? {
        "session" => Channels::Session,
        "selected" => Channels::Selected,
        "all" => Channels::All,
        _ => return None,
    };
    let channel_ids = object
        .get("channelIds")?
        .as_array()?
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|id| is_channel_id(id))
                .map(str::to_owned)
        })
        .collect::<Option<Vec<_>>>()?;
    let channel_access = match object.get("channelAccess")?.as_str()? {
        "read" => ChannelAccess::Read,
        "post" => ChannelAccess::Post,
        _ => return None,
    };
    let direct_messages = match object.get("directMessages")?.as_str()? {
        "none" => DirectMessages::None,
        "anyone" => DirectMessages::Anyone,
        _ => return None,
    };
    Some(SlackToolSettings {
        channels,
        channel_ids,
        channel_access,
        direct_messages,
    })
}
