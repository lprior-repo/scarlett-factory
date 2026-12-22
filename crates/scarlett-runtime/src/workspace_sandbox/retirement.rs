pub const MAX_ERROR_UNITS: usize = 2_000;
pub const ERROR_HEAD_UNITS: usize = 200;
pub const ERROR_TAIL_UNITS: usize = 1_797;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderError<'a> {
    pub status: Option<i64>,
    pub code: Option<&'a str>,
}

pub fn is_sandbox_gone_error(error: ProviderError<'_>) -> bool {
    match error.status {
        Some(410) => true,
        Some(404) => matches!(error.code, None | Some("not_found")),
        _ => false,
    }
}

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

pub fn bounded_error(detail: &str) -> String {
    if detail.len() <= MAX_ERROR_UNITS {
        return detail.to_owned();
    }
    let units: Vec<u16> = detail.encode_utf16().collect();
    if units.len() <= MAX_ERROR_UNITS {
        return detail.to_owned();
    }
    String::from_utf16_lossy(&bounded_error_utf16(&units))
}
