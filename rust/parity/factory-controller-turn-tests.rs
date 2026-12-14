use super::{
    ModelSelectionOrigin, TurnReadinessError, TurnStartError, model_selection_origin,
    readiness_error,
};
use serde_json::json;

#[test]
fn unavailable_scoped_model_is_denied_without_becoming_a_storage_failure() {
    assert_eq!(
        readiness_error(TurnStartError::ModelUnavailable),
        TurnReadinessError::ModelUnavailable
    );
}

#[test]
fn storage_failure_remains_an_internal_readiness_error() {
    assert_eq!(
        readiness_error(TurnStartError::Storage(sqlx::Error::PoolClosed)),
        TurnReadinessError::Internal
    );
}

#[test]
fn default_and_explicit_same_model_have_distinct_origins() {
    assert_eq!(
        model_selection_origin(
            &json!({"currentModelId":"openai/default","scarlettModelSelectionSource":"default"}),
            "openai/default"
        ),
        ModelSelectionOrigin::Default
    );
    assert_eq!(
        model_selection_origin(
            &json!({"currentModelId":"openai/default","scarlettModelSelectionSource":"explicit"}),
            "openai/default"
        ),
        ModelSelectionOrigin::Explicit
    );
}

#[test]
fn factory_selection_and_nondefault_legacy_model_are_preserved() {
    assert_eq!(
        model_selection_origin(
            &json!({"factoryModelSelection":{"kind":"pack","packId":"deep"}}),
            "openai/default"
        ),
        ModelSelectionOrigin::Factory
    );
    assert_eq!(
        model_selection_origin(&json!({"currentModelId":"custom/echo"}), "openai/default"),
        ModelSelectionOrigin::LegacyExplicit
    );
}

#[test]
fn ambiguous_legacy_default_and_missing_selection_are_distinguished() {
    assert_eq!(
        model_selection_origin(
            &json!({"currentModelId":"openai/default"}),
            "openai/default"
        ),
        ModelSelectionOrigin::LegacyAmbiguous
    );
    assert_eq!(
        model_selection_origin(&json!({"ownerId":"mastra-code"}), "openai/default"),
        ModelSelectionOrigin::None
    );
}
