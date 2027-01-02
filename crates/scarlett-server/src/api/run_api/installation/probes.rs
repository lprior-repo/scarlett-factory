use std::time::Duration;

use rig_reqwest::reqwest::{Client, Response, StatusCode, Url};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};

use super::model;
use super::store::Upstreams;

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PROBE_BODY_BYTES: usize = 2 * 1024 * 1024;
const DAYTONA_REQUIRED: [&str; 2] = ["write:snapshots", "write:sandboxes"];

#[derive(Clone, Copy)]
pub(super) struct ProviderSpec {
    pub base_url: &'static str,
    pub path: &'static str,
    pub model: &'static str,
    pub secret_name: &'static str,
    pub protocol: Protocol,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Protocol {
    Anthropic,
    OpenAi,
    Gemini,
}

pub(super) fn provider(name: &str) -> Option<ProviderSpec> {
    let spec = match name {
        "anthropic" => ProviderSpec {
            base_url: "https://api.anthropic.com",
            path: "/v1/messages",
            model: "claude-sonnet-4-5",
            secret_name: "ANTHROPIC_API_KEY",
            protocol: Protocol::Anthropic,
        },
        "openai" => ProviderSpec {
            base_url: "https://api.openai.com",
            path: "/v1/chat/completions",
            model: "gpt-5.4-mini",
            secret_name: "OPENAI_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "moonshot" => ProviderSpec {
            base_url: "https://api.moonshot.ai",
            path: "/v1/chat/completions",
            model: "kimi-k2.5",
            secret_name: "MOONSHOT_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "deepseek" => ProviderSpec {
            base_url: "https://api.deepseek.com",
            path: "/v1/chat/completions",
            model: "deepseek-chat",
            secret_name: "DEEPSEEK_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "groq" => ProviderSpec {
            base_url: "https://api.groq.com/openai",
            path: "/v1/chat/completions",
            model: "llama-3.3-70b-versatile",
            secret_name: "GROQ_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "openrouter" => ProviderSpec {
            base_url: "https://openrouter.ai/api",
            path: "/v1/chat/completions",
            model: "openai/gpt-5.4-mini",
            secret_name: "OPENROUTER_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "xai" => ProviderSpec {
            base_url: "https://api.x.ai",
            path: "/v1/chat/completions",
            model: "grok-4-fast",
            secret_name: "XAI_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "mistral" => ProviderSpec {
            base_url: "https://api.mistral.ai",
            path: "/v1/chat/completions",
            model: "mistral-small-latest",
            secret_name: "MISTRAL_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "together" => ProviderSpec {
            base_url: "https://api.together.xyz",
            path: "/v1/chat/completions",
            model: "meta-llama/Llama-3.3-70B-Instruct-Turbo",
            secret_name: "TOGETHER_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "fireworks" => ProviderSpec {
            base_url: "https://api.fireworks.ai/inference",
            path: "/v1/chat/completions",
            model: "accounts/fireworks/models/llama-v3p3-70b-instruct",
            secret_name: "FIREWORKS_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "cerebras" => ProviderSpec {
            base_url: "https://api.cerebras.ai",
            path: "/v1/chat/completions",
            model: "llama-3.3-70b",
            secret_name: "CEREBRAS_API_KEY",
            protocol: Protocol::OpenAi,
        },
        "gemini" | "google" => ProviderSpec {
            base_url: "https://generativelanguage.googleapis.com",
            path: "/v1beta/models/gemini-2.5-flash:generateContent",
            model: "gemini-2.5-flash",
            secret_name: "GEMINI_API_KEY",
            protocol: Protocol::Gemini,
        },
        _ => return None,
    };
    Some(spec)
}

pub(super) fn validate_provider(name: &str) -> Result<ProviderSpec, String> {
    provider(name)
        .ok_or_else(|| format!("provider '{name}' is not configured in the model catalog"))
}

pub(super) fn secret_name(name: &str) -> Result<&'static str, String> {
    validate_provider(name).map(|spec| spec.secret_name)
}

fn endpoint(base: &str, path: &str) -> Result<Url, String> {
    let base = base.trim_end_matches('/');
    let url = Url::parse(&format!("{base}{path}")).map_err(|error| error.to_string())?;
    match url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "install upstream URL must use http or https, got {other}"
            ));
        }
    }
    if url.host_str().is_none() {
        return Err("install upstream URL must include a host".to_owned());
    }
    Ok(url)
}

