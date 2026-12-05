use super::wire::{AuthScheme, Connection, HeaderInfo, HeaderInput, Provider};

pub(super) const MAX_HEADERS: usize = 20;

#[derive(Clone)]
pub(super) struct Draft {
    pub name: String,
    pub url: String,
    pub api_key: String,
    pub auth_scheme: AuthScheme,
    pub headers: Vec<HeaderDraft>,
    pub models: String,
    next_header_id: usize,
}

impl Draft {
    pub(super) fn new(provider: Option<&Provider>) -> Self {
        let headers = provider.map_or_else(Vec::new, |provider| {
            provider
                .headers
                .iter()
                .enumerate()
                .map(HeaderDraft::saved)
                .collect()
        });
        Self {
            name: provider.map_or_else(String::new, |provider| provider.name.clone()),
            url: provider.map_or_else(String::new, |provider| provider.url.clone()),
            api_key: String::new(),
            auth_scheme: provider.map_or(AuthScheme::Bearer, |provider| provider.auth_scheme),
            models: provider.map_or_else(String::new, |provider| provider.models.join("\n")),
            next_header_id: headers.len(),
            headers,
        }
    }

    pub(super) fn add_header(&mut self) {
        if self.headers.len() < MAX_HEADERS {
            let id = self.next_header_id;
            self.next_header_id = id.saturating_add(1);
            self.headers.push(HeaderDraft::new(id));
        }
    }

    pub(super) fn connection_problem(&self) -> Option<String> {
        if self.url.trim().is_empty() {
            return Some("Enter the base URL first.".to_owned());
        }
        self.headers
            .iter()
            .enumerate()
            .find_map(|(index, header)| header.problem(index + 1))
    }

    pub(super) fn connection(&self) -> Connection<'_> {
        let key = self.api_key.trim();
        Connection {
            url: self.url.trim(),
            api_key: (!key.is_empty()).then_some(key),
            auth_scheme: self.auth_scheme,
            headers: self
                .headers
                .iter()
                .filter(|header| !header.blank())
                .map(HeaderDraft::input)
                .collect(),
        }
    }

    pub(super) fn model_ids(&self) -> impl Iterator<Item = &str> {
        self.models
            .lines()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }

    pub(super) fn test_model(&self, chosen: Option<&str>) -> Option<&str> {
        chosen
            .and_then(|chosen| self.model_ids().find(|id| *id == chosen))
            .or_else(|| self.model_ids().next())
    }

    pub(super) fn add_model(&mut self, model: &str) {
        if self.model_ids().any(|id| id == model) {
            return;
        }
        if !self.models.is_empty() && !self.models.ends_with('\n') {
            self.models.push('\n');
        }
        self.models.push_str(model);
    }
}

#[derive(Clone)]
pub(super) struct HeaderDraft {
    pub id: usize,
    pub name: String,
    pub value: String,
    pub secret: bool,
    saved_secret_name: Option<String>,
}

impl HeaderDraft {
    fn new(id: usize) -> Self {
        Self {
            id,
            name: String::new(),
            value: String::new(),
            secret: true,
            saved_secret_name: None,
        }
    }

    fn saved((id, header): (usize, &HeaderInfo)) -> Self {
        Self {
            id,
            name: header.name.clone(),
            value: if header.secret {
                String::new()
            } else {
                header
                    .value
                    .as_deref()
                    .map_or_else(String::new, str::to_owned)
            },
            secret: header.secret,
            saved_secret_name: header.secret.then(|| header.name.clone()),
        }
    }

    fn names_saved_secret(&self) -> bool {
        self.saved_secret_name
            .as_ref()
            .is_some_and(|saved| saved.eq_ignore_ascii_case(self.name.trim()))
    }

    pub(super) fn keeps_secret(&self) -> bool {
        self.secret && self.names_saved_secret()
    }

    fn blank(&self) -> bool {
        self.name.trim().is_empty() && self.value.trim().is_empty()
    }

    fn problem(&self, index: usize) -> Option<String> {
        if self.blank() {
            return None;
        }
        let name = self.name.trim();
        if name.is_empty() {
            return Some(format!("Enter a name for header {index}."));
        }
        if !self.value.trim().is_empty() || self.keeps_secret() {
            return None;
        }
        Some(if self.names_saved_secret() {
            format!("Enter a value for {name} to make it plain.")
        } else {
            format!("Enter a value for {name}.")
        })
    }

    fn input(&self) -> HeaderInput<'_> {
        let value = self.value.trim();
        HeaderInput {
            name: self.name.trim(),
            value: (!value.is_empty()).then_some(value),
            secret: self.secret,
        }
    }
}
