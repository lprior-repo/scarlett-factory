#[must_use]
pub const fn resolve_exported_span_id<'a>(
    span_id: Option<&'a str>,
    exported_id_method: Option<Option<&'a str>>,
) -> Option<&'a str> {
    match exported_id_method {
        Some(exported_id) => exported_id,
        None => span_id,
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_exported_span_id;

    #[test]
    fn absent_span_resolves_to_absent() {
        assert_eq!(resolve_exported_span_id(None, None), None);
    }

    #[test]
    fn unavailable_method_preserves_original_identity() {
        assert_eq!(
            resolve_exported_span_id(Some("Span-AbC"), None),
            Some("Span-AbC")
        );
    }

    #[test]
    fn available_method_uses_exported_identity() {
        assert_eq!(
            resolve_exported_span_id(Some("internal"), Some(Some("Exported-AbC"))),
            Some("Exported-AbC")
        );
    }

    #[test]
    fn available_method_without_exported_span_does_not_fall_back() {
        assert_eq!(resolve_exported_span_id(Some("internal"), Some(None)), None);
    }

    #[test]
    fn identity_is_not_normalized_or_rejected() {
        assert_eq!(resolve_exported_span_id(Some(""), None), Some(""));
        assert_eq!(
            resolve_exported_span_id(Some("not a valid span id"), None),
            Some("not a valid span id")
        );
        assert_eq!(
            resolve_exported_span_id(Some("Trace-AbC"), None),
            Some("Trace-AbC")
        );
        assert_eq!(
            resolve_exported_span_id(Some("duplicate"), Some(Some("duplicate"))),
            Some("duplicate")
        );
    }
}
