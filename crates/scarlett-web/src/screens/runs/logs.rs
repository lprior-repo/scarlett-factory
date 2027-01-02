use dioxus::prelude::*;

use super::client::{Api, ApiError};
use super::common::{Failure, Loading, Notice};
use super::model::CommandLog;

pub const LOG_PAGE_BYTES: u64 = 64 * 1024;
pub const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogView {
    pub text: String,
    pub start_offset: u64,
    /// First byte not rendered. This is the offset the next request must use.
    pub next_offset: u64,
    pub server_next_offset: u64,
    pub total_bytes: u64,
    pub eof: bool,
    pub truncated: bool,
}

impl LogView {
    pub fn from_bytes(
        bytes: &[u8],
        server_next_offset: u64,
        total_bytes: u64,
        eof: bool,
    ) -> Result<Self, String> {
        Self::from_slice(bytes, 0, server_next_offset, total_bytes, eof)
    }

    pub fn from_slice(
        bytes: &[u8],
        start_offset: u64,
        server_next_offset: u64,
        total_bytes: u64,
        eof: bool,
    ) -> Result<Self, String> {
        let truncated = bytes.len() > MAX_LOG_BYTES;
        let end = bytes.len().min(MAX_LOG_BYTES);
        let valid_end = match std::str::from_utf8(&bytes[..end]) {
            Ok(_) => end,
            Err(error) if error.error_len().is_none() && !(eof && end == bytes.len()) => {
                error.valid_up_to()
            }
            Err(error) => {
                return Err(format!(
                    "Command output is not valid UTF-8 at byte {}.",
                    start_offset.saturating_add(error.valid_up_to() as u64)
                ));
            }
        };
        let text = std::str::from_utf8(&bytes[..valid_end])
            .map_err(|error| error.to_string())?
            .to_owned();
        let next_offset = start_offset.saturating_add(valid_end as u64);
        Ok(Self {
            text,
            start_offset,
            next_offset,
            server_next_offset,
            total_bytes,
            eof: eof && valid_end == bytes.len() && !truncated,
            truncated,
        })
    }

    pub fn from_page(page: CommandLog) -> Result<Self, String> {
        let bytes = page.bytes().map_err(str::to_owned)?;
        Self::from_slice(
            &bytes,
            page.offset,
            page.next_offset,
            page.total_bytes,
            page.eof,
        )
    }

    pub fn has_continuation(&self) -> bool {
        !self.eof
            || self.next_offset < self.server_next_offset
            || self.next_offset < self.total_bytes
    }
}

pub async fn load_log(
    api: &Api,
    project: &str,
    run_id: &str,
    stage_id: &str,
) -> Result<LogView, ApiError> {
    load_log_from(api, project, run_id, stage_id, 0).await
}

pub async fn load_log_from(
    api: &Api,
    project: &str,
    run_id: &str,
    stage_id: &str,
    start_offset: u64,
) -> Result<LogView, ApiError> {
    let mut bytes = Vec::new();
    let mut offset = start_offset;
    loop {
        let page = api
            .command_log(project, run_id, stage_id, offset, LOG_PAGE_BYTES)
            .await?;
        if page.offset != offset {
            return Err(ApiError::transport(
                "Factory returned a log slice at an unexpected byte offset. Retry the request."
                    .to_owned(),
            ));
        }
        let chunk = page
            .bytes()
            .map_err(|message| ApiError::transport(message.to_owned()))?;
        if page.next_offset <= offset && !page.eof {
            return Err(ApiError::transport(
                "Factory returned a log slice that made no progress. Retry the request.".to_owned(),
            ));
        }
        if page.next_offset.saturating_sub(offset) as usize != chunk.len() {
            return Err(ApiError::transport("Factory returned a log slice whose byte count does not match its offsets. Retry the request.".to_owned()));
        }
        let remaining = MAX_LOG_BYTES.saturating_add(1).saturating_sub(bytes.len());
        bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        offset = page.next_offset;
        if page.eof || bytes.len() > MAX_LOG_BYTES {
            return LogView::from_slice(&bytes, start_offset, offset, page.total_bytes, page.eof)
                .map_err(ApiError::transport);
        }
    }
}

fn log_error_message(error: &ApiError) -> String {
    match (error.status, error.code.as_deref()) {
        (Some(status), Some(code)) => format!("{} (HTTP {status}, {code})", error.message),
        (Some(status), None) => format!("{} (HTTP {status})", error.message),
        (None, Some(code)) => format!("{} ({code})", error.message),
        (None, None) => error.message.clone(),
    }
}

#[component]
pub fn CommandLogs(project: String, api: Api, run_id: String, stage_id: String) -> Element {
    let mut revision = use_signal(|| 0u64);
    let mut start_offset = use_signal(|| 0u64);
    let refresh = revision();
    let resource = use_resource(use_reactive!(|(
        api,
        project,
        run_id,
        stage_id,
        refresh,
    )| {
        let _ = refresh;
        let start_offset = start_offset();
        async move { load_log_from(&api, &project, &run_id, &stage_id, start_offset).await }
    }));
    let loaded = resource.read();
    rsx! {
        section { class: "runs-logs", aria_label: "Command output",
            h2 { "Command output" }
            button { r#type: "button", onclick: move |_| {
                start_offset.set(0);
                revision += 1;
            }, "Reload output" }
            match &*loaded {
                None => rsx! { Loading { label: "Loading command output…" } },
                Some(Err(error)) => rsx! { Failure { title: "Failed to load output.", message: log_error_message(error), on_retry: move |_| revision += 1 } },
                Some(Ok(view)) => {
                    let continuation_offset = view.next_offset;
                    rsx! {
                    if view.truncated {
                        Notice { message: format!("Output was truncated at byte {} to keep this page responsive. Continue from that byte to load more.", view.next_offset), tone: "error" }
                    }
                    pre { class: "runs-log", tabindex: 0, role: "log", aria_label: "Command output", "{view.text}" }
                    p { "Rendered bytes {view.start_offset} through {view.next_offset} of {view.total_bytes}" }
                    if view.has_continuation() {
                        button { r#type: "button", onclick: move |_| {
                            start_offset.set(continuation_offset);
                            revision += 1;
                        }, "Load more output" }
                    }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_continuation_starts_at_first_unrendered_byte() {
        let bytes = vec![b'x'; MAX_LOG_BYTES + 100];
        let view = LogView::from_slice(&bytes, 50, 50 + bytes.len() as u64, 10_000, true).unwrap();
        assert_eq!(view.next_offset, 50 + MAX_LOG_BYTES as u64);
        assert_eq!(view.server_next_offset, 50 + bytes.len() as u64);
        assert!(view.truncated);
        assert!(!view.eof);
        assert!(view.has_continuation());
    }

    #[test]
    fn split_utf8_is_not_rendered_or_skipped() {
        let bytes = [b'a', 0xf0, 0x9f, 0x92];
        let view = LogView::from_slice(&bytes, 10, 14, 14, false).unwrap();
        assert_eq!(view.text, "a");
        assert_eq!(view.next_offset, 11);
        assert!(view.has_continuation());
        assert!(LogView::from_slice(&bytes, 10, 14, 14, true).is_err());
    }

    #[test]
    fn complete_page_has_no_continuation() {
        let view = LogView::from_bytes(b"done", 4, 4, true).unwrap();
        assert_eq!(view.next_offset, 4);
        assert!(view.eof);
        assert!(!view.has_continuation());
    }
}
