//! Factory's own GitHub App identity (`GithubAppIdentity`).

use crate::js::js_trim;

/// Recognizes Factory's own writes. Observed author wins over the configured slug.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GithubAppIdentity {
    configured: Option<String>,
    observed: Option<String>,
}

impl GithubAppIdentity {
    /// Identity from a configured App slug; a blank slug is unknown.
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

    /// Records the author GitHub reported for a write Factory just made.
    pub fn observe_self_author(&mut self, login: Option<&str>) {
        if let Some(trimmed) = login
            .map(|login| js_trim(login).to_lowercase())
            .filter(|t| !t.is_empty())
        {
            self.observed = Some(trimmed);
        }
    }

    /// The login Factory posts as, when known.
    pub fn login(&self) -> Option<&str> {
        self.observed.as_deref().or(self.configured.as_deref())
    }

    /// Whether `login` is Factory; false when the identity is unknown.
    pub fn matches(&self, login: &str) -> bool {
        match self.login() {
            Some(own) if !login.is_empty() => js_trim(login).to_lowercase() == own,
            _ => false,
        }
    }
}

/// Whether `sender` is the `<slug>[bot]` login of Factory's App.
pub fn is_factory_app_sender(sender: Option<&str>, slug: Option<&str>) -> bool {
    match (sender, slug) {
        (Some(sender), Some(slug)) if !sender.is_empty() && !slug.is_empty() => {
            sender.to_lowercase() == format!("{}[bot]", slug.to_lowercase())
        }
        _ => false,
    }
}
