use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::memory::number_value;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct McpForm {
    pub name: String,
    pub description: String,
    pub server: String,
    pub stdio: bool,
    pub url: String,
    pub timeout: Option<f64>,
    pub command: String,
    pub arguments: String,
    pub environment: Vec<(String, String)>,
    pub selected: BTreeMap<String, Value>,
}

impl Default for McpForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            server: "default".into(),
            stdio: false,
            url: String::new(),
            timeout: Some(30_000.0),
            command: String::new(),
            arguments: String::new(),
            environment: Vec::new(),
            selected: BTreeMap::new(),
        }
    }
}

impl McpForm {
    pub(super) fn problem(&self) -> Option<&'static str> {
        if self.name.trim().is_empty() {
            return Some("Name is required");
        }
        if self.server.trim().is_empty() {
            return Some("Server name is required");
        }
        if self.stdio {
            return self
                .command
                .trim()
                .is_empty()
                .then_some("Command is required");
        }
        let url = self.url.trim();
        if url.is_empty() {
            Some("URL is required")
        } else if !url.starts_with("http://") && !url.starts_with("https://") {
            Some("URL must start with http:// or https://")
        } else {
            None
        }
    }

    pub(super) fn servers(&self) -> Value {
        let config = if self.stdio {
            let mut config = json!({
                "type": "stdio",
                "command": self.command.trim(),
                "args": self.arguments.lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>(),
            });
            let environment: BTreeMap<&str, &str> = self
                .environment
                .iter()
                .filter(|(key, _)| !key.trim().is_empty())
                .map(|(key, value)| (key.trim(), value.as_str()))
                .collect();
            if !environment.is_empty() {
                config["env"] = json!(environment);
            }
            config
        } else {
            let mut config = json!({"type": "http", "url": self.url.trim()});
            if let Some(timeout) = self.timeout {
                config["timeout"] = number_value(timeout);
            }
            config
        };
        json!({ self.server.trim(): config })
    }

    pub(super) fn read(name: &str, description: &str, servers: &Value) -> Self {
        let mut form = Self {
            name: name.into(),
            description: description.into(),
            ..Self::default()
        };
        if let Some((server, config)) = servers
            .as_object()
            .and_then(|servers| servers.iter().next())
        {
            form.server.clone_from(server);
            form.stdio = config["type"] == "stdio" || config["command"].is_string();
            form.url = config["url"].as_str().unwrap_or_default().into();
            form.timeout = config["timeout"].as_f64();
            form.command = config["command"].as_str().unwrap_or_default().into();
            form.arguments = config["args"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            form.environment = config["env"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_owned()))
                .collect();
        }
        form
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_settings_match_the_upstream_shapes() {
        let http = McpForm {
            name: "Docs".into(),
            url: " https://mcp.example/sse ".into(),
            ..McpForm::default()
        };
        assert_eq!(http.problem(), None);
        assert_eq!(
            http.servers(),
            json!({"default": {"type": "http", "url": "https://mcp.example/sse", "timeout": 30000}})
        );
        let stdio = McpForm {
            name: "Local".into(),
            server: "files".into(),
            stdio: true,
            command: "npx".into(),
            arguments: "-y\n\nfiles".into(),
            environment: vec![("TOKEN".into(), "x".into()), (" ".into(), "y".into())],
            ..McpForm::default()
        };
        assert_eq!(
            stdio.servers(),
            json!({"files": {"type": "stdio", "command": "npx", "args": ["-y", "files"], "env": {"TOKEN": "x"}}})
        );
        assert_eq!(
            McpForm::read("Local", "", &stdio.servers()).servers(),
            stdio.servers()
        );
    }

    #[test]
    fn a_client_needs_a_name_and_a_reachable_server() {
        let mut form = McpForm::default();
        assert_eq!(form.problem(), Some("Name is required"));
        form.name = "Docs".into();
        assert_eq!(form.problem(), Some("URL is required"));
        form.url = "ftp://x".into();
        assert_eq!(
            form.problem(),
            Some("URL must start with http:// or https://")
        );
        form.stdio = true;
        assert_eq!(form.problem(), Some("Command is required"));
    }
}
