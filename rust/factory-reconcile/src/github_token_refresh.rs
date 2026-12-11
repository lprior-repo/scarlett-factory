use factory_github::session_pat_refresh::PatKind;
use serde_json::Value;

pub const MISSING_WORKSPACE: &str =
    "GitHub token refresh requires an active Factory sandbox workspace.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingWorkspace;

impl std::fmt::Display for MissingWorkspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(MISSING_WORKSPACE)
    }
}

impl std::error::Error for MissingWorkspace {}

type Resolver<T> = Box<dyn Fn() -> Option<T> + Send + Sync>;

enum TokenSource<T> {
    Unset,
    Injector(T),
    Resolver(Resolver<T>),
}

pub struct GithubRequestState<T> {
    refresh_target: Option<Value>,
    pat_kind: PatKind,
    token_source: TokenSource<T>,
}

impl<T> Default for GithubRequestState<T> {
    fn default() -> Self {
        Self {
            refresh_target: None,
            pat_kind: PatKind::Default,
            token_source: TokenSource::Unset,
        }
    }
}

impl<T: Clone> GithubRequestState<T> {
    pub fn register_refresh_target(&mut self, target: Option<Value>) {
        self.refresh_target = target;
    }

    pub fn refresh_target(&self) -> Option<&Value> {
        self.refresh_target.as_ref()
    }

    pub fn register_pat_kind(&mut self, kind: Option<&str>) {
        self.pat_kind = kind.map_or(PatKind::Default, PatKind::from_registered);
    }

    pub fn pat_kind(&self) -> PatKind {
        self.pat_kind
    }

    pub fn register_token_injector(&mut self, injector: Option<T>) {
        self.token_source = injector.map_or(TokenSource::Unset, TokenSource::Injector);
    }

    pub fn register_token_injector_resolver<F>(&mut self, resolver: Option<F>)
    where
        F: Fn() -> Option<T> + Send + Sync + 'static,
    {
        self.token_source =
            resolver.map_or(TokenSource::Unset, |f| TokenSource::Resolver(Box::new(f)));
    }

    pub fn require_token_injector(&self) -> Result<Option<T>, MissingWorkspace> {
        match &self.token_source {
            TokenSource::Resolver(resolve) => Ok(resolve()),
            TokenSource::Injector(injector) => Ok(Some(injector.clone())),
            TokenSource::Unset => Err(MissingWorkspace),
        }
    }
}
