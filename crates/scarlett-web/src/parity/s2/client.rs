use std::fmt::{self, Display};
use std::future::Future;
use std::pin::Pin;

use gloo_net::http::{Request, Response};
use serde::{Serialize, de::DeserializeOwned};

use super::model::{
    Finish, GithubManifest, GithubManifestInput, LlmProviderInput, ObjectStorePayload,
    SandboxPayload, Session,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientError {
    Transport(String),
    Http { status: u16, detail: Option<String> },
    Decode(String),
}

impl ClientError {
    pub fn message(&self, fallback: &str) -> String {
        match self {
            Self::Transport(message) | Self::Decode(message) => message.clone(),
            Self::Http { status, detail } => detail
                .clone()
                .unwrap_or_else(|| format!("{fallback} ({status})")),
        }
    }
}

impl Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(message) | Self::Decode(message) => formatter.write_str(message),
            Self::Http {
                status,
                detail: Some(detail),
            } => write!(formatter, "{detail} ({status})"),
            Self::Http {
                status,
                detail: None,
            } => write!(formatter, "HTTP {status}"),
        }
    }
}

pub type ClientFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, ClientError>> + 'a>>;

pub trait InstallClient {
    fn session<'a>(&'a self, token: &'a str) -> ClientFuture<'a, Session>;
    fn save_server<'a>(&'a self, token: &'a str, canonical_url: &'a str) -> ClientFuture<'a, ()>;
    fn test_object_store<'a>(
        &'a self,
        token: &'a str,
        input: &'a ObjectStorePayload,
    ) -> ClientFuture<'a, ()>;
    fn save_object_store<'a>(
        &'a self,
        token: &'a str,
        input: &'a ObjectStorePayload,
    ) -> ClientFuture<'a, ()>;
    fn test_sandbox<'a>(
        &'a self,
        token: &'a str,
        input: &'a SandboxPayload,
    ) -> ClientFuture<'a, ()>;
    fn save_sandbox<'a>(
        &'a self,
        token: &'a str,
        input: &'a SandboxPayload,
    ) -> ClientFuture<'a, ()>;
    fn test_llm<'a>(&'a self, token: &'a str, input: &'a LlmProviderInput) -> ClientFuture<'a, ()>;
    fn save_llm<'a>(
        &'a self,
        token: &'a str,
        providers: &'a [LlmProviderInput],
    ) -> ClientFuture<'a, ()>;
    fn test_github_token<'a>(
        &'a self,
        token: &'a str,
        github_token: &'a str,
    ) -> ClientFuture<'a, String>;
    fn save_github_token<'a>(
        &'a self,
        token: &'a str,
        github_token: &'a str,
        username: &'a str,
    ) -> ClientFuture<'a, ()>;
    fn github_manifest<'a>(
        &'a self,
        token: &'a str,
        input: &'a GithubManifestInput,
    ) -> ClientFuture<'a, GithubManifest>;
    fn finish<'a>(&'a self, token: &'a str) -> ClientFuture<'a, Finish>;
    fn health(&self) -> ClientFuture<'static, Health>;
    fn bounded_health(&self, timeout_ms: u32) -> ClientFuture<'static, Health> {
        let request = self.health();
        Box::pin(async move {
            let deadline = gloo_timers::future::TimeoutFuture::new(timeout_ms);
            futures::pin_mut!(request);
            match futures::future::select(request, deadline).await {
                futures::future::Either::Left((result, _)) => result,
                futures::future::Either::Right(((), _)) => {
                    Err(ClientError::Transport("Health request timed out.".into()))
                }
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    pub status: u16,
    pub mode: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HttpInstallClient;

impl HttpInstallClient {
    async fn send(request: Request) -> Result<Response, ClientError> {
        let response = request
            .send()
            .await
            .map_err(|error| ClientError::Transport(error.to_string()))?;
        if response.ok() {
            return Ok(response);
        }
        let status = response.status();
        let detail = response
            .text()
            .await
            .ok()
            .and_then(|body| error_detail(&body));
        Err(ClientError::Http { status, detail })
    }

    async fn empty(request: Request, fallback: &str) -> Result<(), ClientError> {
        Self::send(request)
            .await
            .map(|_| ())
            .map_err(|error| with_fallback(error, fallback))
    }

    async fn decode<T: DeserializeOwned>(
        request: Request,
        fallback: &str,
    ) -> Result<T, ClientError> {
        let response = Self::send(request)
            .await
            .map_err(|error| with_fallback(error, fallback))?;
        response
            .json()
            .await
            .map_err(|error| ClientError::Decode(error.to_string()))
    }

    fn authorized(
        method: gloo_net::http::Method,
        path: &str,
        token: &str,
    ) -> gloo_net::http::RequestBuilder {
        gloo_net::http::RequestBuilder::new(path)
            .method(method)
            .header("accept", "application/json")
            .header("authorization", &format!("Bearer {token}"))
    }
}

fn with_fallback(error: ClientError, fallback: &str) -> ClientError {
    match error {
        ClientError::Http {
            status,
            detail: None,
        } => ClientError::Http {
            status,
            detail: Some(format!("{fallback} ({status})")),
        },
        other => other,
    }
}

fn error_detail(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value
        .get("errors")?
        .as_array()?
        .first()?
        .get("detail")?
        .as_str()
        .filter(|detail| !detail.trim().is_empty())
        .map(str::to_owned)
}

#[derive(Serialize)]
struct ServerInput<'a> {
    canonical_url: &'a str,
}

#[derive(Serialize)]
struct LlmInput<'a> {
    providers: &'a [LlmProviderInput],
}

#[derive(Serialize)]
struct GithubTokenInput<'a> {
    token: &'a str,
}