async fn read_limited(response: Response) -> Result<(StatusCode, String), String> {
    let status = response.status();
    use scarlett_runtime::turn::rig_http::{BoundedError, read_bounded};

    let bytes = read_bounded(response, MAX_PROBE_BODY_BYTES, TIMEOUT).await.map_err(|error| match error {
        BoundedError::Timeout(_) => "Upstream response body timed out".to_owned(),
        BoundedError::Oversize { .. } => "The upstream response is larger than 2 MB".to_owned(),
        other => other.to_string(),
    })?;
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

pub(super) async fn probe_llm(
    client: &Client,
    upstreams: &Upstreams,
    input: &model::LlmTestInput,
) -> Result<(), String> {
    let spec = validate_provider(&input.provider)?;
    let api_key = input.api_key.trim();
    if api_key.is_empty() {
        return Err("api_key is required".to_owned());
    }
    let base = upstreams.provider(&input.provider).unwrap_or(spec.base_url);
    let url = endpoint(base, spec.path)?;
    let request = match spec.protocol {
        Protocol::Anthropic => client
            .post(url)
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": spec.model,
                "max_tokens": 8,
                "messages": [{"role": "user", "content": "Reply with OK"}],
            })),
        Protocol::OpenAi => client.post(url).bearer_auth(api_key).json(&json!({
            "model": spec.model,
            "max_tokens": 8,
            "messages": [{"role": "user", "content": "Reply with OK"}],
            "stream": false,
        })),
        Protocol::Gemini => client
            .post(url)
            .header("x-goog-api-key", api_key)
            .json(&json!({
                "contents": [{"parts": [{"text": "Reply with OK"}]}],
            })),
    };
    let response = request
        .timeout(TIMEOUT)
        .send()
        .await
        .map_err(|error| format!("LLM provider validation request failed: {error}"))?;
    let (status, body) = read_limited(response)
        .await
        .map_err(|error| format!("LLM provider validation request failed: {error}"))?;
    if !status.is_success() {
        return Err(format!(
            "LLM provider validation request failed: upstream returned {status}"
        ));
    }
    let parsed: Value = serde_json::from_str(&body)
        .map_err(|_| "LLM provider validation request failed: invalid JSON response".to_owned())?;
    let answered = match spec.protocol {
        Protocol::Anthropic => parsed
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|content| !content.is_empty()),
        Protocol::OpenAi => parsed
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .is_some(),
        Protocol::Gemini => parsed.get("candidates").and_then(Value::as_array).is_some(),
    };
    if answered {
        Ok(())
    } else {
        Err("LLM provider validation request failed: response contained no completion".to_owned())
    }
}

#[derive(Debug, Deserialize)]
struct GithubUser {
    login: String,
}

pub(super) async fn probe_github_token(
    client: &Client,
    upstreams: &Upstreams,
    token: &str,
) -> Result<String, String> {
    let url = endpoint(&upstreams.github, "/user")?;
    let response = client
        .get(url)
        .bearer_auth(token)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "run-api-server")
        .timeout(TIMEOUT)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let (status, body) = read_limited(response).await?;
    if !status.is_success() {
        return Err(format!("GitHub returned {status}"));
    }
    let user: GithubUser = serde_json::from_str(&body)
        .map_err(|error| format!("Failed to parse GitHub user response: {error}"))?;
    Ok(user.login)
}

#[derive(Deserialize)]
pub(super) struct AppConversion {
    pub id: i64,
    pub slug: String,
    pub client_id: String,
    pub client_secret: String,
    pub webhook_secret: Option<String>,
    pub pem: String,
}

impl std::fmt::Debug for AppConversion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("AppConversion")
            .field("id", &self.id)
            .field("slug", &self.slug)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[test]
fn app_conversion_debug_omits_every_secret() {
    let app: AppConversion = serde_json::from_value(json!({
        "id": 24, "slug": "fixture-app", "client_id": "private-id-fixture",
        "client_secret": "private-client-fixture", "webhook_secret": "private-hook-fixture",
        "pem": "private-pem-fixture"
    })).expect("manifest conversion response");
    let debug = format!("{app:?} {app:#?}");
    assert!(debug.contains("fixture-app"));
    assert!(!debug.contains("private-"));
}

pub(super) async fn exchange_app_code(
    client: &Client,
    upstreams: &Upstreams,
    code: &str,
) -> Result<AppConversion, String> {
    if !model::valid_manifest_code(code) {
        return Err("install GitHub manifest code is not in the expected format".to_owned());
    }
    let mut url = endpoint(&upstreams.github, "/app-manifests/")?;
    url.path_segments_mut()
        .map_err(|_| "install upstream URL cannot be a base".to_owned())?
        .push(code)
        .push("conversions");
    let response = client
        .post(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "run-api-server")
        .timeout(TIMEOUT)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("GitHub manifest conversion failed ({status})"));
    }
    let (_, body) = read_limited(response).await?;
    serde_json::from_str(&body)
        .map_err(|error| format!("Failed to parse GitHub manifest conversion response: {error}"))
}

