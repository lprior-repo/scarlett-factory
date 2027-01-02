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
