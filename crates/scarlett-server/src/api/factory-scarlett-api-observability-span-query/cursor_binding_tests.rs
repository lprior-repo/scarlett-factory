use super::super::SpanQueryRequest;
use super::build_binding;

#[test]
fn cursor_binding_includes_authenticated_user_scope() {
    let request = SpanQueryRequest {
        from_dt: chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .expect("valid start")
            .with_timezone(&chrono::Utc),
        to_dt: chrono::DateTime::parse_from_rfc3339("2026-01-02T00:00:00Z")
            .expect("valid end")
            .with_timezone(&chrono::Utc),
        where_raw: None,
        order_field: "startedAt".to_owned(),
        order_direction: "desc".to_owned(),
        limit: 10.0,
        after: None,
    };
    let first = build_binding(&request, None, "org", "user-one");
    let same_scope = build_binding(&request, None, "org", "user-one");
    let other_user = build_binding(&request, None, "org", "user-two");
    assert_eq!(first, same_scope);
    assert_ne!(first, other_user);
}
