use std::str::FromStr;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request};
use axum::http::request::Parts;
use serde::de::DeserializeOwned;

use super::RunsState;
use super::access::{Caller, Capability, Scope, admit};
use super::codec::RunId;
use super::error::{ApiError, Failure};

pub struct Call {
    caller: Box<dyn Caller>,
    parts: Parts,
    body: Body,
}

impl FromRequest<RunsState> for Call {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &RunsState) -> Result<Self, ApiError> {
        let caller = state.access.authenticate(&request).await?;
        let (parts, body) = request.into_parts();
        Ok(Self {
            caller,
            parts,
            body,
        })
    }
}

impl Call {
    pub async fn admit(&mut self, capability: Capability) -> Result<Scope, ApiError> {
        admit(self.caller.as_ref(), &self.parts, capability).await
    }

    pub async fn admit_run(&mut self) -> Result<(Scope, RunId), Failure> {
        let id = self.run_id().await?;
        let scope = self.admit(Capability::RunTarget(id)).await?;
        Ok((scope, id))
    }

    pub async fn run_id(&mut self) -> Result<RunId, Failure> {
        let Path(raw) = Path::<String>::from_request_parts(&mut self.parts, &())
            .await
            .map_err(Failure::rejected)?;
        RunId::from_str(&raw).map_err(|_| ApiError::bad_request("Invalid run ID.").into())
    }

    pub fn raw_query(&self) -> Option<&str> {
        self.parts.uri.query()
    }

    pub fn query<T: DeserializeOwned>(&self) -> Result<T, Failure> {
        let Query(query) = Query::try_from_uri(&self.parts.uri).map_err(Failure::rejected)?;
        Ok(query)
    }

    pub async fn bytes(self) -> Result<Bytes, Failure> {
        let request = Request::from_parts(self.parts, self.body);
        Bytes::from_request(request, &())
            .await
            .map_err(Failure::rejected)
    }

    pub async fn json<T: DeserializeOwned>(self) -> Result<T, Failure> {
        let request = Request::from_parts(self.parts, self.body);
        let Json(body) = Json::<T>::from_request(request, &())
            .await
            .map_err(Failure::rejected)?;
        Ok(body)
    }
}