pub(super) async fn probe_docker() -> Result<(), String> {
    let output = tokio::time::timeout(
        TIMEOUT,
        tokio::process::Command::new("docker")
            .args(["version", "--format", "{{.Server.Version}}"])
            .output(),
    )
    .await
    .map_err(|_| "Docker validation timed out".to_owned())?
    .map_err(|error| format!("Docker is not available: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err("Docker is installed, but its daemon is not reachable.".to_owned())
    }
}

pub(super) async fn probe_local_store(root: &str) -> Result<(), String> {
    let root = std::path::PathBuf::from(root);
    let probe = root.join(format!(".install-probe-{}", store_nonce()?));
    tokio::time::timeout(TIMEOUT, async {
        tokio::fs::create_dir_all(&root)
            .await
            .map_err(|error| format!("Object store directory is not writable: {error}"))?;
        tokio::fs::write(&probe, b"install")
            .await
            .map_err(|error| format!("Object store directory is not writable: {error}"))?;
        let contents = tokio::fs::read(&probe)
            .await
            .map_err(|error| format!("Object store probe could not be read: {error}"))?;
        if contents != b"install" {
            return Err("Object store probe returned different contents".to_owned());
        }
        tokio::fs::remove_file(&probe)
            .await
            .map_err(|error| format!("Object store probe could not be removed: {error}"))?;
        Ok(())
    })
    .await
    .map_err(|_| "Local object store validation timed out".to_owned())?
}

fn store_nonce() -> Result<String, String> {
    let mut bytes = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Could not generate local object store probe name".to_owned())?;
    Ok(hex::encode(bytes))
}

pub(super) async fn probe_daytona(
    client: &Client,
    upstreams: &Upstreams,
    api_key: &str,
) -> Result<(), String> {
    let sandboxes = endpoint(&upstreams.daytona, "/sandbox")?;
    let response = client
        .get(sandboxes)
        .query(&[("limit", "1")])
        .bearer_auth(api_key)
        .timeout(TIMEOUT)
        .send()
        .await
        .map_err(|error| format!("daytona credential validation failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "daytona credential validation failed: failed to reach Daytona: {}",
            response.status()
        ));
    }
    let current = endpoint(&upstreams.daytona, "/api-keys/current")?;
    let response = client
        .get(current)
        .bearer_auth(api_key)
        .timeout(TIMEOUT)
        .send()
        .await
        .map_err(|error| format!("daytona credential validation failed: {error}"))?;
    let (status, body) = read_limited(response).await?;
    let permissions: Vec<String> = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|body| body.get("permissions").cloned())
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    let missing: Vec<&str> = DAYTONA_REQUIRED
        .into_iter()
        .filter(|required| !permissions.iter().any(|held| held == required))
        .collect();
    if status == StatusCode::UNAUTHORIZED && missing.is_empty() {
        return Err(
            "daytona credential validation failed: failed to authenticate with Daytona: the credential was rejected"
                .to_owned(),
        );
    }
    if !status.is_success() && status != StatusCode::UNAUTHORIZED {
        return Err(format!(
            "daytona credential validation failed: failed to reach Daytona: {status}"
        ));
    }
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Daytona API key is missing required scopes: {}. Regenerate the key with all snapshot and sandbox scopes.",
        missing.join(", ")
    ))
}

#[derive(Clone)]
pub(super) struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}

pub(super) fn runtime_aws_credentials() -> Option<AwsCredentials> {
    let access_key_id = crate::launch_environment::var("AWS_ACCESS_KEY_ID")?;
    let secret_access_key = crate::launch_environment::var("AWS_SECRET_ACCESS_KEY")?;
    Some(AwsCredentials {
        access_key_id,
        secret_access_key,
        session_token: crate::launch_environment::var("AWS_SESSION_TOKEN"),
    })
}

pub(super) async fn probe_s3(
    client: &Client,
    endpoint: Option<String>,
    bucket: &str,
    region: &str,
    credentials: &AwsCredentials,
) -> Result<(), String> {
    let store = scarlett_runtime::artifacts::s3::S3Artifacts::new(
        client.clone(),
        endpoint,
        bucket.to_owned(),
        region.to_owned(),
        scarlett_runtime::artifacts::s3::AwsCredentials {
            access_key_id: credentials.access_key_id.clone(),
            secret_access_key: credentials.secret_access_key.clone(),
            session_token: credentials.session_token.clone(),
        },
    )
    .map_err(|error| error.to_string())?;
    store.verify().await.map_err(|error| match error {
        scarlett_runtime::artifacts::s3::S3ArtifactError::NotFound(_) => {
            format!("Bucket {bucket} was not found.")
        }
        scarlett_runtime::artifacts::s3::S3ArtifactError::Unauthorized => format!(
            "Could not access bucket {bucket} in region {region} with the selected credentials."
        ),
        other => format!("S3 artifact verification failed: {other}"),
    })
}

pub(super) fn object_store_credentials(
    state: &Value,
    secrets: &Value,
) -> Result<Option<AwsCredentials>, String> {
    if state.get("provider").and_then(Value::as_str) != Some("s3") {
        return Ok(None);
    }
    let manual = Some(secrets).filter(|value| !value.is_null());
    if let Some(manual) = manual {
        let access_key_id = manual
            .get("access_key_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "AWS access key id is missing".to_owned())?;
        let secret_access_key = manual
            .get("secret_access_key")
            .and_then(Value::as_str)
            .ok_or_else(|| "AWS secret access key is missing".to_owned())?;
        return Ok(Some(AwsCredentials {
            access_key_id: access_key_id.to_owned(),
            secret_access_key: secret_access_key.to_owned(),
            session_token: None,
        }));
    }
    runtime_aws_credentials().map(Some).ok_or_else(|| {
        "Runtime AWS credentials are not available in this server environment.".to_owned()
    })
}
