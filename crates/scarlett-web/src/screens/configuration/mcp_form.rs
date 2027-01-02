use dioxus::prelude::*;

use super::api::{
    CreateMcpServerRequest, McpProtocol, McpServer, McpServerSettings, McpTransportInput,
    McpTransportView,
};
use super::common::{
    FormFooter, InlineError, KeyValueEditor, KeyValueEntry, Panel, entries_from_keys, id_is_valid,
    map_from_entries, optional,
};

pub const DEFAULT_STARTUP_TIMEOUT_SECS: u64 = 10;
pub const DEFAULT_TOOL_TIMEOUT_SECS: u64 = 60;
pub const DEFAULT_SANDBOX_PORT: u32 = 3000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum McpTransportKind {
    #[default]
    Stdio,
    Http,
    Sandbox,
}

impl McpTransportKind {
    pub const ALL: [Self; 3] = [Self::Stdio, Self::Http, Self::Sandbox];

    pub fn parse(value: &str) -> Self {
        match value {
            "http" => Self::Http,
            "sandbox" => Self::Sandbox,
            _ => Self::Stdio,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Sandbox => "sandbox",
        }
    }

    pub fn label(self) -> String {
        super::environment_form::provider_label(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct McpServerFormValues {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub startup_timeout_secs: u64,
    pub tool_timeout_secs: u64,
    pub transport: McpTransportKind,
    pub command: String,
    pub protocol: McpProtocol,
    pub url: String,
    pub headers: Vec<KeyValueEntry>,
    pub port: u32,
    pub env: Vec<KeyValueEntry>,
}

impl McpServerFormValues {
    pub fn new(kind: McpTransportKind) -> Self {
        Self {
            id: String::new(),
            display_name: String::new(),
            description: String::new(),
            startup_timeout_secs: DEFAULT_STARTUP_TIMEOUT_SECS,
            tool_timeout_secs: DEFAULT_TOOL_TIMEOUT_SECS,
            transport: kind,
            command: String::new(),
            protocol: McpProtocol::StreamableHttp,
            url: String::new(),
            headers: Vec::new(),
            port: DEFAULT_SANDBOX_PORT,
            env: Vec::new(),
        }
    }

    pub fn from_server(server: &McpServer) -> Self {
        let mut values = Self::new(McpTransportKind::parse(transport_kind(&server.transport)));
        values.id = server.id.clone();
        values.display_name = server.display_name.clone();
        values.description = server.description.clone().unwrap_or_default();
        values.startup_timeout_secs = server.startup_timeout_secs;
        values.tool_timeout_secs = server.tool_timeout_secs;
        match &server.transport {
            McpTransportView::Stdio { command, env_keys } => {
                values.command = command_to_input(command);
                values.env = entries_from_keys(env_keys);
            }
            McpTransportView::Http {
                protocol,
                url,
                header_keys,
            } => {
                values.protocol = *protocol;
                values.url = url.clone();
                values.headers = entries_from_keys(header_keys);
            }
            McpTransportView::Sandbox {
                protocol,
                command,
                port,
                env_keys,
            } => {
                values.protocol = *protocol;
                values.command = command_to_input(command);
                values.port = u32::from(*port);
                values.env = entries_from_keys(env_keys);
            }
        }
        values
    }

    pub fn active_entries(&self) -> &[KeyValueEntry] {
        if self.transport == McpTransportKind::Http {
            &self.headers
        } else {
            &self.env
        }
    }

    pub fn write_only_rows_have_values(&self) -> bool {
        self.active_entries()
            .iter()
            .all(|entry| entry.key.trim().is_empty() || !entry.value.is_empty())
    }

    pub fn settings(&self) -> McpServerSettings {
        let protocol = (self.protocol != McpProtocol::StreamableHttp).then_some(self.protocol);
        let transport = match self.transport {
            McpTransportKind::Stdio => McpTransportInput::Stdio {
                command: command_from_input(&self.command),
                env: map_from_entries(&self.env),
            },
            McpTransportKind::Http => McpTransportInput::Http {
                protocol,
                url: self.url.trim().to_owned(),
                headers: map_from_entries(&self.headers),
            },
            McpTransportKind::Sandbox => McpTransportInput::Sandbox {
                protocol,
                command: command_from_input(&self.command),
                port: self.port as u16,
                env: map_from_entries(&self.env),
            },
        };
        McpServerSettings {
            display_name: self.display_name.trim().to_owned(),
            description: optional(&self.description),
            transport,
            startup_timeout_secs: self.startup_timeout_secs,
            tool_timeout_secs: self.tool_timeout_secs,
        }
    }

    pub fn create_request(&self) -> CreateMcpServerRequest {
        CreateMcpServerRequest {
            id: self.id.trim().to_owned(),
            settings: self.settings(),
        }
    }
}

pub fn has_write_only_values(server: &McpServer) -> bool {
    match &server.transport {
        McpTransportView::Stdio { env_keys, .. } | McpTransportView::Sandbox { env_keys, .. } => {
            !env_keys.is_empty()
        }
        McpTransportView::Http { header_keys, .. } => !header_keys.is_empty(),
    }
}

pub fn transport_kind(transport: &McpTransportView) -> &'static str {
    match transport {
        McpTransportView::Stdio { .. } => "stdio",
        McpTransportView::Http { .. } => "http",
        McpTransportView::Sandbox { .. } => "sandbox",
    }
}

pub fn command_from_input(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut chars = command.chars();
    let mut quote = None;
    let mut started = false;
    while let Some(character) = chars.next() {
        match quote {
            Some('\'') => {
                if character == '\'' {
                    quote = None;
                } else {
                    word.push(character);
                }
            }
            Some('"') => match character {
                '"' => quote = None,
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        word.push(escaped);
                    }
                }
                _ => word.push(character),
            },
            Some(_) => unreachable!(),
            None => match character {
                '\'' | '"' => {
                    quote = Some(character);
                    started = true;
                }
                '\\' => {
                    started = true;
                    if let Some(escaped) = chars.next() {
                        word.push(escaped);
                    }
                }
                character if character.is_whitespace() => {
                    if started {
                        words.push(std::mem::take(&mut word));
                        started = false;
                    }
                }
                _ => {
                    started = true;
                    word.push(character);
                }
            },
        }
    }
    if started {
        words.push(word);
    }
    words
}

