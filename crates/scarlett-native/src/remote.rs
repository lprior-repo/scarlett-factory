use crate::model::{DailyCost, FlowRun, Goal, Project};

#[derive(Clone, Debug, PartialEq)]
pub enum RemoteData<T> {
    Idle,
    Loading { previous: Option<T> },
    Ready(T),
    Error { previous: Option<T>, message: String },
}

impl<T> Default for RemoteData<T> {
    fn default() -> Self {
        Self::Idle
    }
}

impl<T> RemoteData<T> {
    pub fn begin_loading(&mut self) {
        *self = Self::Loading {
            previous: self.value().cloned(),
        };
    }

    pub fn loaded(&mut self, value: T) {
        *self = Self::Ready(value);
    }

    pub fn failed(&mut self, message: String) {
        *self = Self::Error {
            previous: self.value().cloned(),
            message,
        };
    }

    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Idle => None,
            Self::Loading { previous } | Self::Error { previous, .. } => previous.as_ref(),
            Self::Ready(value) => Some(value),
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Error { message, .. } => Some(message),
            _ => None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }
}

#[derive(Default)]
pub struct ReadState {
    pub projects: RemoteData<Vec<Project>>,
    pub goals: RemoteData<Vec<Goal>>,
    pub daily: RemoteData<DailyCost>,
    pub runs: RemoteData<Vec<FlowRun>>,
    pub run_detail: RemoteData<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_refresh_keeps_last_good_value() {
        let mut remote = RemoteData::Ready(vec![1]);
        remote.begin_loading();
        assert!(remote.is_loading());
        remote.failed("offline".into());
        assert_eq!(remote.value(), Some(&vec![1]));
        assert_eq!(remote.error(), Some("offline"));
    }

    #[test]
    fn empty_success_is_not_an_error() {
        let mut remote = RemoteData::default();
        remote.begin_loading();
        remote.loaded(Vec::<Project>::new());
        assert!(remote.value().unwrap().is_empty());
        assert!(remote.error().is_none());
    }
}
