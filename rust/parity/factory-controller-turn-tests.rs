use super::{TurnReadinessError, TurnStartError, readiness_error};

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
fn missing_scoped_credential_is_deferred_without_becoming_storage_failure() {
    assert_eq!(
        readiness_error(TurnStartError::CredentialUnavailable(
            "missing synthetic key".into()
        )),
        TurnReadinessError::CredentialUnavailable
    );
}
