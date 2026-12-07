//! The adapter option defaults of `createSlackChannelsConfig` (slack.js).
//!
//! The original resolves two options before it builds the Chat SDK adapter:
//! `streaming` is on unless the caller passes `false`, and `formatError`
//! falls back to the run error card when the caller gives none. The adapter,
//! handlers, and resolvers that the same function wires together belong to
//! the Chat SDK and the other slices, so they are not ported here.

/// The two adapter options after the defaults are applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSlackOptions<F> {
    pub streaming: bool,
    pub format_error: F,
}

/// Applies `createSlackChannelsConfig`'s defaults. `streaming` defaults to on;
/// `null` and `undefined` both mean "not given" in the original, so only an
/// explicit `false` turns streaming off. `format_error` falls back to
/// `default_format_error` (the run error card in the original).
pub fn resolve_slack_options<F>(
    streaming: Option<bool>,
    format_error: Option<F>,
    default_format_error: F,
) -> ResolvedSlackOptions<F> {
    ResolvedSlackOptions {
        streaming: streaming.unwrap_or(true),
        format_error: format_error.unwrap_or(default_format_error),
    }
}
