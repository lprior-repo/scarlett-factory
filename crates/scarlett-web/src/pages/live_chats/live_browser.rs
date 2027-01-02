use dioxus::prelude::*;

#[cfg(target_arch = "wasm32")]
mod web;

#[component]
pub(super) fn BrowserPanel(project_id: String, agent_id: String, thread_id: String) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        section { aria_label: "Live browser", style: "min-inline-size: 0;",
            button {
                r#type: "button",
                aria_expanded: open(),
                onclick: move |_| open.toggle(),
                if open() { "Close live browser" } else { "Open live browser" }
            }
            if open() {
                LiveBrowser { key: "{project_id}/{agent_id}/{thread_id}", project_id, agent_id, thread_id }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
use web::LiveBrowser;

#[cfg(not(target_arch = "wasm32"))]
#[component]
fn LiveBrowser(project_id: String, agent_id: String, thread_id: String) -> Element {
    let _ = (project_id, agent_id, thread_id);
    rsx! { p { role: "status", "Live browser viewing requires the web client." } }
}

#[cfg(any(test, target_arch = "wasm32"))]
mod protocol {
    use serde::Deserialize;

    pub(super) const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
    const MAX_CONTROL_BYTES: usize = 32 * 1024;

    #[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
    #[serde(rename_all = "snake_case")]
    pub(super) enum Status {
        Connected,
        BrowserStarting,
        Streaming,
        BrowserClosed,
    }

    #[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
    pub(super) struct Viewport {
        pub(super) width: u32,
        pub(super) height: u32,
    }

    #[derive(Debug, Deserialize, PartialEq, Eq)]
    #[serde(untagged, deny_unknown_fields)]
    enum Control {
        State { status: Status },
        Page { url: String },
        Size { viewport: Viewport },
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum Message<'a> {
        Status(Status),
        Url(String),
        Viewport(Viewport),
        Frame(&'a str),
    }

    pub(super) fn parse(text: &str) -> Option<Message<'_>> {
        if text.starts_with("/9j/") {
            if text.len() > MAX_FRAME_BYTES || !text.len().is_multiple_of(4) {
                return None;
            }
            let data = text.trim_end_matches('=');
            return (text.len() - data.len() <= 2
                && data.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')))
                .then_some(Message::Frame(text));
        }
        if text.len() > MAX_CONTROL_BYTES {
            return None;
        }
        match serde_json::from_str(text).ok()? {
            Control::State { status } => Some(Message::Status(status)),
            Control::Page { url } if !url.is_empty() => Some(Message::Url(url)),
            Control::Size { viewport } if viewport.width > 0 && viewport.height > 0 => {
                Some(Message::Viewport(viewport))
            }
            _ => None,
        }
    }

    pub(super) fn display_url(raw: &str) -> Option<String> {
        let mut url = url::Url::parse(raw).ok()?;
        match url.scheme() {
            "http" | "https" if url.has_host() => {
                url.set_password(None).ok()?;
                url.set_username("").ok()?;
                url.set_query(None);
                url.set_fragment(None);
                Some(url.to_string())
            }
            "about" if url.path() == "blank" => Some("about:blank".into()),
            scheme => Some(format!("{scheme}:…")),
        }
    }

    pub(super) fn scale(point: (f64, f64), displayed: (f64, f64), viewport: Viewport) -> Option<(f64, f64)> {
        let (x, y) = point;
        let (width, height) = displayed;
        if ![x, y, width, height].into_iter().all(f64::is_finite)
            || width <= 0.0 || height <= 0.0 || viewport.width == 0 || viewport.height == 0
        {
            return None;
        }
        let map = |position: f64, size: f64, device: u32| {
            (position.clamp(0.0, size) / size * f64::from(device)).min(f64::from(device) - 1.0)
        };
        Some((map(x, width, viewport.width), map(y, height, viewport.height)))
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Connection {
        #[cfg(target_arch = "wasm32")]
        Connecting,
        Starting,
        Live,
        #[cfg(target_arch = "wasm32")]
        Retrying,
        Disconnected,
        Denied,
        Unavailable,
        Ended,
    }

    pub(super) fn server_state(status: Status) -> Connection {
        match status {
            Status::Connected | Status::BrowserStarting => Connection::Starting,
            Status::Streaming => Connection::Live,
            Status::BrowserClosed => Connection::Ended,
        }
    }

    pub(super) fn ticket_failure(status: u16) -> Connection {
        match status {
            400 | 401 | 403 => Connection::Denied,
            404 => Connection::Unavailable,
            _ => Connection::Disconnected,
        }
    }

    pub(super) fn retry_delay(state: Connection, retries_used: usize) -> Option<u32> {
        if state != Connection::Disconnected {
            return None;
        }
        [500, 1_000, 2_000].get(retries_used).copied()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn malformed_messages_do_not_become_frames_or_control_events() {
            for text in [
                "", "not base64", "/9j/====", "/9j/!A==", "{broken", r#"{"status":"unknown"}"#,
                r#"{"url":24}"#, r#"{"viewport":{"width":0,"height":10}}"#,
                r#"{"viewport":{"width":10}}"#, r#"{"status":"streaming","url":"about:blank"}"#,
            ] {
                assert_eq!(parse(text), None, "{text}");
            }
            assert_eq!(parse("/9j/2Q=="), Some(Message::Frame("/9j/2Q==")));
            assert_eq!(parse(r#"{"url":"about:blank"}"#), Some(Message::Url("about:blank".into())));
            assert_eq!(parse(r#"{"viewport":{"width":800,"height":600}}"#), Some(Message::Viewport(Viewport { width: 800, height: 600 })));
        }

        #[test]
        fn displayed_url_excludes_credentials_and_opaque_payloads() {
            assert_eq!(display_url("https://name:private@example.test/page?token=private#private").as_deref(), Some("https://example.test/page"));
            assert_eq!(display_url("data:text/plain,private").as_deref(), Some("data:…"));
            assert_eq!(display_url("about:blank").as_deref(), Some("about:blank"));
        }

        #[test]
        fn displayed_coordinates_map_to_the_remote_viewport() {
            let viewport = Viewport { width: 1280, height: 720 };
            assert_eq!(scale((100.0, 90.0), (640.0, 360.0), viewport), Some((200.0, 180.0)));
            assert_eq!(scale((800.0, 100.0), (2560.0, 720.0), viewport), Some((400.0, 100.0)));
            assert_eq!(scale((-5.0, 1000.0), (800.0, 600.0), viewport), Some((0.0, 719.0)));
            assert_eq!(scale((50.0, 50.0), (0.0, 600.0), viewport), None);
            assert_eq!(scale((f64::INFINITY, 0.0), (640.0, 360.0), viewport), None);
        }

        #[test]
        fn disconnect_backoff_stops_after_three_retries() {
            let lost = Connection::Disconnected;
            assert_eq!(retry_delay(lost, 0), Some(500));
            assert_eq!(retry_delay(lost, 1), Some(1_000));
            assert_eq!(retry_delay(lost, 2), Some(2_000));
            assert_eq!(retry_delay(lost, 3), None);
        }

        #[test]
        fn denied_ticket_is_not_retried() {
            for status in [400, 401, 403] {
                let denied = ticket_failure(status);
                assert_eq!(denied, Connection::Denied);
                assert_eq!(retry_delay(denied, 0), None);
            }
            assert_eq!(ticket_failure(404), Connection::Unavailable);
            assert_eq!(retry_delay(ticket_failure(503), 0), Some(500));
        }

        #[test]
        fn browser_closed_ends_the_session_without_reopening_it() {
            let state = |text| match parse(text) {
                Some(Message::Status(status)) => Some(server_state(status)),
                _ => None,
            };
            assert_eq!(state(r#"{"status":"connected"}"#), Some(Connection::Starting));
            assert_eq!(retry_delay(Connection::Live, 0), None);
            assert_eq!(state(r#"{"status":"browser_starting"}"#), Some(Connection::Starting));
            assert_eq!(state(r#"{"status":"streaming"}"#), Some(Connection::Live));
            assert_eq!(state(r#"{"status":"browser_closed"}"#), Some(Connection::Ended));
            assert_eq!(retry_delay(Connection::Ended, 0), None);
        }
    }
}
