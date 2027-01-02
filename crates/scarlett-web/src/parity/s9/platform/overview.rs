use dioxus::prelude::*;

use super::NAV_SECTIONS;
use crate::parity::s9::{AccessContext, components::shell};

pub fn settings_index(access: AccessContext) -> Element {
    let title = "Settings";
    let project_id = access.project_id.clone().unwrap_or_default();
    let body = rsx! {
        div { class: "s9-settings-index",
            for section in NAV_SECTIONS {
                section { key: "{section.key}",
                    if section.key != "diagnostics" { hr {} }
                    if !section.label.is_empty() { h2 { "{section.label}" } }
                    div { class: "s9-card-grid",
                        for item in section.items {
                            a {
                                key: "{item.href}",
                                class: "s9-settings-card",
                                href: "{item.route(&project_id)}",
                                span { class: "s9-card-icon", aria_hidden: "true", "◆" }
                                strong { "{item.name}" }
                                p { "{item.description}" }
                            }
                        }
                    }
                }
            }
        }
    };
    shell(title, Some(&project_id), None, body)
}

pub fn v2_settings_placeholder() -> Element {
    rsx! {
        main { class: "s9-empty-page",
            h1 { "Settings" }
            p { class: "s9-empty-label", "Not available yet" }
            p { "Settings is on the map but not built yet." }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_contains_upstream_not_available_copy() {
        let text = crate::parity::s9::components::render(v2_settings_placeholder());
        assert!(text.contains("Not available yet"));
        assert!(text.contains("Settings is on the map but not built yet."));
    }
}