#[derive(Serialize)]
struct GithubTokenSave<'a> {
    token: &'a str,
    username: &'a str,
}

#[derive(serde::Deserialize)]
struct GithubUsername {
    username: String,
}

impl InstallClient for HttpInstallClient {
    fn session<'a>(&'a self, token: &'a str) -> ClientFuture<'a, Session> {
        Box::pin(async move {
            Self::decode(
                Self::authorized(gloo_net::http::Method::GET, "/install/session", token).build()?,
                "install session request failed",
            )
            .await
        })
    }

    fn save_server<'a>(&'a self, token: &'a str, canonical_url: &'a str) -> ClientFuture<'a, ()> {
        Box::pin(async move {
            let request = Self::authorized(gloo_net::http::Method::PUT, "/install/server", token)
                .json(&ServerInput { canonical_url })?;
            Self::empty(request, "Failed to save server settings.").await
        })
    }

    fn test_object_store<'a>(
        &'a self,
        token: &'a str,
        input: &'a ObjectStorePayload,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move {
            let request = Self::authorized(
                gloo_net::http::Method::POST,
                "/install/object-store/test",
                token,
            )
            .json(input)?;
            Self::empty(request, "Failed to validate object-store settings.").await
        })
    }

    fn save_object_store<'a>(
        &'a self,
        token: &'a str,
        input: &'a ObjectStorePayload,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move {
            let request =
                Self::authorized(gloo_net::http::Method::PUT, "/install/object-store", token)
                    .json(input)?;
            Self::empty(request, "Failed to save object-store settings.").await
        })
    }

    fn test_sandbox<'a>(
        &'a self,
        token: &'a str,
        input: &'a SandboxPayload,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move {
            let request =
                Self::authorized(gloo_net::http::Method::POST, "/install/sandbox/test", token)
                    .json(input)?;
            Self::empty(request, "Failed to validate sandbox settings.").await
        })
    }

    fn save_sandbox<'a>(
        &'a self,
        token: &'a str,
        input: &'a SandboxPayload,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move {
            let request = Self::authorized(gloo_net::http::Method::PUT, "/install/sandbox", token)
                .json(input)?;
            Self::empty(request, "Failed to save sandbox settings.").await
        })
    }

    fn test_llm<'a>(&'a self, token: &'a str, input: &'a LlmProviderInput) -> ClientFuture<'a, ()> {
        Box::pin(async move {
            let request =
                Self::authorized(gloo_net::http::Method::POST, "/install/llm/test", token)
                    .json(input)?;
            Self::empty(request, "Failed to validate LLM settings.").await
        })
    }

    fn save_llm<'a>(
        &'a self,
        token: &'a str,
        providers: &'a [LlmProviderInput],
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move {
            let request = Self::authorized(gloo_net::http::Method::PUT, "/install/llm", token)
                .json(&LlmInput { providers })?;
            Self::empty(request, "Failed to save LLM settings.").await
        })
    }

    fn test_github_token<'a>(
        &'a self,
        token: &'a str,
        github_token: &'a str,
    ) -> ClientFuture<'a, String> {
        Box::pin(async move {
            let request = Self::authorized(
                gloo_net::http::Method::POST,
                "/install/github/token/test",
                token,
            )
            .json(&GithubTokenInput {
                token: github_token,
            })?;
            let response: GithubUsername =
                Self::decode(request, "Failed to start GitHub setup.").await?;
            Ok(response.username)
        })
    }

    fn save_github_token<'a>(
        &'a self,
        token: &'a str,
        github_token: &'a str,
        username: &'a str,
    ) -> ClientFuture<'a, ()> {
        Box::pin(async move {
            let request =
                Self::authorized(gloo_net::http::Method::PUT, "/install/github/token", token)
                    .json(&GithubTokenSave {
                        token: github_token,
                        username,
                    })?;
            Self::empty(request, "Failed to start GitHub setup.").await
        })
    }

    fn github_manifest<'a>(
        &'a self,
        token: &'a str,
        input: &'a GithubManifestInput,
    ) -> ClientFuture<'a, GithubManifest> {
        Box::pin(async move {
            let request = Self::authorized(
                gloo_net::http::Method::POST,
                "/install/github/app/manifest",
                token,
            )
            .json(input)?;
            Self::decode(request, "Failed to start GitHub setup.").await
        })
    }

    fn finish<'a>(&'a self, token: &'a str) -> ClientFuture<'a, Finish> {
        Box::pin(async move {
            Self::decode(
                Self::authorized(gloo_net::http::Method::POST, "/install/finish", token).build()?,
                "Install finish request failed",
            )
            .await
        })
    }

    fn health(&self) -> ClientFuture<'static, Health> {
        Box::pin(async move {
            #[cfg(target_arch = "wasm32")]
            {
                Self::health_request(None).await
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                Self::health_request().await
            }
        })
    }

    fn bounded_health(&self, timeout_ms: u32) -> ClientFuture<'static, Health> {
        let _ = self;
        Box::pin(async move {
            #[cfg(target_arch = "wasm32")]
            {
                let controller = web_sys::AbortController::new()
                    .map_err(|error| ClientError::Transport(format!("{error:?}")))?;
                let timer = gloo_timers::callback::Timeout::new(timeout_ms, {
                    let controller = controller.clone();
                    move || controller.abort()
                });
                let result = Self::health_request(Some(&controller.signal())).await;
                drop(timer);
                result
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let request = Self::health_request();
                let deadline = gloo_timers::future::TimeoutFuture::new(timeout_ms);
                futures::pin_mut!(request);
                match futures::future::select(request, deadline).await {
                    futures::future::Either::Left((result, _)) => result,
                    futures::future::Either::Right(((), _)) => {
                        Err(ClientError::Transport("Health request timed out.".into()))
                    }
                }
            }
        })
    }
}

