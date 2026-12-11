#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyError {
    Conflict,
    Failed(String),
}
