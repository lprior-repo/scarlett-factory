pub mod chart;
pub mod editor;
pub mod http;
pub mod keyboard;
pub mod metrics;
pub mod metrics_state;
pub mod ports;
pub mod templates;

#[cfg(test)]
mod tests;

use dioxus::prelude::*;

pub use editor::{InsightsEditor, insights_new_path, insights_path};
pub use metrics::MetricsDashboard;
pub use ports::{InsightsPort, MetricsPort};
pub use templates::{InsightsPlaceholder, NewInsight};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    InsightsEditor,
    NewInsight,
    V2InsightsPlaceholder,
    Metrics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenMetadata {
    pub screen: Screen,
    pub title: &'static str,
    pub path: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registration {
    pub screens: &'static [ScreenMetadata],
}

pub const SCREENS: &[ScreenMetadata] = &[
    ScreenMetadata {
        screen: Screen::InsightsEditor,
        title: "Insights",
        path: "/factories/:project_id/insights?:sql&:name&:query",
    },
    ScreenMetadata {
        screen: Screen::NewInsight,
        title: "New Query",
        path: "/factories/:project_id/insights/new",
    },
    ScreenMetadata {
        screen: Screen::V2InsightsPlaceholder,
        title: "Insights",
        path: "/v2/factories/:project_id/insights (hash-route parity: /v2/#/insights)",
    },
    ScreenMetadata {
        screen: Screen::Metrics,
        title: "Metrics",
        path: "/factories/:project_id/observe/metrics?:..query",
    },
];

pub const fn registration() -> Registration {
    Registration { screens: SCREENS }
}

pub fn encode(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            b' ' => encoded.push_str("%20"),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

pub fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        decoded.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        decoded.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

pub fn raw_route_query() -> String {
    let router = match dioxus::router::try_router() {
        Some(router) => router,
        None => return String::new(),
    };
    crate::routes::raw_query(&router.full_route_string()).to_owned()
}

pub fn decode_query(query: &str) -> Vec<(String, String)> {
    query
        .trim_start_matches('?')
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            (decode(key), decode(value))
        })
        .collect()
}

pub fn decode_query_value(query: &str, key: &str) -> Option<String> {
    decode_query(query)
        .into_iter()
        .find(|(candidate, _)| candidate == key)
        .map(|(_, value)| value)
}

#[component]
pub fn Unconfigured(screen: Screen) -> Element {
    let title = SCREENS
        .iter()
        .find(|metadata| metadata.screen == screen)
        .map_or("Screen", |metadata| metadata.title);
    rsx! {
        section { aria_labelledby: "unconfigured-heading",
            h1 { id: "unconfigured-heading", "{title}" }
            div { role: "alert",
                p { "The project-scoped data port is not configured for this screen." }
                p { "No request was sent. Connect the port and retry." }
            }
        }
    }
}
