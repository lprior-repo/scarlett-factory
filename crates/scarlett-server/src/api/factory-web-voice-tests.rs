use super::*;
use serde_json::Value;

const HTTP: &str = include_str!("../../../../rust/parity/web-voice-original.json");
const PROVIDER: &str = include_str!("../../../../rust/parity/web-voice-provider-original.json");

fn recording() -> Value {
    serde_json::from_str(HTTP).expect("valid recording")
}

fn recorded(name: &str) -> Value {
    recording()["requests"]
        .as_array()
        .expect("requests")
        .iter()
        .find(|row| row["name"] == name)
        .cloned()
        .unwrap_or_else(|| panic!("no recorded case {name}"))
}

fn status_of(row: &Value) -> StatusCode {
    StatusCode::from_u16(row["status"].as_u64().expect("status") as u16).expect("valid status")
}

async fn response_json(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("readable body");
    (status, serde_json::from_slice(&bytes).expect("json body"))
}

struct RateTestKey(String);

impl RateTestKey {
    fn new(label: &str) -> Self {
        Self(format!("{label}:{}", rate_reservation_id()))
    }
}

impl Drop for RateTestKey {
    fn drop(&mut self) {
        rate_hits()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

fn user_keys() -> Vec<ApiKey> {
    [
        ("openai-codex", "synthetic-local-openai"),
        ("mistral", "synthetic-local-mistral"),
    ]
    .into_iter()
    .map(|(provider, key)| ApiKey {
        provider: provider.to_owned(),
        key: Some(key.to_owned()),
    })
    .collect()
}

#[test]
fn rejected_settings_bodies_match_the_original() {
    let refused = [
        "put_invalid_model",
        "put_unknown_provider",
        "put_missing_model",
        "put_empty_provider",
        "put_empty_model",
        "put_null_model",
        "put_no_provider",
        "put_not_object",
        "put_array",
        "put_null_body",
        "put_number_factory_id",
        "put_empty_factory_id",
    ];
    for name in refused {
        let row = recorded(name);
        assert_eq!(status_of(&row), StatusCode::BAD_REQUEST, "{name}");
        assert_eq!(row["body"], json!({"error": BAD_BODY}), "{name}");
    }
    assert!(validate_body(&json!({"provider":"openai","model":"nope"})).is_err());
    assert!(validate_body(&json!({"provider":"unknown","model":"whisper-1"})).is_err());
    assert!(validate_body(&json!({"provider":"openai"})).is_err());
    assert!(validate_body(&json!({"provider":"","model":"whisper-1"})).is_err());
    assert!(validate_body(&json!({"provider":"openai","model":""})).is_err());
    assert!(validate_body(&json!({"provider":"openai","model":null})).is_err());
    assert!(validate_body(&json!({"model":"whisper-1"})).is_err());
    assert!(validate_body(&json!("openai")).is_err());
    assert!(validate_body(&json!(["openai", "whisper-1"])).is_err());
    assert!(validate_body(&Value::Null).is_err());
    assert!(
        validate_body(&json!({"factoryId":7,"provider":"openai","model":"whisper-1"})).is_err()
    );
    assert!(
        validate_body(&json!({"factoryId":"","provider":"openai","model":"whisper-1"})).is_err()
    );
}

#[test]
fn accepted_settings_bodies_match_the_original() {
    assert_eq!(
        validate_body(&json!({"provider":"openai","model":"whisper-1"})).ok(),
        Some(find_model("openai", "whisper-1"))
    );
    assert_eq!(
        validate_body(&json!({"provider":null,"model":"whisper-1"})).ok(),
        Some(None)
    );
    assert_eq!(validate_body(&json!({"provider":null})).ok(), Some(None));
    assert_eq!(
        validate_body(&json!({"factoryId":"00000000-0000-4000-8000-000000000061","provider":"groq","model":"whisper-large-v3"}))
            .ok(),
        Some(find_model("groq", "whisper-large-v3"))
    );
}

#[tokio::test]
async fn settings_responses_match_the_original() {
    let cases: [(&str, Vec<ApiKey>, Option<&SttModel>); 4] = [
        ("get_cold", user_keys(), None),
        (
            "put_set_openai",
            user_keys(),
            find_model("openai", "whisper-1"),
        ),
        (
            "get_after_set",
            user_keys(),
            find_model("openai", "whisper-1"),
        ),
        (
            "put_set_groq_unreachable",
            user_keys(),
            find_model("groq", "whisper-large-v3"),
        ),
    ];
    for (name, keys, saved) in cases {
        let row = recorded(name);
        let (status, body) = response_json(settings_response(
            &axum::http::HeaderMap::new(),
            &Scope::user(),
            &keys,
            saved,
        ))
        .await;
        assert_eq!(status, status_of(&row), "{name}");
        assert_eq!(body, row["body"], "{name}");
    }
}

#[tokio::test]
async fn factory_scope_settings_response_matches_the_original() {
    let row = recorded("get_factory_after_set");
    let scope = Scope {
        name: "factory",
        user_keys: false,
        user_id: "factory-project:00000000-0000-4000-8000-000000000061".to_owned(),
        org_id: "local".to_owned(),
    };
    let (status, body) = response_json(settings_response(
        &axum::http::HeaderMap::new(),
        &scope,
        &[ApiKey {
            provider: "groq".to_owned(),
            key: Some("synthetic-shared-groq".to_owned()),
        }],
        find_model("groq", "whisper-large-v3"),
    ))
    .await;
    assert_eq!(status, status_of(&row));
    assert_eq!(body, row["body"], "get_factory_after_set");
}

#[test]
fn registry_matches_the_original() {
    let row = recorded("get_cold");
    let models = row["body"]["models"].as_array().expect("models");
    assert_eq!(models.len(), MODELS.len());
    for (entry, recorded_model) in MODELS.iter().zip(models) {
        assert_eq!(recorded_model["provider"], entry.provider);
        assert_eq!(recorded_model["model"], entry.model);
        assert_eq!(recorded_model["label"], entry.label);
    }
    let keys = row["body"]["keys"].as_array().expect("keys");
    assert_eq!(keys.len(), PROVIDERS.len());
    for ((provider, env_var), recorded_key) in PROVIDERS.iter().zip(keys) {
        assert_eq!(recorded_key["provider"], *provider);
        assert_eq!(recorded_key["envVar"], *env_var);
    }
}

#[test]
fn audio_filetypes_match_the_sdk_table() {
    for (mime, filetype) in [
        ("audio/webm", "webm"),
        ("video/webm", "webm"),
        ("audio/mp4", "m4a"),
        ("audio/x-m4a", "m4a"),
        ("audio/m4a", "m4a"),
        ("video/mp4", "mp4"),
        ("audio/mpeg", "mp3"),
        ("audio/mp3", "mp3"),
        ("audio/wav", "wav"),
        ("audio/x-wav", "wav"),
        ("audio/wave", "wav"),
        ("audio/ogg", "ogg"),
        ("audio/webm;codecs=opus", "webm"),
        ("AUDIO/WAV", "wav"),
    ] {
        assert_eq!(audio_filetype(mime), filetype, "{mime}");
    }
    assert_eq!(audio_filetype("application/octet-stream"), "webm");
}

fn provider_rows() -> Vec<Value> {
    serde_json::from_str(PROVIDER).expect("valid provider recording")
}

#[tokio::test]
async fn deepgram_saved_cases_match_the_native_loopback_transport() {
    use axum::extract::{Request, State};
    use axum::routing::any;
    use axum::{Router, body::to_bytes};
    use std::sync::{Arc, Mutex};

    type Recorded = (String, String, String, String, Vec<u8>);

    #[derive(Clone, Default)]
    struct Seen(Arc<Mutex<Option<Recorded>>>);

    async fn record(State((seen, status)): State<(Seen, u16)>, request: Request) -> Response {
        let method = request.method().to_string();
        let uri = request.uri().to_string();
        let content_type = request
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let authorization = request
            .headers()
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let body = to_bytes(request.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        *seen.0.lock().unwrap() = Some((method, uri, content_type, authorization.clone(), body));
        let body = if status == 401 {
            (
                401,
                r#"{"err_code":"INVALID_AUTHORIZATION","message":"Invalid authorization"}"#,
            )
        } else {
            (
                200,
                r#"{"results":{"channels":[{"alternatives":[{"transcript":"  hello  "}]}]}}"#,
            )
        };
        let (status, body) = body;
        Response::builder()
            .status(status)
            .body(axum::body::Body::from(body))
            .unwrap()
    }

    for name in ["deepgram_ok", "deepgram_rejected_key"] {
        let row = provider_rows()
            .into_iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("missing saved case {name}"));
        let seen = Seen::default();
        let expected_status = if name == "deepgram_ok" { 200 } else { 401 };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1/listen", any(record))
            .with_state((seen.clone(), expected_status));
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let result = provider::transcribe_deepgram_at(
            &rig_reqwest::reqwest::Client::new(),
            &format!("http://{address}/v1/listen"),
            "synthetic-key",
            "nova-3",
            &[1u8; 12],
        )
        .await;
        task.abort();
        let (method, uri, content_type, authorization, body) =
            seen.0.lock().unwrap().take().expect("request");
        let recorded_request = &row["requests"][0];
        assert_eq!(method, recorded_request["method"], "{name}");
        assert_eq!(uri, "/v1/listen?model=nova-3", "{name}");
        assert_eq!(content_type, recorded_request["contentType"], "{name}");
        assert_eq!(body, vec![1u8; 12], "{name}");
        assert_eq!(authorization, recorded_request["authorization"], "{name}");
        match row["outcome"].get("ok") {
            Some(expected) => {
                assert_eq!(expected["text"], "");
                assert_eq!(result, Ok("hello".to_owned()), "{name}");
            }
            None => {
                let expected = &row["outcome"]["error"];
                let actual = result.expect_err("rejected-key case must fail");
                assert_eq!(actual.0["name"], expected["name"], "{name}");
                assert_eq!(actual.0["message"], expected["fields"]["message"], "{name}");
                assert_eq!(actual.0["status"], expected["fields"]["status"], "{name}");
                assert_eq!(
                    actual.0["__dgError"], expected["fields"]["__dgError"],
                    "{name}"
                );
                assert_eq!(actual.reason(), row["outcome"]["reason"], "{name}");
            }
        }
    }
}

#[test]
fn provider_error_reasons_match_the_original() {
    for row in provider_rows() {
        let name = row["name"].as_str().expect("name").to_owned();
        let Some(error) = row["outcome"].get("error") else {
            continue;
        };
        let Some(reason) = error.get("reason").and_then(Value::as_str) else {
            continue;
        };
        let Some(first) = error.get("fields") else {
            continue;
        };
        let failure = match name.as_str() {
            "openai_rejected_key" => provider::status_error(401, r#"{"error":{"message":"Incorrect API key provided","type":"invalid_request_error","code":"invalid_api_key"}}"#, None),
            "openai_server_error" => provider::status_error(500, r#"{"error":{"message":"internal server error"}}"#, None),
            "openai_no_body" => provider::status_error(503, "", None),
            "openai_rate_limited" => provider::status_error(429, r#"{"error":{"message":"Rate limit reached","type":"rate_limit_error"}}"#, None),
            "openai_quota" => provider::status_error(429, r#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota"}}"#, None),
            "openai_timeout" => provider::status_error(408, r#"request timeout"#, None),
            "openai_bad_request" => provider::status_error(400, r#"{"error":{"message":"Invalid file","type":"invalid_request_error"}}"#, None),
            "openai_not_found" => provider::status_error(404, r#"{"error":{"message":"model not found","type":"invalid_request_error","code":"model_not_found"}}"#, None),
            "openai_forbidden" => provider::status_error(403, r#"{"error":{"message":"no access"}}"#, None),
            "openai_conflict" => provider::status_error(409, "conflict", None),
            _ => continue,
        }
        .expect("not a retry");
        assert_eq!(failure.reason(), reason, "{name}");
        let _ = first;
    }
}

#[test]
fn retryable_provider_statuses_are_retried() {
    for (status, body) in [
        (500u16, r#"{"error":{"message":"internal server error"}}"#),
        (
            429,
            r#"{"error":{"message":"Rate limit reached","type":"rate_limit_error"}}"#,
        ),
        (408, "request timeout"),
        (409, "conflict"),
    ] {
        assert!(
            provider::status_error(status, body, None).is_none(),
            "{status} must be retried"
        );
    }
    assert!(provider::status_error(500, "", None).is_none());
    assert!(provider::status_error(503, "", None).is_none());
}

#[test]
fn realtime_outcomes_match_the_original() {
    for row in provider_rows() {
        let name = row["name"].as_str().expect("name").to_owned();
        if !name.starts_with("mint_") {
            continue;
        }
        let Some(fields) = row["outcome"]
            .get("error")
            .and_then(|error| error.get("fields"))
        else {
            continue;
        };
        let Some(status) = fields.get("statusCode").and_then(Value::as_u64) else {
            continue;
        };
        let expected = match name.as_str() {
            "mint_rejected_key" => {
                provider::Realtime::RejectedKey("the speech-to-text provider rejected the API key")
            }
            "mint_quota" => provider::Realtime::RejectedKey(
                "the speech-to-text provider account is out of credit",
            ),
            _ => provider::Realtime::Batch,
        };
        assert_eq!(
            provider::realtime_outcome(
                status as u16,
                fields["responseBody"].as_str().expect("body")
            ),
            expected,
            "{name}"
        );
    }
    assert_eq!(
        provider::realtime_outcome(
            200,
            r#"{"client_secret":{"value":"cs_abc","expires_at":"2030-01-02T03:04:05Z"}}"#
        ),
        provider::Realtime::Live {
            token: "cs_abc".to_owned(),
            expires_at: "2030-01-02T03:04:05Z".to_owned()
        }
    );
}

#[test]
fn mint_request_matches_the_original() {
    let row = provider_rows()
        .into_iter()
        .find(|row| row["name"] == "mint_ok")
        .expect("mint_ok");
    let request = &row["requests"][0];
    assert_eq!(request["method"], "POST");
    assert_eq!(request["contentType"], "application/json");
    assert_eq!(
        serde_json::from_str::<Value>(
            &provider::ClientSessions {
                api_key: "synthetic-key".to_owned(),
                model: "voxtral-mini-transcribe-realtime-3".to_owned()
            }
            .body()
        )
        .expect("json"),
        serde_json::from_str::<Value>(request["json"].as_str().expect("json")).expect("json")
    );
    assert_eq!(request["authorization"], "Bearer synthetic-key");
    assert_eq!(
        provider::realtime_url("voxtral-mini-transcribe-realtime-3"),
        row["outcome"]["ok"]["url"].as_str().expect("url")
    );
}

#[test]
fn rate_limiter_refuses_after_twenty_hits() {
    let key = RateTestKey::new("rate-test");
    for _ in 0..VOICE_REQUESTS_PER_MINUTE {
        assert_eq!(rate_limit(&key.0, true), None);
    }
    assert_eq!(rate_limit(&key.0, true), Some(60));
    assert_eq!(rate_limit(&key.0, false), Some(60));
}

#[test]
fn abandoned_live_mint_reservation_releases_quota() {
    let key = RateTestKey::new("live-reservation-release-test");
    for _ in 0..VOICE_REQUESTS_PER_MINUTE - 1 {
        reserve_rate_limit(&key.0)
            .expect("committed quota reservation")
            .commit();
    }
    let failed_mint = reserve_rate_limit(&key.0).expect("last available reservation");
    assert!(reserve_rate_limit(&key.0).is_err());
    drop(failed_mint);
    reserve_rate_limit(&key.0)
        .expect("failed mint releases reserved quota")
        .commit();
    assert!(reserve_rate_limit(&key.0).is_err());
}

#[test]
fn successful_live_mint_reservation_consumes_quota() {
    let key = RateTestKey::new("live-reservation-commit-test");
    reserve_rate_limit(&key.0)
        .expect("first reservation")
        .commit();
    let remaining = (1..VOICE_REQUESTS_PER_MINUTE)
        .map(|_| reserve_rate_limit(&key.0).expect("available reservation"))
        .collect::<Vec<_>>();
    assert!(reserve_rate_limit(&key.0).is_err());
    drop(remaining);
}

#[test]
fn concurrent_live_mint_reservations_cannot_exceed_quota() {
    let key = RateTestKey::new("live-reservation-concurrency-test");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(40));
    let attempts = (0..40)
        .map(|_| {
            let barrier = std::sync::Arc::clone(&barrier);
            let key = key.0.clone();
            std::thread::spawn(move || {
                barrier.wait();
                reserve_rate_limit(&key).ok()
            })
        })
        .collect::<Vec<_>>();
    let reservations = attempts
        .into_iter()
        .filter_map(|attempt| attempt.join().expect("reservation worker"))
        .collect::<Vec<_>>();
    assert_eq!(reservations.len(), VOICE_REQUESTS_PER_MINUTE);
    assert!(reserve_rate_limit(&key.0).is_err());
    drop(reservations);
}
