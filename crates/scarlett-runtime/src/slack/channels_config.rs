#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSlackOptions<F> {
    pub streaming: bool,
    pub format_error: F,
}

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
