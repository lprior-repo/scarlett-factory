use super::*;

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
fn terminal_provider_statuses_use_the_shared_classifier_status() {
    for (status, reason) in [
        (401, "the speech-to-text provider rejected the API key"),
        (
            500,
            "the speech-to-text provider is unavailable, try again shortly",
        ),
    ] {
        let failure = provider::status_error(status, "secret provider detail", Some("false"))
            .expect("terminal provider failure");
        assert_eq!(failure.reason(), reason, "{status}");
        assert!(!failure.reason().contains("secret provider detail"));
    }
}