pub fn command_to_input(command: &[String]) -> String {
    command
        .iter()
        .map(|word| {
            if !word.is_empty()
                && word.chars().all(|character| {
                    !character.is_whitespace()
                        && character != '"'
                        && character != '\''
                        && character != '\\'
                })
            {
                word.clone()
            } else {
                format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn is_mcp_form_valid(values: &McpServerFormValues, is_edit: bool) -> bool {
    if !is_edit && !id_is_valid(values.id.trim()) {
        return false;
    }
    if values.display_name.trim().is_empty() {
        return false;
    }
    let transport_valid = match values.transport {
        McpTransportKind::Stdio => !values.command.trim().is_empty(),
        McpTransportKind::Http => !values.url.trim().is_empty(),
        McpTransportKind::Sandbox => {
            !values.command.trim().is_empty() && (1..=65535).contains(&values.port)
        }
    };
    if !transport_valid {
        return false;
    }
    !is_edit || values.write_only_rows_have_values()
}

pub fn transport_summary(server: &McpServer) -> String {
    match &server.transport {
        McpTransportView::Stdio { command, .. } => command.join(" "),
        McpTransportView::Http { url, .. } => url.clone(),
        McpTransportView::Sandbox { command, port, .. } => {
            let command = command.join(" ");
            if command.is_empty() {
                format!("port {port}")
            } else {
                format!("{command} · port {port}")
            }
        }
    }
}

pub fn looks_like_credential(key: &str, value: &str) -> bool {
    if value.is_empty() || is_template_reference(value) {
        return false;
    }
    let key = key.to_ascii_lowercase();
    let credential_key = [
        "authorization",
        "password",
        "passwd",
        "secret",
        "token",
        "api-key",
        "api_key",
        "apikey",
    ]
    .iter()
    .any(|pattern| key.contains(pattern))
        || ["_key", "_token", "_secret"]
            .iter()
            .any(|suffix| key.ends_with(suffix));
    credential_key || looks_high_entropy(value)
}

fn is_template_reference(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(relative) = lower[offset..].find("{{") {
        let start = offset + relative + 2;
        let rest = lower[start..].trim_start();
        if ["secrets.", "env.", "vars."]
            .iter()
            .any(|namespace| rest.starts_with(namespace))
        {
            return true;
        }
        offset = start;
    }
    false
}

fn looks_high_entropy(value: &str) -> bool {
    if value.len() < 20 || value.chars().any(char::is_whitespace) {
        return false;
    }
    let classes = [
        value
            .chars()
            .any(|character| character.is_ascii_lowercase()),
        value
            .chars()
            .any(|character| character.is_ascii_uppercase()),
        value.chars().any(|character| character.is_ascii_digit()),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    classes >= 2
}

pub fn secret_name_for_key(key: &str) -> String {
    let mut name = String::new();
    let mut underscore = false;
    for character in key.chars().flat_map(char::to_uppercase) {
        if character.is_ascii_alphanumeric() {
            if underscore && !name.is_empty() {
                name.push('_');
            }
            name.push(character);
            underscore = false;
        } else {
            underscore = true;
        }
    }
    if name.is_empty() {
        "SECRET".to_owned()
    } else {
        name
    }
}

pub fn secret_reference(name: &str) -> String {
    format!("{{{{ secrets.{name} }}}}")
}

pub fn credential_warnings(values: &McpServerFormValues) -> Vec<usize> {
    values
        .active_entries()
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            looks_like_credential(&entry.key, &entry.value).then_some(index)
        })
        .collect()
}

#[derive(Props, Clone, PartialEq)]
pub struct McpServerFormProps {
    pub values: McpServerFormValues,
    pub lock_id: bool,
    pub lock_transport: bool,
    pub is_edit: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub submit_label: String,
    pub pending_label: &'static str,
    pub cancel_path: String,
    pub on_change: EventHandler<McpServerFormValues>,
    pub on_submit: EventHandler<McpServerFormValues>,
    pub on_store_secret: EventHandler<String>,
}

#[component]
pub fn McpServerForm(props: McpServerFormProps) -> Element {
    let values = props.values.clone();
    let valid = is_mcp_form_valid(&values, props.is_edit);
    let entries = values.active_entries().to_vec();
    let warning_indexes = credential_warnings(&values);
    let busy = props.busy;
    let on_change = props.on_change;
    let on_submit = props.on_submit;
    let submit_values = values.clone();
    let id_values = values.clone();
    let display_values = values.clone();
    let description_values = values.clone();
    let transport_values = values.clone();
    let startup_values = values.clone();
    let tool_timeout_values = values.clone();
    let protocol_values = values.clone();
    let command_values = values.clone();
    let url_values = values.clone();
    let port_values = values.clone();
    let entries_values = values.clone();
    let secret_values = values.clone();
    let hint_rows = entries.iter().cloned().enumerate().map(|(index, entry)| {
        let key = entry.key.clone();
        let show_write_only = props.is_edit && entry.value.is_empty() && !key.trim().is_empty();
        let show_warning = warning_indexes.contains(&index);
        let busy = props.busy;
        let store_values = values.clone();
        let on_change = props.on_change;
        let on_store_secret = props.on_store_secret;
        rsx! {
            div { key: "hint-{index}", class: "text-xs",
                if show_write_only {
                    p { role: "alert", class: "text-coral", "Enter a value for this existing write-only setting, or remove the row before saving." }
                }
                if show_warning {
                    p { class: "text-amber",
                        "This looks like a credential. "
                        button {
                            r#type: "button",
                            class: "underline",
                            disabled: busy,
                            onclick: move |_| {
                                let name = secret_name_for_key(&key);
                                let mut next = store_values.clone();
                                let mut next_entries = next.active_entries().to_vec();
                                next_entries[index].value = secret_reference(&name);
                                if next.transport == McpTransportKind::Http { next.headers = next_entries; } else { next.env = next_entries; }
                                on_change.call(next);
                                on_store_secret.call(name);
                            },
                            "Store as secret"
                        }
                    }
                }
            }
        }
    });
    rsx! {
        form {
            class: "flex flex-col gap-4",
            onsubmit: move |event| {
                event.prevent_default();
                if valid && !busy {
                    on_submit.call(submit_values.clone());
                }
            },
            InlineError { message: props.error.clone() }
            Panel { title: "General",
                div { class: "flex flex-col gap-3 px-4 py-4",
                    TextField {
                        label: "MCP server ID",
                        value: values.id.clone(),
                        placeholder: "github",
                        help: "Lowercase identifier (letters, digits, hyphens). Workflows enable this MCP server by id. Cannot be changed after creation.",
                        disabled: props.busy || props.lock_id,
                        on_change: move |value| {
                            let mut next = id_values.clone();
                            next.id = value;
                            on_change.call(next);
                        },
                    }
                    if !props.lock_id && !values.id.trim().is_empty() && !id_is_valid(values.id.trim()) {
                        p { role: "alert", class: "text-xs text-coral", "ID must be lowercase letters, digits, or hyphens and start with a letter or digit." }
                    }
                    TextField {
                        label: "Display name",
                        value: values.display_name.clone(),
                        placeholder: "GitHub MCP",
                        help: "Human-readable name shown in this settings catalog.",
                        disabled: props.busy,
                        on_change: move |value| {
                            let mut next = display_values.clone();
                            next.display_name = value;
                            on_change.call(next);
                        },
                    }
                    TextField {
                        label: "Description",
                        value: values.description.clone(),
                        placeholder: "",
                        help: "Optional note to help operators recognize this server.",
                        disabled: props.busy,
                        on_change: move |value| {
                            let mut next = description_values.clone();
                            next.description = value;
                            on_change.call(next);
                        },
                    }
                    label { class: "text-sm font-medium", "Transport" }
                    if props.lock_transport {
                        span { class: "w-fit rounded-full border border-line px-2 py-0.5 text-xs", "{values.transport.as_str()}" }
                    } else {
                        select {
                            aria_label: "Transport",
                            class: "rounded-md border border-line bg-panel px-2 py-1 text-sm",
                            value: values.transport.as_str(),
                            disabled: props.busy,
                            onchange: move |event| {
                                let mut next = transport_values.clone();
                                next.transport = McpTransportKind::parse(&event.value());
                                on_change.call(next);
                            },
                            for kind in McpTransportKind::ALL {
                                option { key: "{kind.as_str()}", value: "{kind.as_str()}", selected: kind == values.transport, "{kind.as_str()}" }
                            }
                        }
                    }
                    NumberField {
                        label: "Startup timeout",
                        value: values.startup_timeout_secs,
                        disabled: props.busy,
                        on_change: move |value| {
                            let mut next = startup_values.clone();
                            next.startup_timeout_secs = value;
                            on_change.call(next);
                        },
                    }
                    NumberField {
                        label: "Tool timeout",
                        value: values.tool_timeout_secs,
                        disabled: props.busy,
                        on_change: move |value| {
                            let mut next = tool_timeout_values.clone();
                            next.tool_timeout_secs = value;
                            on_change.call(next);
                        },
                    }
                }
            }
            Panel { title: "Transport",
                div { class: "flex flex-col gap-3 px-4 py-4",
                    if values.transport != McpTransportKind::Stdio {
                        label { class: "text-sm font-medium", "Protocol" }
                        select {
                            aria_label: "Protocol",
                            class: "rounded-md border border-line bg-panel px-2 py-1 text-sm",
                            value: protocol_value(values.protocol),
                            disabled: props.busy,
                            onchange: move |event| {
                                let mut next = protocol_values.clone();
                                next.protocol = if event.value() == "sse" { McpProtocol::Sse } else { McpProtocol::StreamableHttp };
                                on_change.call(next);
                            },
                            option { value: "streamable_http", "streamable_http" }
                            option { value: "sse", "sse" }
                        }
                    }
                    if values.transport != McpTransportKind::Http {
                        TextField {
                            label: "Command",
                            value: values.command.clone(),
                            placeholder: command_placeholder(values.transport),
                            help: "Command and arguments used to launch the MCP server.",
                            disabled: props.busy,
                            on_change: move |value| {
                                let mut next = command_values.clone();
                                next.command = value;
                                on_change.call(next);
                            },
                        }
                    }
                    if values.transport == McpTransportKind::Http {
                        TextField {
                            label: "URL",
                            value: values.url.clone(),
                            placeholder: "https://example.com/mcp",
                            help: "Remote MCP endpoint URL.",
                            disabled: props.busy,
                            on_change: move |value| {
                                let mut next = url_values.clone();
                                next.url = value;
                                on_change.call(next);
                            },
                        }
                    }
                    if values.transport == McpTransportKind::Sandbox {
                        label { class: "text-sm font-medium", "Port" }
                        input {
                            r#type: "number",
                            aria_label: "Port",
                            min: "1",
                            max: "65535",
                            class: "rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                            value: "{values.port}",
                            disabled: props.busy,
                            oninput: move |event| {
                                let mut next = port_values.clone();
                                next.port = event.value().parse().unwrap_or(0);
                                on_change.call(next);
                            },
                        }
                    }
                    label { class: "text-sm font-medium", if values.transport == McpTransportKind::Http { "Headers" } else { "Environment variables" } }
                    KeyValueEditor {
                        entries: entries.clone(),
                        add_label: entries_label(values.transport),
                        disabled: props.busy,
                        on_change: move |next_entries| {
                            let mut next = entries_values.clone();
                            if next.transport == McpTransportKind::Http { next.headers = next_entries; } else { next.env = next_entries; }
                            on_change.call(next);
                        },
                    }
                    for row in hint_rows { {row} }
                }
            }
            FormFooter {
                cancel_path: props.cancel_path.clone(),
                submit_label: props.submit_label.clone(),
                pending_label: props.pending_label,
                busy: props.busy,
                can_submit: valid,
            }
        }
    }
}

fn command_placeholder(transport: McpTransportKind) -> &'static str {
    if transport == McpTransportKind::Stdio {
        "npx -y @modelcontextprotocol/server-github"
    } else {
        "python server.py"
    }
}

fn entries_label(transport: McpTransportKind) -> &'static str {
    if transport == McpTransportKind::Http {
        "Add header"
    } else {
        "Add variable"
    }
}

fn protocol_value(protocol: McpProtocol) -> &'static str {
    match protocol {
        McpProtocol::StreamableHttp => "streamable_http",
        McpProtocol::Sse => "sse",
    }
}

