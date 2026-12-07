//! Pure rules from `sandbox/session-retirement.js`: when a provider error means the VM is
//! already gone, and how long a stored error detail may be. The retirement coordinator
//! itself (per-session locks, teardown, memo eviction) is not ported; see `rust/MAP.md`.

/// Error details longer than this many UTF-16 code units are shortened.
pub const MAX_ERROR_UNITS: usize = 2_000;
/// Units kept from the start of a shortened detail.
pub const ERROR_HEAD_UNITS: usize = 200;
/// Units kept from the end of a shortened detail.
pub const ERROR_TAIL_UNITS: usize = 1_797;

/// The `status` and `code` fields of a provider error. `code` is `None` when the
/// provider leaves it undefined or null; any other code is `Some` and must be passed
/// as its string value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderError<'a> {
    pub status: Option<i64>,
    pub code: Option<&'a str>,
}

/// A provider error meaning the VM is already gone: HTTP 410, or a 404 the proxy marks
/// `not_found` (or leaves uncoded). A routing 404 with another code is not proof the VM
/// is gone.
pub fn is_sandbox_gone_error(error: ProviderError<'_>) -> bool {
    match error.status {
        Some(410) => true,
        Some(404) => matches!(error.code, None | Some("not_found")),
        _ => false,
    }
}

/// Shorten a detail to at most [`MAX_ERROR_UNITS`] UTF-16 code units, keeping the first
/// [`ERROR_HEAD_UNITS`] and last [`ERROR_TAIL_UNITS`] joined by `...`. Operates on UTF-16
/// units exactly as the original does, so a cut may leave a lone surrogate.
pub fn bounded_error_utf16(detail: &[u16]) -> Vec<u16> {
    if detail.len() <= MAX_ERROR_UNITS {
        return detail.to_vec();
    }
    let mut out = Vec::with_capacity(ERROR_HEAD_UNITS + 3 + ERROR_TAIL_UNITS);
    out.extend_from_slice(&detail[..ERROR_HEAD_UNITS]);
    out.extend("...".encode_utf16());
    out.extend_from_slice(&detail[detail.len() - ERROR_TAIL_UNITS..]);
    out
}

/// [`bounded_error_utf16`] over a Rust string, measured in UTF-16 units as the original is.
/// A cut that splits a surrogate pair yields U+FFFD, since a `String` cannot hold a lone
/// surrogate; every other result is the same code units as the original.
pub fn bounded_error(detail: &str) -> String {
    if detail.len() <= MAX_ERROR_UNITS {
        // UTF-8 bytes never undercount UTF-16 units, so a short byte length is short in units too.
        return detail.to_owned();
    }
    let units: Vec<u16> = detail.encode_utf16().collect();
    if units.len() <= MAX_ERROR_UNITS {
        return detail.to_owned();
    }
    String::from_utf16_lossy(&bounded_error_utf16(&units))
}
