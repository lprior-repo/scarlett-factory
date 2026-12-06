//! Links used by Factory's Slack reply processor. No Slack I/O or project resolution.

use crate::js_whitespace;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    Models,
    Memory,
    VoiceInput,
}

/// Returns the settings link for the selected Factory project, not the Slack team.
/// The configured public origin is treated as text, just as in Factory.
pub fn settings_link(origin: Option<&str>, project_id: &str, page: SettingsPage) -> Option<String> {
    let origin = origin?.trim_matches(js_whitespace).trim_end_matches('/');
    if origin.is_empty() {
        return None;
    }
    let section = match page {
        SettingsPage::Models => "/settings/models",
        SettingsPage::Memory => "/settings/memory",
        SettingsPage::VoiceInput => "/settings/models#voice-input",
    };
    let mut url = String::with_capacity(
        origin.len() + "/factories/".len() + project_id.len() + section.len(),
    );
    url.push_str(origin);
    url.push_str("/factories/");
    push_component(&mut url, project_id);
    url.push_str(section);
    Some(url)
}

fn push_component(output: &mut String, input: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            output.push(char::from(byte));
        } else {
            output.push('%');
            output.push(char::from(HEX[usize::from(byte >> 4)]));
            output.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SettingsPage, settings_link};
    use serde_json::{Value, json};

    #[test]
    fn matches_pinned_slack_settings_links() -> Result<(), Box<dyn std::error::Error>> {
        use SettingsPage::{Memory, Models, VoiceInput};
        let pinned: Value =
            serde_json::from_str(include_str!("../parity/slack_settings_links.json"))?;
        for (name, origin) in [
            ("absent", None),
            ("blank", Some("   ")),
            ("origin", Some(" https://factory.example/base/// ")),
        ] {
            let projects = pinned[name]
                .as_object()
                .ok_or_else(|| std::io::Error::other("invalid slack links fixture"))?;
            for (project_id, expected) in projects {
                assert_eq!(
                    json!({
                        "model": settings_link(origin, project_id, Models),
                        "memory": settings_link(origin, project_id, Memory),
                        "voice": settings_link(origin, project_id, VoiceInput),
                    }),
                    *expected,
                    "{name}: {project_id}"
                );
            }
        }
        assert_eq!(
            settings_link(
                Some("\u{feff}https://factory.example/base///\u{3000}"),
                "fp-2",
                VoiceInput
            )
            .as_deref(),
            Some("https://factory.example/base/factories/fp-2/settings/models#voice-input")
        );
        assert_eq!(
            settings_link(Some("\u{feff}///\u{3000}"), "fp-2", Models),
            None
        );
        Ok(())
    }
}
