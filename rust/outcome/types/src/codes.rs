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
    FlowItem { Feature, Defect, Risk, Debt, Improvement }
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
