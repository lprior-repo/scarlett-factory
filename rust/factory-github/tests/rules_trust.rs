#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! The rules actor is trusted only for `write` or `admin` (`TRUSTED_PERMISSIONS` in
//! `integrations/github/rules.js`). The sender gate also admits `maintain`, so the two sets must
//! stay distinct. A failed lookup (`None`) is untrusted, as the JS `.catch(() => false)` does.

use factory_github::rules_ingest::context::is_trusted_permission;

#[test]
fn write_and_admin_are_trusted() {
    assert!(is_trusted_permission(Some("write")));
    assert!(is_trusted_permission(Some("admin")));
}

#[test]
fn maintain_and_read_are_not_trusted_for_rules() {
    assert!(!is_trusted_permission(Some("maintain")));
    assert!(!is_trusted_permission(Some("read")));
}

#[test]
fn failed_or_absent_lookup_is_untrusted() {
    assert!(!is_trusted_permission(None));
}
