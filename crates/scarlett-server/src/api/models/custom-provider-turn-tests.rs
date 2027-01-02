use super::draft::Header;
use super::*;

#[test]
fn hosted_custom_turns_fail_closed_before_provider_lookup() {
    assert!(matches!(
        ensure_custom_turn_supported(true),
        Err(TurnProviderError::HostedUnsupported)
    ));
    assert!(ensure_custom_turn_supported(false).is_ok());
}

#[test]
fn provider_error_events_redact_key_and_secret_header_everywhere() {
    let headers = [Header {
        name: "x-turn-trace",
        value: "turn-private-header",
        secret: true,
    }];
    let redactor = TurnErrorRedactor(std::sync::Arc::new(diagnostics::Secrets::new(
        Some("turn-private-key"),
        &headers,
    )));
    for status in [401, 500] {
        let mut event = json!({
            "type": "error",
            "error": {
                "message": format!("{status}: turn-private-key turn-private-header"),
                "responseBody": "turn-private-key turn-private-header",
                "data": {"nested": ["turn-private-key", "turn-private-header"]}
            }
        });
        redactor.event(&mut event);
        let wire = event.to_string();
        assert!(!wire.contains("turn-private-key"));
        assert!(!wire.contains("turn-private-header"));
        assert!(wire.contains("[redacted]"));
    }
}
