use crate::contracts::js_whitespace;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    Models,
    Memory,
    VoiceInput,
}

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

    
}
