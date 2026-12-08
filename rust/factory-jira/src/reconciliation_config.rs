//! Port of `integrations/reconciliation-config.js` (`optionalPositiveInteger`)
//! and `integrations/jira/reconciliation-config.js` (`jiraReconciliationInterval`).
//!
//! The environment read and `console.warn` are the caller's: [`jira_reconciliation_interval`]
//! takes the raw variable value and returns the warning text instead of printing it.

/// JS `Number(text)` for the forms the interval can take, then the positive safe-integer check.
pub fn optional_positive_integer(value: Option<&str>) -> Option<u64> {
    let parsed = js_number(value?.trim())?;
    if parsed.fract() != 0.0 || parsed <= 0.0 || parsed > MAX_SAFE_INTEGER {
        return None;
    }
    Some(parsed as u64)
}

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// JS `Number(string)` after trimming. Empty is `0`; `0x`/`0o`/`0b` prefixes take unsigned
/// digits only; anything else follows decimal float syntax. Non-numeric text is `NaN` (`None`).
fn js_number(text: &str) -> Option<f64> {
    if text.is_empty() {
        return Some(0.0);
    }
    let radix = match text.get(..2) {
        Some("0x" | "0X") => Some(16),
        Some("0o" | "0O") => Some(8),
        Some("0b" | "0B") => Some(2),
        _ => None,
    };
    match radix {
        Some(radix) => {
            let digits = &text[2..];
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return None;
            }
            u128::from_str_radix(digits, radix).ok().map(|n| n as f64)
        }
        None => text.parse::<f64>().ok(),
    }
}

/// Outcome of reading `MASTRACODE_JIRA_RECONCILE_INTERVAL_MS`: the interval (if valid) and the
/// warning the original prints when the set value is not a positive integer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntervalReading {
    pub interval_ms: Option<u64>,
    pub warning: Option<String>,
}

/// The original warns only when the trimmed value is non-empty and invalid. The message quotes
/// the raw value with `JSON.stringify`.
pub fn jira_reconciliation_interval(value: Option<&str>) -> IntervalReading {
    let interval_ms = optional_positive_integer(value);
    let warning = match value {
        Some(raw) if !raw.trim().is_empty() && interval_ms.is_none() => {
            let quoted = serde_json::to_string(raw).unwrap_or_default();
            Some(format!(
                "[Jira reconciliation] MASTRACODE_JIRA_RECONCILE_INTERVAL_MS must be a positive integer; received {quoted}."
            ))
        }
        _ => None,
    };
    IntervalReading {
        interval_ms,
        warning,
    }
}
