//! Platform Linear source ids: a Linear workspace plus a project or team,
//! encoded as `linear-project:` or `linear-team:` followed by the base64url
//! JSON payload. Port of `integrations/platform/linear/source-id.js`.

use base64::Engine;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde_json::{Map, Value, json};

use crate::error::LinearError;

const PROJECT_PREFIX: &str = "linear-project:";
const TEAM_PREFIX: &str = "linear-team:";

/// Node's `Buffer` `base64url` codec: encodes without padding; decodes padded or
/// unpadded, and ignores trailing bits.
const CODEC: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSource {
    pub workspace_id: String,
    pub project_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamSource {
    pub workspace_id: String,
    pub team_id: String,
}

/// The result of `parseSourceId`: which kind of source the id names, and its fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformLinearSource {
    Project(ProjectSource),
    Team(TeamSource),
}

pub fn encode_project(workspace_id: &str, project_id: &str) -> String {
    encode_payload(
        PROJECT_PREFIX,
        &json!({ "workspaceId": workspace_id, "projectId": project_id }),
    )
}

pub fn encode_team(workspace_id: &str, team_id: &str) -> String {
    encode_payload(
        TEAM_PREFIX,
        &json!({ "workspaceId": workspace_id, "teamId": team_id }),
    )
}

fn encode_payload(prefix: &str, payload: &Value) -> String {
    format!("{prefix}{}", CODEC.encode(payload.to_string()))
}

pub fn decode_team(source_id: &str) -> Result<TeamSource, LinearError> {
    let object = decode_object(source_id, TEAM_PREFIX).ok_or(LinearError::InvalidTeamSourceId)?;
    Ok(TeamSource {
        workspace_id: required_string(&object, "workspaceId")
            .ok_or(LinearError::InvalidTeamSourceId)?,
        team_id: required_string(&object, "teamId").ok_or(LinearError::InvalidTeamSourceId)?,
    })
}

fn decode_project(source_id: &str) -> Result<ProjectSource, LinearError> {
    let object =
        decode_object(source_id, PROJECT_PREFIX).ok_or(LinearError::InvalidProjectSourceId)?;
    Ok(ProjectSource {
        workspace_id: required_string(&object, "workspaceId")
            .ok_or(LinearError::InvalidProjectSourceId)?,
        project_id: required_string(&object, "projectId")
            .ok_or(LinearError::InvalidProjectSourceId)?,
    })
}

/// Discriminates a source id by its prefix (team ids are checked first) and decodes it.
pub fn parse_source_id(source_id: &str) -> Result<PlatformLinearSource, LinearError> {
    if source_id.starts_with(TEAM_PREFIX) {
        return decode_team(source_id).map(PlatformLinearSource::Team);
    }
    decode_project(source_id).map(PlatformLinearSource::Project)
}

/// The payload after `prefix`, decoded to a JSON object; `None` when the prefix is
/// missing or the payload is not a JSON object.
fn decode_object(source_id: &str, prefix: &str) -> Option<Map<String, Value>> {
    let payload = source_id.strip_prefix(prefix)?;
    match decode_base64url_lossy(payload)? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// A non-empty string field of the payload.
fn required_string(object: &Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)?
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Node's lenient `Buffer.from(text, "base64url").toString("utf8")` then `JSON.parse`:
/// decoding stops at the first `=`, skips characters outside both alphabets, drops a
/// dangling final character, and replaces invalid UTF-8 with U+FFFD.
fn decode_base64url_lossy(payload: &str) -> Option<Value> {
    let mut normalized: String = payload
        .chars()
        .take_while(|c| *c != '=')
        .filter_map(|c| match c {
            '+' => Some('-'),
            '/' => Some('_'),
            c if c.is_ascii_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect();
    if normalized.len() % 4 == 1 {
        normalized.pop();
    }
    let bytes = CODEC.decode(normalized).ok()?;
    serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok()
}
