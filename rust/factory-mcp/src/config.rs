//! Port of `resolveMcpAuthorizationServers` in `dist/mcp/routes.js`.

/// Mastra Platform's WorkOS AuthKit, where Platform users sign in.
pub const PLATFORM_MCP_AUTHORIZATION_SERVER: &str = "https://auth-kit.mastra.ai";

/// JavaScript `WhiteSpace` and `LineTerminator` code points (what `\s` and `String#trim` strip).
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
            | '\u{2000}'..='\u{200A}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

/// JavaScript `String#trim`.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// `config?.authorizationServers?.length` → the configured list; else
/// `MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER` (trimmed, when non-empty); else the Platform
/// server for `mastra-studio`; else none.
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
