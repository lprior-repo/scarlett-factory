use std::fmt;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::units::contract::ApiError;

#[derive(Debug, Clone, PartialEq)]
pub enum SystemError {
    Access(ApiError),
    BadRequest(String),
    Store(String),
    Vault(String),
    Resources(String),
}

impl SystemError {
    fn public(&self) -> ApiError {
        match self {
            Self::Access(error) => error.clone(),
            Self::BadRequest(message) => ApiError::bad_request(message.clone()),
            Self::Store(_) => internal("run store operation failed"),
            Self::Vault(_) => internal("secret store operation failed"),
            Self::Resources(_) => internal("resource sampling failed"),
        }
    }
}

fn internal(message: &str) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, message)
}

impl fmt::Display for SystemError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Access(error) => error.fmt(formatter),
            Self::BadRequest(message)
            | Self::Store(message)
            | Self::Vault(message)
            | Self::Resources(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for SystemError {}

impl From<ApiError> for SystemError {
    fn from(error: ApiError) -> Self {
        Self::Access(error)
    }
}

impl IntoResponse for SystemError {
    fn into_response(self) -> Response {
        if matches!(self, Self::Store(_) | Self::Vault(_) | Self::Resources(_)) {
            tracing::error!(error = %self, "system request failed");
        }
        self.public().encode_run_api(None)
    }
}
