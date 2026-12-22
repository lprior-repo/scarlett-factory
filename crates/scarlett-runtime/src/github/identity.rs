use crate::github::js::js_trim;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GithubAppIdentity {
    configured: Option<String>,
    observed: Option<String>,
}

impl GithubAppIdentity {
    pub fn new(slug: Option<&str>) -> Self {
        let configured = slug
            .map(js_trim)
            .filter(|trimmed| !trimmed.is_empty())
            .map(|trimmed| format!("{}[bot]", trimmed.to_lowercase()));
        Self {
            configured,
            observed: None,
        }
    }

    pub fn observe_self_author(&mut self, login: Option<&str>) {
        if let Some(trimmed) = login
            .map(|login| js_trim(login).to_lowercase())
            .filter(|t| !t.is_empty())
        {
            self.observed = Some(trimmed);
        }
    }

    pub fn login(&self) -> Option<&str> {
        self.observed.as_deref().or(self.configured.as_deref())
    }

    pub fn matches(&self, login: &str) -> bool {
        match self.login() {
            Some(own) if !login.is_empty() => js_trim(login).to_lowercase() == own,
            _ => false,
        }
    }
}

pub fn is_factory_app_sender(sender: Option<&str>, slug: Option<&str>) -> bool {
    match (sender, slug) {
        (Some(sender), Some(slug)) if !sender.is_empty() && !slug.is_empty() => {
            sender.to_lowercase() == format!("{}[bot]", slug.to_lowercase())
        }
        _ => false,
    }
}
