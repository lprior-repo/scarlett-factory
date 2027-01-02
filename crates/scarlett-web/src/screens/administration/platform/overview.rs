use dioxus::prelude::*;

use super::NAV_SECTIONS;
use crate::screens::administration::{AccessContext, components::shell};

pub fn settings_index(access: AccessContext) -> Element {
    let title = "Settings";
    let project_id = access.project_id.clone().unwrap_or_default();
    let body = rsx! {
        div { class: "administration-settings-index",
            for section in NAV_SECTIONS {
                section { key: "{section.key}",
                    if section.key != "diagnostics" { hr {} }
                    if !section.label.is_empty() { h2 { "{section.label}" } }
                    div { class: "administration-card-grid",
                        for item in section.items {
                            Link {
                                key: "{item.href}",
                                class: "administration-settings-card",
                                to: item.target(&project_id),
                                span { class: "administration-card-icon", aria_hidden: "true", "◆" }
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
