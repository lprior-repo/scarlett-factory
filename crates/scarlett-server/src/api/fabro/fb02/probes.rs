use std::collections::BTreeMap;
use std::time::Duration;

use rig_reqwest::reqwest::{Client, Response, StatusCode, Url};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Digest;

use super::model;
use super::store::Upstreams;

const TIMEOUT: Duration = Duration::from_secs(30);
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
    let bytes = tokio::time::timeout(TIMEOUT, response.bytes())
        .await
        .map_err(|_| "Upstream response body timed out".to_owned())?
        .map_err(|error| error.to_string())?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("The upstream response is larger than 2 MB".to_owned());
    }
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
        .header("User-Agent", "fabro-server")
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

#[derive(Debug, Deserialize)]
pub(super) struct AppConversion {
    pub id: i64,
    pub slug: String,
    pub client_id: String,
    pub client_secret: String,
    pub webhook_secret: Option<String>,
    pub pem: String,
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
        .header("User-Agent", "fabro-server")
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
    upstreams: &Upstreams,
    bucket: &str,
    region: &str,
    credentials: &AwsCredentials,
) -> Result<(), String> {
    let (url, host) = match &upstreams.s3_endpoint {
        Some(base) => {
            let url = endpoint(base, "/")?;
            let host = match url.port() {
                Some(port) => format!("{}:{port}", url.host_str().unwrap_or_default()),
                None => url.host_str().unwrap_or_default().to_owned(),
            };
            let path = format!("/{bucket}");
            let query = "delimiter=%2F&list-type=2&prefix=artifacts%2F";
            let url = endpoint(
                &format!("{}{}", base.trim_end_matches('/'), path),
                &format!("?{query}"),
            )?;
            (url, host)
        }
        None => {
            let host = format!("{bucket}.s3.{region}.amazonaws.com");
            let query = "delimiter=%2F&list-type=2&prefix=artifacts%2F";
            let url = endpoint(&format!("https://{host}"), &format!("/?{query}"))?;
            (url, host)
        }
    };
    let query = "delimiter=%2F&list-type=2&prefix=artifacts%2F";
    let now = chrono::Utc::now();
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date = now.format("%Y%m%d").to_string();
    let payload_hash = hex::encode(sha2::Sha256::digest(b""));
    let mut headers = BTreeMap::from([
        ("host".to_owned(), host.clone()),
        ("x-amz-content-sha256".to_owned(), payload_hash.clone()),
        ("x-amz-date".to_owned(), amz_date.clone()),
    ]);
    if let Some(token) = &credentials.session_token {
        headers.insert("x-amz-security-token".to_owned(), token.clone());
    }
    let canonical_headers = headers
        .iter()
        .map(|(name, value)| format!("{name}:{}\n", value.trim()))
        .collect::<String>();
    let signed_headers = headers
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(";");
    let canonical_path = url.path();
    let canonical = format!(
        "GET\n{canonical_path}\n{query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let scope = format!("{date}/{region}/s3/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex::encode(sha2::Sha256::digest(canonical.as_bytes()))
    );
    let key = signing_key(&credentials.secret_access_key, &date, region, "s3")?;
    let signature = hex::encode(hmac_sha256(&key, to_sign.as_bytes())?);
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        credentials.access_key_id
    );
    let mut request = client
        .get(url)
        .header("x-amz-date", amz_date)
        .header("x-amz-content-sha256", payload_hash)
        .header("authorization", authorization)
        .timeout(TIMEOUT);
    if let Some(token) = &credentials.session_token {
        request = request.header("x-amz-security-token", token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("Could not reach S3: {error}"))?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let (_, body) = read_limited(response)
        .await
        .unwrap_or((status, String::new()));
    Err(classify_s3_error(status, bucket, region, &body))
}

fn classify_s3_error(status: StatusCode, bucket: &str, region: &str, body: &str) -> String {
    if status == StatusCode::NOT_FOUND || body.contains("NoSuchBucket") {
        return format!("Bucket {bucket} was not found.");
    }
    if body.contains("AuthorizationHeaderMalformed")
        || body.contains("incorrectly configured region")
    {
        return format!(
            "Bucket {bucket} is not reachable in region {region}. Verify the AWS region and try again."
        );
    }
    if status == StatusCode::FORBIDDEN || status == StatusCode::UNAUTHORIZED {
        if body.contains("AccessDenied") {
            return "Fabro reached the bucket but could not verify access to artifacts/. Validation requires bucket list access plus object access under that prefix.".to_owned();
        }
        return format!(
            "Could not access bucket {bucket} in region {region} with the selected credentials."
        );
    }
    format!("Could not access bucket {bucket} in region {region} with the selected credentials.")
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> Result<Vec<u8>, String> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key)
        .map_err(|_| "invalid HMAC key length".to_owned())?;
    mac.update(message);
    Ok(mac.finalize().into_bytes().to_vec())
}

fn signing_key(secret: &str, date: &str, region: &str, service: &str) -> Result<Vec<u8>, String> {
    let date_key = hmac_sha256(format!("AWS4{secret}").as_bytes(), date.as_bytes())?;
    let region_key = hmac_sha256(&date_key, region.as_bytes())?;
    let service_key = hmac_sha256(&region_key, service.as_bytes())?;
    hmac_sha256(&service_key, b"aws4_request")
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
