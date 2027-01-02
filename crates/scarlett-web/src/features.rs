use dioxus::prelude::*;

use crate::{
    api::{self, ApiError, Features},
    ui::{Wording, resource_view},
};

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

fn should_offer_retry(snapshot: &Option<Result<Features, ApiError>>) -> bool {
    matches!(snapshot, Some(Err(_)))
}

#[component]
pub(crate) fn LoadFailure() -> Element {
    let flags = use_flags();
    if !should_offer_retry(&flags.read()) {
        return rsx! {};
    }
    resource_view(
        flags,
        Wording {
            loading: "Loading Factory features…",
            failure: "Could not load Factory features",
        },
        |_| rsx! {},
    )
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
    use super::{Availability, Feature, availability, should_offer_retry};
    use crate::api::Features;

    fn flags(
        json: &str,
    ) -> Result<Option<Result<Features, crate::api::ApiError>>, serde_json::Error> {
        Ok(Some(Ok(serde_json::from_str(json)?)))
    }

    #[test]
    fn a_feature_is_on_only_when_the_server_says_true() -> Result<(), serde_json::Error> {
        assert!(matches!(
            availability(
                &flags(r#"{"knowledge":true,"mcp":false}"#)?,
                Feature::Knowledge
            ),
            Availability::Enabled
        ));
        assert!(matches!(
            availability(
                &flags(r#"{"knowledge":false,"mcp":true}"#)?,
                Feature::Knowledge
            ),
            Availability::Disabled
        ));
        assert!(matches!(
            availability(&flags(r#"{"mcp":true}"#)?, Feature::Knowledge),
            Availability::Disabled
        ));
        assert!(matches!(
            availability(&None, Feature::Knowledge),
            Availability::Loading
        ));
        let failed = Some(Err(crate::api::ApiError::Http {
            status: 503,
            message: None,
        }));
        assert!(matches!(
            availability(&failed, Feature::Knowledge),
            Availability::Failed(_)
        ));
        Ok(())
    }

    #[test]
    fn retry_notice_is_offered_only_after_a_failed_load() -> Result<(), serde_json::Error> {
        assert!(!should_offer_retry(&None));
        assert!(!should_offer_retry(&flags(r#"{"knowledge":true}"#)?));
        assert!(should_offer_retry(&Some(Err(crate::api::ApiError::Http {
            status: 503,
            message: None,
        }))));
        Ok(())
    }

    #[test]
    fn failed_features_hide_gated_entries_until_a_retry_succeeds() -> Result<(), serde_json::Error>
    {
        let failed = Some(Err(crate::api::ApiError::Http {
            status: 503,
            message: None,
        }));
        assert!(matches!(
            availability(&failed, Feature::Knowledge),
            Availability::Failed(_)
        ));
        assert!(!crate::nav::Gate::Feature(Feature::Knowledge).allows(false, &failed));
        assert!(!crate::nav::Gate::Feature(Feature::Knowledge).allows(true, &failed));
        assert!(
            !crate::nav::palette_entries(true, &failed)
                .any(|entry| entry.label == "Go to Knowledge")
        );

        let retried = flags(r#"{"knowledge":true}"#)?;
        assert!(matches!(
            availability(&retried, Feature::Knowledge),
            Availability::Enabled
        ));
        assert!(crate::nav::Gate::Feature(Feature::Knowledge).allows(true, &retried));
        assert!(
            crate::nav::palette_entries(true, &retried)
                .any(|entry| entry.label == "Go to Knowledge")
        );
        Ok(())
    }
}
