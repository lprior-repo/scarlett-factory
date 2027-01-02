use std::fmt;

/// Typed public error for source diagnostics.
///
/// The `reason` is always a static, allowlisted string chosen at compile
/// time; it never echoes input, unknown keys, node names or raw parser
/// messages. The only dynamic data is the 1-based source location, which
/// is useful for browser rendering and carries no input content.
#[derive(Clone, Debug)]
pub struct SourceDiagnostic {
    reason: &'static str,
    location: Option<(usize, usize)>,
}

impl SourceDiagnostic {
    pub(in super::super) fn new(reason: &'static str) -> Self {
        Self {
            reason,
            location: None,
        }
    }

    fn exact(message: &str) -> Option<&'static str> {
        let reason = match message {
            "nodes must be a mapping" => "nodes must be a mapping",
            "invalid node count" => "invalid node count",
            "invalid stall_timeout duration" => "invalid stall_timeout duration",
            "goal must be a nonblank string" => "goal must be a nonblank string",
            "expected named node mapping" => "expected named node mapping",
            "unknown node" => "unknown node reference",
            "name must be a nonblank string" => "name must be a nonblank string",
            "use entry or entries, not both" => "use entry or entries, not both",
            "entries must be a nonempty list" => "entries must be a nonempty list",
            "workflow must be a mapping" => "workflow must be a mapping",
            "expected scarlett/v1" => "expected scarlett/v1",
            "expected manual: {}" => "expected manual: {}",
            "steps must be a list" => "steps must be a list",
            "invalid step count" => "invalid step count",
            "finish declared twice" => "finish declared twice",
            "too many expanded steps" => "too many expanded steps",
            "finish must be the last step" => "finish must be the last step",
            "expected a step mapping" => "expected a step mapping",
            "step requires id" => "step requires id",
            "expected a unique identifier" => "expected a unique identifier",
            "needs must be a list of earlier step ids" => {
                "needs must be a list of earlier step ids"
            }
            "dependency allocation failed" => "dependency allocation failed",
            "node must be a mapping" => "node must be a mapping",
            "node index exceeds the supported range" => "node index exceeds the supported range",
            "fresh_workspace is required for scope reentry" => {
                "fresh_workspace is required for scope reentry"
            }
            "invalid workflow" => "invalid workflow",
            "invalid or duplicate scope" => "invalid or duplicate scope",
            "scopes must be a mapping or list" => "scopes must be a mapping or list",
            "scope limit exceeded" => "scope limit exceeded",
            "expected scope name" => "expected scope name",
            "source too large" => "source too large",
            "handler steps cannot declare needs, on_error, finish, ask, together, choose, for_each, splice, retry or timeout" => {
                "handler steps cannot declare needs, on_error, finish, ask, together, choose, for_each, splice, retry or timeout"
            }
            "invalid route" => "invalid route",
            "join conflicts with the preceding on_error" => {
                "join conflicts with the preceding on_error"
            }
            "on_error must be a list of steps" => "on_error must be a list of steps",
            "on_error must hold 1..64 steps" => "on_error must hold 1..64 steps",
            "on_error owner is missing" => "on_error owner is missing",
            "retry.attempts exceeds the supported maximum of 100" => {
                "retry.attempts exceeds the supported maximum of 100"
            }
            "timeout cannot be combined with budget" => "timeout cannot be combined with budget",
            "retry, timeout and on_error are not supported in workflows that use choose" => {
                "retry, timeout and on_error are not supported in workflows that use choose"
            }
            "retry, timeout and on_error apply only to run or engine steps, not to noop, set, finish, ask or bare steps" => {
                "retry, timeout and on_error apply only to run or engine steps, not to noop, set, finish, ask or bare steps"
            }
            _ => return None,
        };
        Some(reason)
    }

    fn interpolated(message: &str) -> &'static str {
        match message {
            _ if message.starts_with("unknown workflow key ") => "unknown workflow key",
            _ if message.starts_with("unknown node key: ") => "unknown node key",
            _ if message.starts_with("unknown scope: ") => "unknown scope reference",
            _ if message.starts_with("unknown step kind: ") => "unknown step kind",
            _ if message.starts_with("unknown budget key: ") => "unknown budget key",
            _ if message.starts_with("unknown retry key: ") => "unknown retry key",
            _ if message.starts_with("unknown for_each key: ") => "unknown for_each key",
            _ if message.starts_with("unknown route target: ") => "unknown route target",
            _ if message.starts_with("unrecognized route field: ") => "unrecognized route field",
            _ if message.starts_with("conflicting route keys: ") => "conflicting route keys",
            _ if message.starts_with("duplicate key: ") => "duplicate key",
            _ if message.starts_with("unknown ") && message.contains(" setting: ") => {
                "unknown setting"
            }
            _ if message.starts_with("unknown ") && message.contains(" key: ") => "unknown key",
            _ if message.starts_with("step ") && message.ends_with(" requires a config object") => {
                "invalid step config"
            }
            _ if message.starts_with("invalid noop config: ") => "invalid noop config",
            _ if message.starts_with("invalid ") && message.ends_with(" expression") => {
                "invalid expression"
            }
            _ if message.starts_with("unterminated ") && message.ends_with(" expression") => {
                "invalid expression"
            }
            _ if message.ends_with(" must be a mapping") => "invalid mapping",
            _ if message.ends_with(" must be a nonblank string") => "invalid string field",
            _ if message.ends_with(" must be boolean") => "invalid boolean field",
            _ if message.ends_with(" must be a positive 32-bit integer") => "invalid integer field",
            _ if message.ends_with(" must be a positive integer") => "invalid integer field",
            _ if message.ends_with(" must be an object") => "invalid object field",
            _ => "invalid workflow YAML",
        }
    }

    /// Map a parser error to an allowlisted static reason.
    ///
    /// Exact static messages keep their meaning; messages that interpolate
    /// input (keys, node names, kinds, fields) collapse to a static
    /// generic reason so the browser never sees the submitted source.
    pub(super) fn yaml(message: &str, line: usize, column: usize) -> Self {
        let reason = match Self::exact(message) {
            Some(reason) => reason,
            None => Self::interpolated(message),
        };
        Self {
            reason,
            location: Some((line.max(1), column.max(1))),
        }
    }

    /// Internal, location-free message for `sqlx::Error::Protocol` callers.
    /// Preserves the previous behaviour: located diagnostics collapse to a
    /// generic definition message, unlocated ones keep their static reason.
    pub(super) fn definition_message(&self) -> &'static str {
        match self.location {
            Some(_) => "invalid flow definition",
            None => self.reason,
        }
    }

    /// Browser rendering for the typed public error.
    ///
    /// Format: `"{reason} at line {line}, column {column}"` (1-based) when
    /// a location is present, otherwise just `"{reason}"`. The reason is
    /// always a static allowlisted string; no input is echoed.
    pub fn browser_message(&self) -> String {
        match self.location {
            Some((line, column)) => format!("{} at line {line}, column {column}", self.reason),
            None => self.reason.to_owned(),
        }
    }
}

