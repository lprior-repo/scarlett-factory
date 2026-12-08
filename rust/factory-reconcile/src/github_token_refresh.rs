//! `integrations/github/token-refresh.js`: the request-scoped GitHub token state a sandbox refresh
//! reads. A request carries the refresh target, the PAT kind the sandbox was provisioned with, and
//! exactly one token source: an injector or a resolver. Registering one clears the other, so a
//! single slot models both keys.
//!
//! The token type `T` is opaque; the JS injector is a callable the caller invokes. Storage is the
//! request context, which here is a plain value owned by the caller.

use serde_json::Value;

/// The refresh error the JS throws when no sandbox workspace registered a token source.
pub const MISSING_WORKSPACE: &str =
    "GitHub token refresh requires an active Factory sandbox workspace.";

/// Raised by [`GithubRequestState::require_token_injector`] when no token source is registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingWorkspace;

impl std::fmt::Display for MissingWorkspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(MISSING_WORKSPACE)
    }
}

impl std::error::Error for MissingWorkspace {}

/// Which PAT the sandbox was provisioned with. Unknown or absent kinds read as `Default`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PatKind {
    #[default]
    Default,
    Reviewer,
}

impl PatKind {
    /// The JS compares against the literal `"reviewer"`; every other value reads as `default`.
    pub fn from_registered(kind: &str) -> Self {
        if kind == "reviewer" {
            Self::Reviewer
        } else {
            Self::Default
        }
    }
}

type Resolver<T> = Box<dyn Fn() -> Option<T> + Send + Sync>;

/// The single token source: `Unset`, a direct injector, or a resolver called on each require.
enum TokenSource<T> {
    Unset,
    Injector(T),
    Resolver(Resolver<T>),
}

/// The GitHub token state of one request context.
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
    /// `registerGithubRefreshTarget`: the authorized target, or `None` to clear it.
    pub fn register_refresh_target(&mut self, target: Option<Value>) {
        self.refresh_target = target;
    }

    /// `getGithubRefreshTarget`.
    pub fn refresh_target(&self) -> Option<&Value> {
        self.refresh_target.as_ref()
    }

    /// `registerGithubPatKind`: `None` leaves the kind unset, which reads as `default`.
    pub fn register_pat_kind(&mut self, kind: Option<&str>) {
        self.pat_kind = kind.map_or(PatKind::Default, PatKind::from_registered);
    }

    /// `getRegisteredGithubPatKind`.
    pub fn pat_kind(&self) -> PatKind {
        self.pat_kind
    }

    /// `registerGithubTokenInjector`: a direct injector, replacing any resolver. `None` clears both.
    pub fn register_token_injector(&mut self, injector: Option<T>) {
        self.token_source = injector.map_or(TokenSource::Unset, TokenSource::Injector);
    }

    /// `registerGithubTokenInjectorResolver`: a resolver, replacing any injector. `None` clears both.
    pub fn register_token_injector_resolver<F>(&mut self, resolver: Option<F>)
    where
        F: Fn() -> Option<T> + Send + Sync + 'static,
    {
        self.token_source =
            resolver.map_or(TokenSource::Unset, |f| TokenSource::Resolver(Box::new(f)));
    }

    /// `requireGithubTokenInjector`: a resolver is called and its result returned as-is (it may be
    /// `None`, as the JS returns `undefined`); otherwise the injector is returned, or the workspace
    /// error when nothing is registered.
    pub fn require_token_injector(&self) -> Result<Option<T>, MissingWorkspace> {
        match &self.token_source {
            TokenSource::Resolver(resolve) => Ok(resolve()),
            TokenSource::Injector(injector) => Ok(Some(injector.clone())),
            TokenSource::Unset => Err(MissingWorkspace),
        }
    }
}
