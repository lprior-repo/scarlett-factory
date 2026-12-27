use scarlett_runtime::auth::credentials::{credential_label, get_auth_provider_id};

#[test]
fn retired_scarlett_credential_alias_stays_unaliased() {
    assert_eq!(get_auth_provider_id("scarlett"), "scarlett");
    assert_eq!(
        credential_label("scarlett", "api_key").as_deref(),
        Some("Scarlett API key")
    );
}
