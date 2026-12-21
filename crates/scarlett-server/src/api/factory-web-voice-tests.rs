use super::*;
use serde_json::Value;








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