impl HttpInstallClient {
    async fn health_request(
        #[cfg(target_arch = "wasm32")] signal: Option<&web_sys::AbortSignal>,
    ) -> Result<Health, ClientError> {
        let request = Request::get("/health");
        #[cfg(target_arch = "wasm32")]
        let request = request.abort_signal(signal);
        let response = request
            .send()
            .await
            .map_err(|error| ClientError::Transport(error.to_string()))?;
        let status = response.status();
        if !response.ok() {
            return Err(ClientError::Http {
                status,
                detail: None,
            });
        }
        let body: serde_json::Value = response
            .json()
            .await
            .map_err(|error| ClientError::Decode(error.to_string()))?;
        Ok(Health {
            status,
            mode: body
                .get("mode")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
        })
    }
}

impl From<gloo_net::Error> for ClientError {
    fn from(error: gloo_net::Error) -> Self {
        Self::Transport(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_use_the_first_detail_and_status_fallback() {
        assert_eq!(
            error_detail(r#"{"errors":[{"detail":"Invalid token"}]}"#).as_deref(),
            Some("Invalid token")
        );
        assert_eq!(error_detail(r#"{"errors":[{"detail":"  "}]}"#), None);
        assert_eq!(error_detail("not json"), None);
        assert_eq!(
            ClientError::Http {
                status: 422,
                detail: None
            }
            .message("Failed to save server settings."),
            "Failed to save server settings. (422)"
        );
        assert_eq!(
            ClientError::Http {
                status: 401,
                detail: Some("Invalid token".into())
            }
            .message("ignored"),
            "Invalid token"
        );
        assert_eq!(
            ClientError::Transport("NetworkError".into()).message("ignored"),
            "NetworkError"
        );
    }
}
