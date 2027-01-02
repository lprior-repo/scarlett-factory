use std::rc::Rc;

use super::super::client::ApiError;

#[derive(Clone)]
pub struct SourceLoader {
    callback:
        Rc<dyn Fn() -> futures::future::LocalBoxFuture<'static, Result<Option<String>, ApiError>>>,
}

impl std::fmt::Debug for SourceLoader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SourceLoader")
    }
}

impl PartialEq for SourceLoader {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.callback, &other.callback)
    }
}

impl Eq for SourceLoader {}

impl SourceLoader {
    pub fn new<F, Fut>(loader: F) -> Self
    where
        F: Fn() -> Fut + 'static,
        Fut: std::future::Future<Output = Result<Option<String>, ApiError>> + 'static,
    {
        Self {
            callback: Rc::new(move || Box::pin(loader())),
        }
    }

    pub async fn load(&self) -> Result<Option<String>, ApiError> {
        (self.callback)().await
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceState {
    Loading,
    Ready(String),
    Empty,
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    NativeYaml,
}

impl SourceKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::NativeYaml => "Native YAML",
        }
    }

    pub fn filename(self) -> &'static str {
        match self {
            Self::NativeYaml => "workflow.yaml",
        }
    }
}

pub fn classify(body: Result<Option<String>, ApiError>) -> SourceState {
    match body {
        Err(error) => SourceState::Error(error.message),
        Ok(None) => SourceState::Empty,
        Ok(Some(body)) if body.trim().is_empty() => SourceState::Empty,
        Ok(Some(body)) => SourceState::Ready(body),
    }
}

pub fn error_copy(status: Option<u16>) -> (&'static str, String) {
    let description = match status {
        Some(401 | 403) => "You don't have access to this run's source.".to_owned(),
        Some(status) => format!("Factory returned HTTP {status}."),
        None => "The native YAML source loader is not configured.".to_owned(),
    };
    ("Couldn't load graph source", description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_is_native_yaml_and_never_loads_dot() {
        assert_eq!(SourceKind::NativeYaml.label(), "Native YAML");
        assert_eq!(SourceKind::NativeYaml.filename(), "workflow.yaml");
        assert_eq!(classify(Ok(None)), SourceState::Empty);
        assert_eq!(classify(Ok(Some("  \n".into()))), SourceState::Empty);
        assert_eq!(
            classify(Ok(Some("workflow: true\n".into()))),
            SourceState::Ready("workflow: true\n".into())
        );
        assert_eq!(
            error_copy(Some(403)).1,
            "You don't have access to this run's source."
        );
        assert!(error_copy(None).1.contains("not configured"));
    }
}
