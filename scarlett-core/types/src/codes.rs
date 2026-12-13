//! Closed code enums (SPEC-002). Wire codes come from derives only.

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
    /// A pipeline station, in pipeline order.
    Station { Plan, Contract, Implement, Gate, Review, Merge, Outcome }
}

code_enum! {
    /// The kind of work a bead is.
    FlowItem { Feature, Defect, Risk, Debt, Improvement }
}

code_enum! {
    /// How the work was planned.
    PlanType { Planned, Unplanned, Canceled, Aged }
}

code_enum! {
    /// Model tier, cheapest first.
    Tier { Cheap, Mid, Smart }
}

code_enum! {
    /// Product domain.
    Domain { Incubation, Transformation, Core, Platform }
}

code_enum! {
    /// Why a station attempt failed.
    FailureClass {
        ContractAmbiguous, ContractWrong, ModelCapability, MissingContext, FlakyTest,
        EnvFailure, MergeConflict, WrongRoute, ReviewDisagreement, HypothesisRefuted,
    }
}

code_enum! {
    /// How strongly a change is verified, weakest first.
    EvidenceLevel { Tested, PropertyTested, Fuzzed, ModelChecked, Proven }
}

code_enum! {
    /// Which way a key result should move.
    Direction { Up, Down }
}

impl Station {
    /// True for stations run by machines, not by a model or a person.
    pub fn is_machine(self) -> bool {
        matches!(self, Station::Gate | Station::Merge | Station::Outcome)
    }
}