#[derive(Props, Clone, PartialEq)]
struct TextFieldProps {
    label: &'static str,
    value: String,
    placeholder: &'static str,
    help: &'static str,
    disabled: bool,
    on_change: EventHandler<String>,
}

#[component]
fn TextField(props: TextFieldProps) -> Element {
    rsx! {
        div { class: "flex flex-col gap-1",
            label { class: "text-sm font-medium", "{props.label}" }
            input {
                aria_label: "{props.label}",
                class: "rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                value: "{props.value}",
                placeholder: "{props.placeholder}",
                disabled: props.disabled,
                oninput: move |event| props.on_change.call(event.value()),
            }
            p { class: "text-xs text-fg-muted", "{props.help}" }
        }
    }
}

#[derive(Props, Clone, PartialEq)]
struct NumberFieldProps {
    label: &'static str,
    value: u64,
    disabled: bool,
    on_change: EventHandler<u64>,
}

#[component]
fn NumberField(props: NumberFieldProps) -> Element {
    rsx! {
        div { class: "flex flex-col gap-1",
            label { class: "text-sm font-medium", "{props.label}" }
            input {
                r#type: "number",
                aria_label: "{props.label}",
                min: "1",
                class: "rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                value: "{props.value}",
                disabled: props.disabled,
                oninput: move |event| props.on_change.call(event.value().parse().unwrap_or(0)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_query_defaults_to_stdio() {
        assert_eq!(McpTransportKind::parse("http"), McpTransportKind::Http);
        assert_eq!(
            McpTransportKind::parse("sandbox"),
            McpTransportKind::Sandbox
        );
        assert_eq!(McpTransportKind::parse("unknown"), McpTransportKind::Stdio);
    }

    #[test]
    fn validation_covers_each_transport_and_write_only_rows() {
        let mut values = McpServerFormValues::new(McpTransportKind::Http);
        assert!(!is_mcp_form_valid(&values, false));
        values.id = "docs".into();
        values.display_name = "Docs".into();
        assert!(!is_mcp_form_valid(&values, false));
        values.url = "https://example.com/mcp".into();
        assert!(is_mcp_form_valid(&values, false));
        values.transport = McpTransportKind::Sandbox;
        values.port = 0;
        assert!(!is_mcp_form_valid(&values, true));
        values.port = 3000;
        values.command = "python server.py".into();
        assert!(is_mcp_form_valid(&values, true));
        values.env = vec![KeyValueEntry {
            key: "TOKEN".into(),
            value: String::new(),
        }];
        assert!(is_mcp_form_valid(&values, false));
        assert!(!is_mcp_form_valid(&values, true));
        values.env[0].value = "replacement".into();
        assert!(is_mcp_form_valid(&values, true));
    }

    #[test]
    fn request_splits_commands_and_omits_default_protocol() {
        let values = McpServerFormValues {
            id: " docs ".into(),
            display_name: " Docs ".into(),
            transport: McpTransportKind::Http,
            url: " https://example.com/mcp ".into(),
            ..McpServerFormValues::new(McpTransportKind::Http)
        };
        let request = values.create_request();
        assert_eq!(request.id, "docs");
        assert_eq!(request.settings.display_name, "Docs");
        match request.settings.transport {
            McpTransportInput::Http { protocol, url, .. } => {
                assert_eq!(protocol, None);
                assert_eq!(url, "https://example.com/mcp");
            }
            other => panic!("unexpected transport {other:?}"),
        }
        assert_eq!(
            command_from_input(" npx  -y\tserver "),
            vec!["npx", "-y", "server"]
        );
    }

    #[test]
    fn command_arguments_with_spaces_survive_a_round_trip() {
        let command = vec![
            "npx".to_owned(),
            "-y".to_owned(),
            "my server".to_owned(),
            "quote\"and\\slash".to_owned(),
            String::new(),
        ];
        let formatted = command_to_input(&command);
        assert_eq!(command_from_input(&formatted), command);
    }

    #[test]
    fn credential_heuristics_match_upstream_rules() {
        assert!(looks_like_credential(
            "Authorization",
            "Bearer **redacted**"
        ));
        assert!(!looks_like_credential("ordinary", "abcDEF1234567890xyz"));
        assert!(!looks_like_credential(
            "ordinary",
            "prefix {{ SeCrEtS.TOKEN }} suffix"
        ));
        assert!(!looks_like_credential(
            "ordinary",
            "prefix {{unknown}} suffix {{ ENV.HOME }} suffix"
        ));
        assert!(!looks_like_credential("ordinary", "{{{{ secrets.TOKEN }}"));
        assert!(looks_like_credential("ApiKey", "short"));
        assert!(looks_like_credential("service_api-key", "short"));
        assert!(!looks_like_credential("TOKEN", ""));
        assert!(!looks_like_credential("TOKEN", "{{ secrets.TOKEN }}"));
        assert!(!looks_like_credential(
            "ordinary",
            "prefix {{ other.value }} abcDEF1234567890xyz"
        ));
        assert!(!looks_like_credential(
            "ordinary",
            "prefix {{ other.value }} ABCDEFGHIJKLMNOPQRST1"
        ));
        assert!(looks_like_credential(
            "ordinary",
            "prefix{{other.value}}ABCDEFGHIJKLMNOPQRST1"
        ));
        assert!(!looks_like_credential(
            "ordinary",
            "prefix {{ secrets.TOKEN }} ABCDEFGHIJKLMNOPQRST1"
        ));
        assert!(!looks_like_credential("ordinary", "short"));
        assert!(!looks_like_credential("ordinary", "abcDEF12345678 9xyz"));
        assert!(!looks_like_credential("ordinary", "abcDEF1234567890xy"));
        assert!(!looks_like_credential("ordinary", "abcdefghijklmnopqrst"));
        assert!(looks_like_credential("ordinary", "ABCDEFGHIJKLMNOPQRST1"));
        assert_eq!(secret_name_for_key("api-key"), "API_KEY");
        assert_eq!(secret_name_for_key("---"), "SECRET");
        assert_eq!(secret_reference("API_KEY"), "{{ secrets.API_KEY }}");
    }

    #[test]
    fn summaries_match_transport_shapes() {
        let stdio = McpServer {
            transport: McpTransportView::Stdio {
                command: vec!["npx".into(), "server".into()],
                env_keys: vec![],
            },
            ..McpServer::default()
        };
        assert_eq!(transport_summary(&stdio), "npx server");
        let sandbox = McpServer {
            transport: McpTransportView::Sandbox {
                protocol: McpProtocol::Sse,
                command: vec![],
                port: 3000,
                env_keys: vec![],
            },
            ..McpServer::default()
        };
        assert_eq!(transport_summary(&sandbox), "port 3000");
    }
}
