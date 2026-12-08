//! Error reported by a Factory storage port, with the original class name and message.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError {
    pub name: String,
    pub message: String,
}

impl StoreError {
    pub fn named(name: &str, message: impl Into<String>) -> Self {
        Self {
            name: name.to_owned(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

impl std::error::Error for StoreError {}
