use scarlett_core::contracts::model_selection::CredentialScope;
use scarlett_runtime::turn::{controller_title::ControllerTitle, turn_wire::WireKind};
use serde_json::Value;

use super::factory_model_credential_reads::{missing_key, provider_key};
use super::factory_model_projection::get_auth_provider_id;
use super::factory_session_model_policy::{self as policy, Address};
use super::ProjectReads;
use super::factory_js_text::is_whitespace;

pub(super) async fn generate_session_title(
    storage: &ProjectReads,
    session_id: &str,
    thread_id: &str,
    resource_id: &str,
    metadata: &Value,
    transcript: &str,
) -> Result<Option<String>, TitleGenerationError> {
    let policy = policy::resolve(
        &storage.pool,
        "local",
        Address {
            resource: resource_id,
            thread: thread_id,
            session: session_id,
        },
        storage.integrations,
    )
    .await
    .map_err(TitleGenerationError::Storage)?
    .ok_or(TitleGenerationError::Unavailable)?;

    let selection = metadata["factoryModelSelection"]["kind"].as_str();
    let selected_pack_head = policy
        .selected_pack(Some(metadata))
        .and_then(|pack| pack["models"].as_array())
        .and_then(|models| models.first())
        .and_then(|model| model["modelId"].as_str());
    let selected = if matches!(selection, Some("model" | "pack" | "default")) {
        selected_pack_head.or_else(|| metadata["currentModelId"].as_str())
    } else {
        policy.default_model_id()
    }
    .ok_or(TitleGenerationError::Unavailable)?;
    let (provider, model) = selected
        .split_once('/')
        .filter(|(provider, model)| !provider.is_empty() && !model.is_empty())
        .ok_or(TitleGenerationError::Unavailable)?;
    let (wire, credential_provider) = match provider {
        "openai" => (WireKind::OpenAi, get_auth_provider_id(provider)),
        "anthropic" => (WireKind::Anthropic, get_auth_provider_id(provider)),
        _ => return Err(TitleGenerationError::Unavailable),
    };
    let owner = (policy.scope() == CredentialScope::User).then(|| policy.owner());
    let key = provider_key(storage, "local", owner, credential_provider)
        .await
        .map_err(TitleGenerationError::Credential)?
        .ok_or_else(|| {
            TitleGenerationError::MissingCredential(missing_key(owner, provider, model))
        })?;
    ControllerTitle::generate_personal(wire, model, &key, transcript)
        .await
        .map_err(|_| TitleGenerationError::Provider)
}

pub(super) enum TitleGenerationError {
    Storage(sqlx::Error),
    Credential(super::factory_model_credential_reads::CredentialReadError),
    Provider,
    MissingCredential(String),
    Unavailable,
}

const MAX_SESSION_TITLE_LENGTH: usize = 80;

pub(super) fn normalize_session_title(title: &str) -> Option<String> {
    let mut normalized = String::with_capacity(title.len().min(MAX_SESSION_TITLE_LENGTH * 4));
    let mut char_count = 0;
    let mut pending_space = false;
    for c in title.chars() {
        if is_whitespace(c) {
            pending_space = true;
            continue;
        }
        if char_count == MAX_SESSION_TITLE_LENGTH {
            break;
        }
        if pending_space && !normalized.is_empty() {
            if char_count + 1 == MAX_SESSION_TITLE_LENGTH {
                break;
            }
            normalized.push(' ');
            char_count += 1;
        }
        pending_space = false;
        normalized.push(c);
        char_count += 1;
    }
    (!normalized.is_empty()).then_some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_collapse_whitespace_and_cap_at_eighty_code_points() {
        assert_eq!(
            normalize_session_title("  a \n\t b  "),
            Some("a b".to_owned())
        );
        let long = "🙂".repeat(90);
        let capped = normalize_session_title(&long).unwrap_or_default();
        assert_eq!(capped.chars().count(), 80);
        assert_eq!(normalize_session_title(" \n "), None);
    }
}
