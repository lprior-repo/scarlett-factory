use dioxus::prelude::*;

use super::NAV_SECTIONS;
use crate::parity::s9::{AccessContext, ScreenKind, components::shell};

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

pub fn unimplemented_screen(kind: ScreenKind, access: AccessContext) -> Element {
    let title = kind.title();
    let project_id = access.project_id.clone().unwrap_or_default();
    let body = rsx! {
        section { class: "s9-empty-page",
            h1 { "{title}" }
            p { class: "s9-empty-label", role: "status", "Not implemented" }
            p { "This settings section is advertised in navigation, but no screen or server API has been implemented for it yet. No data is shown in its place." }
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
    fn unimplemented_screen_is_labelled_and_shows_no_data() {
        fn fixture(props: (ScreenKind, AccessContext)) -> Element {
            unimplemented_screen(props.0, props.1)
        }
        let access = AccessContext {
            authenticated: true,
            project_id: Some("p".into()),
            can_read_project: true,
            visible_run_ids: Vec::new(),
        };
        for kind in [
            ScreenKind::Environments,
            ScreenKind::Mcps,
            ScreenKind::Variables,
            ScreenKind::Secrets,
        ] {
            let mut dom = VirtualDom::new_with_props(fixture, (kind, access.clone()));
            dom.rebuild_in_place();
            let mut text = String::new();
            for id in 0..1024 {
                let Some(scope) = dom.get_scope(ScopeId(id)) else { break };
                text.push_str(&crate::parity::s9::components::collect_text(scope.root_node()));
            }
            assert!(text.contains("Not implemented"), "{kind:?}");
            assert!(text.contains(kind.title()), "{kind:?}");
        }
    }

    #[test]
    fn placeholder_contains_upstream_not_available_copy() {
        let text = crate::parity::s9::components::render(v2_settings_placeholder());
        assert!(text.contains("Not available yet"));
        assert!(text.contains("Settings is on the map but not built yet."));
    }
}
