pub const PLATFORM_MCP_AUTHORIZATION_SERVER: &str = "https://auth-kit.mastra.ai";

pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{9}'
            | '\u{B}'
            | '\u{C}'
            | ' '
            | '\u{A0}'
            | '\u{FEFF}'
            | '\n'
            | '\r'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

pub fn resolve_authorization_servers(
    provider_name: &str,
    configured: Option<&[String]>,
    env_value: Option<&str>,
) -> Vec<String> {
    if let Some(servers) = configured.filter(|servers| !servers.is_empty()) {
        return servers.to_vec();
    }
    if let Some(from_env) = env_value.map(js_trim).filter(|value| !value.is_empty()) {
        return vec![from_env.to_owned()];
    }
    if provider_name == "mastra-studio" {
        return vec![PLATFORM_MCP_AUTHORIZATION_SERVER.to_owned()];
    }
    Vec::new()
}
