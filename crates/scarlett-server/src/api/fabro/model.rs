use std::collections::HashSet;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOffering {
    pub provider: String,
    pub model: String,
    pub aliases: Vec<String>,
    pub api_model: Option<String>,
    pub priority: i32,
    pub default: bool,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ModelCatalog {
    pub offerings: Vec<ModelOffering>,
    pub provider_aliases: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedModel {
    pub provider: String,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSelectionError(pub String);

impl fmt::Display for ModelSelectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ModelSelectionError {}

impl ModelCatalog {
    pub fn provider(&self, selector: &str) -> Option<&str> {
        let canonical = self
            .provider_aliases
            .iter()
            .find(|(alias, _)| alias == selector)
            .map(|(_, id)| id.as_str())
            .unwrap_or(selector);
        self.offerings
            .iter()
            .find(|offering| offering.provider == canonical && offering.enabled)
            .map(|offering| offering.provider.as_str())
    }

    pub fn is_model_selector(&self, selector: &str) -> bool {
        self.offerings.iter().any(|offering| {
            offering.enabled
                && (offering.model == selector
                    || offering.aliases.iter().any(|alias| alias == selector))
        })
    }

    pub fn resolve(
        &self,
        requested: Option<&str>,
        explicit_provider: Option<&str>,
        eligible: &HashSet<String>,
    ) -> Result<SelectedModel, ModelSelectionError> {
        let explicit = explicit_provider
            .map(|provider| {
                self.provider(provider).map(str::to_owned).ok_or_else(|| {
                    ModelSelectionError(format!("unknown model provider '{provider}'"))
                })
            })
            .transpose()?;
        if let Some(explicit) = &explicit
            && !eligible.contains(explicit)
        {
            return Err(ModelSelectionError(format!(
                "model provider '{explicit}' is unavailable"
            )));
        }
        let Some(requested) = requested else {
            return self.default_model(explicit.as_deref(), eligible);
        };
        let requested = requested.trim();
        if requested.is_empty() {
            return Err(ModelSelectionError(
                "Session model must not be empty.".to_owned(),
            ));
        }
        if let Some(provider) = explicit
            .as_deref()
            .filter(|provider| eligible.contains(*provider))
            && let Ok(offering) = self.find_on_provider(provider, requested)
        {
            return Ok(SelectedModel {
                provider: provider.to_owned(),
                model: offering.model.clone(),
            });
        }
        let parsed = parse_reference(requested, self)?;
        let (qualified, selector) = match parsed {
            Reference::Qualified(provider, selector) => {
                let provider = self.provider(&provider).map(str::to_owned).ok_or_else(|| {
                    ModelSelectionError(format!("unknown model provider '{provider}'"))
                })?;
                if explicit.is_none()
                    && !eligible.contains(&provider)
                    && let Some(found) = self.find_api_model(requested, eligible)
                {
                    return Ok(found);
                }
                if let Some(explicit) = &explicit
                    && explicit != &provider
                {
                    return Err(ModelSelectionError(format!(
                        "Session provider pin '{explicit}' conflicts with model reference provider '{provider}'."
                    )));
                }
                (Some(provider), selector)
            }
            Reference::Bare(selector) => {
                if explicit.is_none() && self.provider(&selector).is_some() {
                    let detail = if self.is_model_selector(&selector) {
                        format!(
                            "Session model reference '{selector}' is ambiguous between a provider and a model selector; supply `provider` or use `provider:model`."
                        )
                    } else {
                        format!(
                            "Session model reference '{selector}' names a provider; include a model ID."
                        )
                    };
                    return Err(ModelSelectionError(detail));
                }
                (None, selector)
            }
        };
        let provider = qualified.as_deref().or(explicit.as_deref());
        self.select(&selector, provider, eligible)
    }

    fn default_model(
        &self,
        provider: Option<&str>,
        eligible: &HashSet<String>,
    ) -> Result<SelectedModel, ModelSelectionError> {
        self.offerings
            .iter()
            .filter(|offering| {
                offering.enabled
                    && offering.default
                    && eligible.contains(&offering.provider)
                    && provider.is_none_or(|selected| selected == offering.provider)
            })
            .min_by_key(|offering| offering.priority)
            .map(|offering| SelectedModel {
                provider: offering.provider.clone(),
                model: offering.model.clone(),
            })
            .ok_or_else(|| {
                ModelSelectionError(
                    "no default model is available on an eligible provider".to_owned(),
                )
            })
    }

    fn select(
        &self,
        selector: &str,
        provider: Option<&str>,
        eligible: &HashSet<String>,
    ) -> Result<SelectedModel, ModelSelectionError> {
        if let Some(provider) = provider {
            if !eligible.contains(provider) {
                return Err(ModelSelectionError(format!(
                    "model provider '{provider}' is unavailable"
                )));
            }
            return self
                .find_on_provider(provider, selector)
                .map(|offering| SelectedModel {
                    provider: provider.to_owned(),
                    model: offering.model.clone(),
                })
                .or_else(|_| {
                    Ok(SelectedModel {
                        provider: provider.to_owned(),
                        model: selector.to_owned(),
                    })
                });
        }
        let mut matches = self
            .offerings
            .iter()
            .filter(|offering| {
                offering.enabled
                    && eligible.contains(&offering.provider)
                    && (offering.model == selector
                        || offering.aliases.iter().any(|alias| alias == selector)
                        || offering.api_model.as_deref() == Some(selector))
            })
            .collect::<Vec<_>>();
        matches.sort_by_key(|offering| (offering.priority, offering.model != selector));
        if let Some(offering) = matches.first() {
            return Ok(SelectedModel {
                provider: offering.provider.clone(),
                model: offering.model.clone(),
            });
        }
        Err(ModelSelectionError(format!(
            "unknown model selector '{selector}'"
        )))
    }

    fn find_on_provider(
        &self,
        provider: &str,
        selector: &str,
    ) -> Result<&ModelOffering, ModelSelectionError> {
        self.offerings
            .iter()
            .find(|offering| {
                offering.enabled
                    && offering.provider == provider
                    && (offering.model == selector
                        || offering.aliases.iter().any(|alias| alias == selector)
                        || offering.api_model.as_deref() == Some(selector))
            })
            .ok_or_else(|| {
                ModelSelectionError(format!(
                    "model selector '{selector}' is unknown on provider '{provider}'"
                ))
            })
    }

    fn find_api_model(&self, selector: &str, eligible: &HashSet<String>) -> Option<SelectedModel> {
        let mut matches = self
            .offerings
            .iter()
            .filter(|offering| {
                offering.enabled
                    && eligible.contains(&offering.provider)
                    && offering.api_model.as_deref() == Some(selector)
            })
            .collect::<Vec<_>>();
        matches.sort_by_key(|offering| offering.priority);
        matches.first().map(|offering| SelectedModel {
            provider: offering.provider.clone(),
            model: offering.model.clone(),
        })
    }
}

enum Reference {
    Bare(String),
    Qualified(String, String),
}

fn parse_reference(value: &str, catalog: &ModelCatalog) -> Result<Reference, ModelSelectionError> {
    let slash = value.find('/');
    let colon = value.find(':');
    match (slash, colon) {
        (Some(slash), colon) if colon.is_none_or(|colon| slash < colon) => {
            let provider = &value[..slash];
            let selector = &value[slash + 1..];
            if provider.is_empty() || selector.is_empty() {
                return Err(ModelSelectionError(format!(
                    "model reference {value:?}: provider and selector sides must both be non-empty"
                )));
            }
            if selector.contains('/') {
                return Err(ModelSelectionError(format!(
                    "model reference {value:?}: qualify it as \"provider:selector\" when the selector contains \"/\""
                )));
            }
            Ok(Reference::Qualified(
                provider.to_owned(),
                selector.to_owned(),
            ))
        }
        (_, Some(colon)) => {
            let provider = &value[..colon];
            let selector = &value[colon + 1..];
            if catalog.provider(provider).is_some() {
                if selector.is_empty() {
                    return Err(ModelSelectionError(format!(
                        "model reference {value:?}: provider and selector sides must both be non-empty"
                    )));
                }
                Ok(Reference::Qualified(
                    provider.to_owned(),
                    selector.to_owned(),
                ))
            } else {
                Ok(Reference::Bare(value.to_owned()))
            }
        }
        _ => Ok(Reference::Bare(value.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> ModelCatalog {
        ModelCatalog {
            offerings: vec![
                ModelOffering {
                    provider: "openai".into(),
                    model: "gpt-5.4".into(),
                    aliases: vec!["gpt54".into()],
                    api_model: None,
                    priority: 1,
                    default: true,
                    enabled: true,
                },
                ModelOffering {
                    provider: "other".into(),
                    model: "gpt-5.4".into(),
                    aliases: vec!["gpt54".into()],
                    api_model: None,
                    priority: 2,
                    default: true,
                    enabled: true,
                },
            ],
            provider_aliases: vec![],
        }
    }

    #[test]
    fn selection_canonicalizes_aliases_and_qualified_models() {
        let eligible = HashSet::from(["openai".to_owned(), "other".to_owned()]);
        assert_eq!(
            catalog()
                .resolve(Some("openai/gpt54"), None, &eligible)
                .ok(),
            Some(SelectedModel {
                provider: "openai".into(),
                model: "gpt-5.4".into()
            })
        );
        assert_eq!(
            catalog()
                .resolve(None, None, &eligible)
                .ok()
                .map(|selected| selected.model),
            Some("gpt-5.4".into())
        );
        assert_eq!(
            catalog()
                .resolve(Some("openai/not-a-real-model"), None, &eligible)
                .ok(),
            Some(SelectedModel {
                provider: "openai".into(),
                model: "not-a-real-model".into()
            })
        );
        assert!(
            catalog()
                .resolve(Some("not-a-real-model"), None, &eligible)
                .is_err()
        );
    }

    #[test]
    fn selection_rejects_provider_only_and_conflicting_pins() {
        let eligible = HashSet::from(["openai".to_owned()]);
        assert!(catalog().resolve(Some("openai"), None, &eligible).is_err());
        assert!(
            catalog()
                .resolve(Some("other:gpt-5.4"), Some("openai"), &eligible)
                .is_err()
        );
        assert!(catalog().resolve(Some("   "), None, &eligible).is_err());
    }
}
