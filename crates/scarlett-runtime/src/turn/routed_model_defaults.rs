
use crate::turn::FactoryError;
use crate::turn::model_packs::{
    DEFAULT_THINKING_LEVEL, ModelPackSet, };

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedModelDefaults {
    pub thinking_level: String,
    pub model_pack_set: ModelPackSet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedWarning {
    pub message: &'static str,
    pub error: FactoryError,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedRead {
    pub defaults: RoutedModelDefaults,
    pub warnings: Vec<RoutedWarning>,
}

pub fn unrouted_defaults() -> RoutedModelDefaults {
    RoutedModelDefaults {
        thinking_level: DEFAULT_THINKING_LEVEL.to_owned(),
        model_pack_set: ModelPackSet::empty(),
    }
}
