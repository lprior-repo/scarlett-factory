use super::project::Scope;
use super::protocol::{Context, RpcError};
use super::registry::ID;
use super::{StatusCode, Value, json};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use scarlett_runtime::artifacts::{ArtifactStore, access::AuthorizedAccess};
use scarlett_runtime::pg::mcp_server::project_repository_ids;
use std::io;
use std::path::PathBuf;

const READ_LIMIT: u64 = 1_048_576;
const SCHEME: &str = "scarlett://artifact/";
const MIME: &str = "application/octet-stream";

#[derive(Debug)]
pub(super) enum ResourceError {
    NotFound(String),
    TooLarge { uri: String, bytes: u64 },
    Internal,
}

impl ResourceError {
    fn internal(error: impl std::fmt::Display) -> Self {
        tracing::error!(%error, "MCP resource request failed");
        Self::Internal
    }

    pub(super) fn message(&self) -> String {
        match self {
            Self::NotFound(uri) => format!("Resource '{uri}' not found on server '{ID}'"),
            Self::TooLarge { uri, bytes } => {
                format!("Resource '{uri}' is {bytes} bytes; the limit is {READ_LIMIT} bytes")
            }
            Self::Internal => "Resource request failed".to_owned(),
        }
    }

    pub(super) fn status(&self) -> StatusCode {
        match self {
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub(super) fn rpc(&self) -> RpcError {
        let error = RpcError::new(
            match self {
                Self::NotFound(_) => -32602,
                Self::TooLarge { .. } => -32600,
                Self::Internal => -32603,
            },
            self.message(),
        );
        match self {
            Self::NotFound(uri) => error.data(json!({"uri":uri})),
            Self::TooLarge { bytes, .. } => error.data(json!({"size":bytes})),
            Self::Internal => error,
        }
    }
}

async fn accesses(scope: &Scope) -> Result<Vec<AuthorizedAccess>, ResourceError> {
    let repositories = project_repository_ids(&scope.pool, scope.project.key())
        .await
        .map_err(ResourceError::internal)?;
    std::iter::once(None)
        .chain(repositories.iter().map(|id| Some(id.as_str())))
        .map(|repository| {
            AuthorizedAccess::for_verified_project(
                &scope.project.org_id,
                &scope.project.project_id,
                repository,
            )
        })
        .collect::<io::Result<_>>()
        .map_err(ResourceError::internal)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, ResourceError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(ResourceError::internal)?
        .map_err(ResourceError::internal)
}

pub(super) async fn rpc_list(context: &Context<'_>) -> Result<Value, RpcError> {
    let root = context.server.settings.host.artifact_store.clone();
    list(&context.scope().await?, root)
        .await
        .map_err(|error| error.rpc())
}

pub(super) async fn rpc_read(
    context: &Context<'_>,
    params: Option<&serde_json::Map<String, Value>>,
) -> Result<Value, RpcError> {
    let uri = params
        .and_then(|params| params.get("uri"))
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::new(-32602, "Invalid params"))?;
    let root = context.server.settings.host.artifact_store.clone();
    read(&context.scope().await?, uri, root)
        .await
        .map_err(|error| error.rpc())
}

pub(super) async fn list(scope: &Scope, root: Option<PathBuf>) -> Result<Value, ResourceError> {
    let accesses = accesses(scope).await?;
    let Some(root) = root else {
        return Ok(json!({"resources":[]}));
    };
    let artifacts = blocking(move || {
        let store = ArtifactStore::open(&root)?;
        let mut artifacts = std::collections::BTreeMap::new();
        for access in &accesses {
            for artifact in store.list_scoped(access)? {
                artifacts.insert(artifact.digest, artifact.bytes);
            }
        }
        Ok(artifacts)
    })
    .await?;
    let resources = artifacts
        .into_iter()
        .map(|(digest, bytes)| {
            json!({
                "uri":format!("{SCHEME}{digest}"),
                "name":digest,
                "description":format!("Artifact {digest} ({bytes} bytes)"),
                "mimeType":MIME
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"resources":resources}))
}

pub(super) async fn read(
    scope: &Scope,
    uri: &str,
    root: Option<PathBuf>,
) -> Result<Value, ResourceError> {
    let missing = || ResourceError::NotFound(uri.to_owned());
    let digest = uri
        .strip_prefix(SCHEME)
        .filter(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or_else(missing)?
        .to_owned();
    let accesses = accesses(scope).await?;
    let root = root.ok_or_else(missing)?;
    enum Found {
        Nothing,
        Oversize(u64),
        Content(Vec<u8>),
    }
    let found = blocking(move || {
        let store = ArtifactStore::open(&root)?;
        for access in &accesses {
            if let Some(bytes) = store.scoped_bytes(&digest, access)? {
                return if bytes > READ_LIMIT {
                    Ok(Found::Oversize(bytes))
                } else {
                    store.get_scoped(&digest, access).map(Found::Content)
                };
            }
        }
        Ok(Found::Nothing)
    })
    .await?;
    let mut content = json!({"uri":uri});
    match found {
        Found::Nothing => return Err(missing()),
        Found::Oversize(bytes) => {
            return Err(ResourceError::TooLarge {
                uri: uri.to_owned(),
                bytes,
            });
        }
        Found::Content(bytes) => match String::from_utf8(bytes) {
            Ok(text) => content["text"] = Value::String(text),
            Err(error) => {
                content["blob"] = Value::String(BASE64_STANDARD.encode(error.as_bytes()));
            }
        },
    }
    content["mimeType"] = json!(MIME);
    Ok(json!({"contents":[content]}))
}
