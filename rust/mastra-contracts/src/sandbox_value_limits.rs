//! Value validators from the pinned Mastra Core workspace and process handle.

use std::fmt::{self, Display, Formatter};

pub const MIN_SANDBOX_FILE_MODE: u16 = 0o001;
pub const MAX_SANDBOX_FILE_MODE: u16 = 0o777;

#[derive(Debug, PartialEq)]
pub struct SandboxFileModeValidationError {
    mode: f64,
}

impl SandboxFileModeValidationError {
    pub const fn code(&self) -> &'static str {
        "INVALID_ARGUMENT"
    }

    pub const fn mode(&self) -> f64 {
        self.mode
    }
}

impl Display for SandboxFileModeValidationError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut number_buffer = ryu_js::Buffer::new();
        let mode = number_buffer.format(self.mode);
        write!(
            formatter,
            "Invalid file mode {mode}: must be an integer between 0o001 (1) and 0o777 ({}).",
            MAX_SANDBOX_FILE_MODE
        )
    }
}

impl std::error::Error for SandboxFileModeValidationError {}

/// Mirrors `validateSandboxFileMode`: an explicit mode must be an integer from
/// 1 through 511 inclusive. JS-number rendering is used in the error text.
pub fn validate_sandbox_file_mode(mode: f64) -> Result<(), SandboxFileModeValidationError> {
    if !mode.is_finite()
        || mode.fract() != 0.0
        || mode < f64::from(MIN_SANDBOX_FILE_MODE)
        || mode > f64::from(MAX_SANDBOX_FILE_MODE)
    {
        return Err(SandboxFileModeValidationError { mode });
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MaxRetainedProcessOutputBytesValidationError;

impl Display for MaxRetainedProcessOutputBytesValidationError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("maxRetainedBytes must be a non-negative integer or Infinity")
    }
}

impl std::error::Error for MaxRetainedProcessOutputBytesValidationError {}

/// Mirrors `validateMaxRetainedProcessOutputBytes`: all non-negative integer
/// JS numbers and positive Infinity are accepted, with no finite upper bound.
pub fn validate_max_retained_process_output_bytes(
    max_retained_bytes: f64,
) -> Result<f64, MaxRetainedProcessOutputBytesValidationError> {
    if max_retained_bytes == f64::INFINITY
        || (max_retained_bytes.is_finite()
            && max_retained_bytes >= 0.0
            && max_retained_bytes.fract() == 0.0)
    {
        return Ok(max_retained_bytes);
    }
    Err(MaxRetainedProcessOutputBytesValidationError)
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_SANDBOX_FILE_MODE, MaxRetainedProcessOutputBytesValidationError,
        validate_max_retained_process_output_bytes, validate_sandbox_file_mode,
    };

    #[test]
    fn sandbox_file_mode_matches_pinned_valid_and_invalid_cases() -> Result<(), std::io::Error> {
        [
            1.0,
            0o644 as f64,
            0o600 as f64,
            f64::from(MAX_SANDBOX_FILE_MODE),
        ]
        .into_iter()
        .for_each(|mode| assert_eq!(validate_sandbox_file_mode(mode), Ok(())));

        for (mode, display) in [
            (0.0, "0"),
            (-1.0, "-1"),
            (0o1000 as f64, "512"),
            (1.5, "1.5"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            let error = validate_sandbox_file_mode(mode)
                .err()
                .ok_or_else(|| std::io::Error::other(format!("accepted invalid mode {display}")))?;
            assert_eq!(error.code(), "INVALID_ARGUMENT");
            assert_eq!(error.mode().to_bits(), mode.to_bits());
            assert_eq!(
                error.to_string(),
                format!(
                    "Invalid file mode {display}: must be an integer between 0o001 (1) and 0o777 (511)."
                )
            );
        }
        Ok(())
    }

    #[test]
    fn retained_process_output_matches_pinned_valid_and_invalid_cases() {
        [
            0.0,
            -0.0,
            1.0,
            1024.0,
            9_007_199_254_740_991.0,
            1e100,
            f64::INFINITY,
        ]
        .into_iter()
        .for_each(|bytes| {
            assert_eq!(validate_max_retained_process_output_bytes(bytes), Ok(bytes));
        });

        [-1.0, 1.5, f64::NAN, f64::NEG_INFINITY]
            .into_iter()
            .for_each(|bytes| {
                assert_eq!(
                    validate_max_retained_process_output_bytes(bytes),
                    Err(MaxRetainedProcessOutputBytesValidationError)
                );
            });
        assert_eq!(
            MaxRetainedProcessOutputBytesValidationError.to_string(),
            "maxRetainedBytes must be a non-negative integer or Infinity"
        );
    }
}
