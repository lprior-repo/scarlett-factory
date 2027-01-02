use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

macro_rules! code_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash,
            Serialize, Deserialize, JsonSchema,
            Display, EnumString, IntoStaticStr, VariantArray,
        )]
        #[serde(rename_all = "snake_case")]
        #[strum(serialize_all = "snake_case")]
        pub enum $name {
            $($variant),+
        }
    };
}

code_enum! {
    Station { Plan, Contract, Implement, Gate, Review, Merge, Outcome }
}

code_enum! {
    FlowItem { Feature, Defect, Risk, Debt, Improvement, Triage }
}

code_enum! {
    PlanType { Planned, Unplanned, Canceled, Aged }
}

code_enum! {
    Tier { Cheap, Mid, Smart }
}

code_enum! {
    Domain { Incubation, Transformation, Core, Platform }
}

code_enum! {
    FailureClass {
        ContractAmbiguous, ContractWrong, ModelCapability, MissingContext, FlakyTest,
        EnvFailure, MergeConflict, WrongRoute, ReviewDisagreement, HypothesisRefuted,
    }
}

code_enum! {
    EvidenceLevel { Tested, PropertyTested, Fuzzed, ModelChecked, Proven }
}

code_enum! {
    Direction { Up, Down }
}

impl Station {
    pub fn is_machine(self) -> bool {
        matches!(self, Station::Gate | Station::Merge | Station::Outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_is_machine_flags_only_gate_merge_outcome() {
        assert!(Station::Gate.is_machine());
        assert!(Station::Merge.is_machine());
        assert!(Station::Outcome.is_machine());
        assert!(!Station::Plan.is_machine());
        assert!(!Station::Contract.is_machine());
        assert!(!Station::Implement.is_machine());
        assert!(!Station::Review.is_machine());
    }

    #[test]
    fn snake_case_serialization_round_trip() {
        assert_eq!(
            FailureClass::ContractAmbiguous.to_string(),
            "contract_ambiguous"
        );
        assert_eq!(EvidenceLevel::ModelChecked.to_string(), "model_checked");
        let json = serde_json::to_string(&FailureClass::MergeConflict).unwrap();
        assert_eq!(json, "\"merge_conflict\"");
        let back: FailureClass = serde_json::from_str(&json).unwrap();
        assert_eq!(back, FailureClass::MergeConflict);
    }

    #[test]
    fn every_enum_round_trips_through_display_and_serde() {
        fn round_trip<T>(values: &[T])
        where
            T: Copy
                + std::fmt::Display
                + serde::Serialize
                + serde::de::DeserializeOwned
                + Eq
                + std::fmt::Debug,
        {
            for value in values {
                let text = value.to_string();
                let json = serde_json::to_string(value).unwrap();
                assert_eq!(serde_json::from_str::<T>(&json).unwrap(), *value);
                assert!(!text.is_empty());
            }
        }
        round_trip(Station::VARIANTS);
        round_trip(FlowItem::VARIANTS);
        round_trip(PlanType::VARIANTS);
        round_trip(Tier::VARIANTS);
        round_trip(Domain::VARIANTS);
        round_trip(FailureClass::VARIANTS);
        round_trip(EvidenceLevel::VARIANTS);
        round_trip(Direction::VARIANTS);
    }

    #[test]
    fn unknown_value_is_rejected() {
        assert!(serde_json::from_str::<Station>("\"nonexistent\"").is_err());
    }
}
