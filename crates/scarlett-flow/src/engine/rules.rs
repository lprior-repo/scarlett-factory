use super::protocol::{ErrorKind, Event};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RulesVersion(pub u32);

impl RulesVersion {
    pub const ORIGINAL: Self = Self(1);
    pub const NULL_INPUT: Self = Self(2);
    pub const EXACT_SORT: Self = Self(3);
    pub const FIRST_CONDITION: Self = Self(4);
    pub const EMPTY_FAN: Self = Self(5);
    pub const NEWEST: Self = Self::EMPTY_FAN;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rules(RulesVersion);

impl Rules {
    pub const ORIGINAL: Self = Self(RulesVersion::ORIGINAL);

    pub const fn original() -> Self {
        Self::ORIGINAL
    }

    pub fn from_version(version: RulesVersion) -> Result<Self, ErrorKind> {
        if version >= RulesVersion::ORIGINAL && version <= RulesVersion::NEWEST {
            Ok(Self(version))
        } else {
            Err(ErrorKind::UnsupportedRules)
        }
    }

    pub const fn newest() -> Self {
        Self(RulesVersion::NEWEST)
    }

    pub const fn version(self) -> RulesVersion {
        self.0
    }

    pub const fn at_least(self, version: RulesVersion) -> bool {
        self.0.0 >= version.0
    }
}

impl Rules {
    pub const fn keeps_first_condition(self) -> bool {
        self.at_least(RulesVersion::FIRST_CONDITION)
    }

    pub const fn sorts_exactly(self) -> bool {
        self.at_least(RulesVersion::EXACT_SORT)
    }

    pub const fn keeps_null_input(self) -> bool {
        self.at_least(RulesVersion::NULL_INPUT)
    }
}

pub(super) fn of(event: &Event) -> Result<Rules, ErrorKind> {
    match event {
        Event::StartedUnder { rules, .. } => Rules::from_version(*rules),
        _ => Ok(Rules::ORIGINAL),
    }
}
