use dioxus::prelude::*;

use crate::api::{self, ApiError, Features};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Feature {
    Knowledge,
}

impl Feature {
    const fn key(self) -> &'static str {
        match self {
            Self::Knowledge => "knowledge",
        }
    }
}

pub(crate) type Flags = Resource<Result<Features, ApiError>>;

pub(crate) enum Availability<'a> {
    Loading,
    Enabled,
    Disabled,
    Failed(&'a ApiError),
}

pub(crate) fn provide() {
    let flags: Flags = use_resource(api::features);
    use_context_provider(|| flags);
}

pub(crate) fn use_flags() -> Flags {
    use_context()
}

pub(crate) fn availability(
    flags: &Option<Result<Features, ApiError>>,
    feature: Feature,
) -> Availability<'_> {
    match flags {
        None => Availability::Loading,
        Some(Err(error)) => Availability::Failed(error),
        Some(Ok(features)) if features.enabled(feature.key()) => Availability::Enabled,
        Some(Ok(_)) => Availability::Disabled,
    }
}

#[cfg(test)]
mod tests {
    use super::{Availability, Feature, availability};
    use crate::api::Features;

    fn flags(json: &str) -> Option<Result<Features, crate::api::ApiError>> {
        Some(Ok(serde_json::from_str(json).expect("features json")))
    }

    #[test]
    fn a_feature_is_on_only_when_the_server_says_true() {
        assert!(matches!(
            availability(
                &flags(r#"{"knowledge":true,"mcp":false}"#),
                Feature::Knowledge
            ),
            Availability::Enabled
        ));
        assert!(matches!(
            availability(
                &flags(r#"{"knowledge":false,"mcp":true}"#),
                Feature::Knowledge
            ),
            Availability::Disabled
        ));
        assert!(matches!(
            availability(&flags(r#"{"mcp":true}"#), Feature::Knowledge),
            Availability::Disabled
        ));
        assert!(matches!(
            availability(&None, Feature::Knowledge),
            Availability::Loading
        ));
    }
}