impl fmt::Display for SourceDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.browser_message())
    }
}

impl std::error::Error for SourceDiagnostic {}

#[cfg(test)]
mod tests {
    use super::SourceDiagnostic;

    #[test]
    fn yaml_location_is_one_based_and_reason_is_static() {
        let diagnostic = SourceDiagnostic::yaml("unknown workflow key private_field", 2, 5);
        assert_eq!(
            diagnostic.browser_message(),
            "unknown workflow key at line 2, column 5"
        );
        assert!(!diagnostic.browser_message().contains("private_field"));
        let diagnostic = SourceDiagnostic::yaml("nodes: [", 0, 0);
        assert_eq!(
            diagnostic.browser_message(),
            "invalid workflow YAML at line 1, column 1"
        );
    }

    #[test]
    fn step_policy_messages_reach_the_browser() {
        for message in [
            "handler steps cannot declare needs, on_error, finish, ask, together, choose, for_each, splice, retry or timeout",
            "invalid route",
            "join conflicts with the preceding on_error",
            "on_error must be a list of steps",
            "on_error must hold 1..64 steps",
            "on_error owner is missing",
            "retry.attempts exceeds the supported maximum of 100",
            "timeout cannot be combined with budget",
            "retry, timeout and on_error are not supported in workflows that use choose",
            "retry, timeout and on_error apply only to run or engine steps, not to noop, set, finish, ask or bare steps",
        ] {
            let diagnostic = SourceDiagnostic::yaml(message, 3, 1);
            assert_eq!(
                diagnostic.browser_message(),
                format!("{message} at line 3, column 1")
            );
        }
    }

    #[test]
    fn yaml_interpolated_messages_collapse_to_static_reasons() {
        for (message, expected) in [
            (
                "unknown node key: secret_key",
                "unknown node key at line 1, column 1",
            ),
            (
                "unknown scope: private_scope",
                "unknown scope reference at line 1, column 1",
            ),
            (
                "invalid noop config: {error}",
                "invalid noop config at line 1, column 1",
            ),
            (
                "secret_node: invalid node key: x",
                "invalid workflow YAML at line 1, column 1",
            ),
        ] {
            let diagnostic = SourceDiagnostic::yaml(message, 1, 1);
            assert_eq!(diagnostic.browser_message(), expected);
            assert!(!diagnostic.browser_message().contains("secret"));
        }
    }

    #[test]
    fn unlocated_diagnostics_render_reason_only() {
        let diagnostic = SourceDiagnostic::new("calculation requires an explicit finish");
        assert_eq!(
            diagnostic.browser_message(),
            "calculation requires an explicit finish"
        );
        assert_eq!(
            diagnostic.definition_message(),
            "calculation requires an explicit finish"
        );
    }
}
