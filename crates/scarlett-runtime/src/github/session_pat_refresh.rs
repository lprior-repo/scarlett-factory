use std::fmt::{self, Display};

pub const MISSING_GITHUB_SESSION: &str = "The active session is not backed by a GitHub workspace.";
pub const MISSING_REPOSITORY_BEARER_TOKEN: &str =
    "Repository access did not include a bearer token for the Factory session.";
const MISSING_INJECTOR_FUNCTION: &str = "inject is not a function";
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PatKind {
    #[default]
    Default,
    Reviewer,
}

impl PatKind {
    pub fn from_registered(kind: &str) -> Self {
        if kind == "reviewer" {
            Self::Reviewer
        } else {
            Self::Default
        }
    }
}

#[non_exhaustive]
#[derive(Debug)]
pub enum SessionPatRefreshError<RegistrationError, ProviderError, MintError, InjectorError> {
    Registration(RegistrationError),
    MissingGithubSession,
    MissingInjectorFunction,
    Mint(MintError),
    Provider(ProviderError),
    MissingRepositoryBearerToken,
    Injector(InjectorError),
}

impl<RegistrationError, ProviderError, MintError, InjectorError> Display
    for SessionPatRefreshError<RegistrationError, ProviderError, MintError, InjectorError>
where
    RegistrationError: Display,
    ProviderError: Display,
    MintError: Display,
    InjectorError: Display,
{
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Registration(error) => write!(formatter, "{error}"),
            Self::MissingGithubSession => formatter.write_str(MISSING_GITHUB_SESSION),
            Self::MissingInjectorFunction => formatter.write_str(MISSING_INJECTOR_FUNCTION),
            Self::Mint(error) => write!(formatter, "{error}"),
            Self::Provider(error) => write!(formatter, "{error}"),
            Self::MissingRepositoryBearerToken => {
                formatter.write_str(MISSING_REPOSITORY_BEARER_TOKEN)
            }
            Self::Injector(error) => write!(formatter, "{error}"),
        }
    }
}

impl<RegistrationError, ProviderError, MintError, InjectorError> std::error::Error
    for SessionPatRefreshError<RegistrationError, ProviderError, MintError, InjectorError>
where
    RegistrationError: fmt::Debug + Display,
    ProviderError: fmt::Debug + Display,
    MintError: fmt::Debug + Display,
    InjectorError: fmt::Debug + Display,
{
}

pub struct GithubSessionPatTarget<'a, Mint> {
    organization_id: &'a str,
    repository_id: &'a str,
    mint: Option<Mint>,
}

impl<'a, Mint> GithubSessionPatTarget<'a, Mint> {
    pub fn new(organization_id: &'a str, repository_id: &'a str, mint: Option<Mint>) -> Self {
        Self {
            organization_id,
            repository_id,
            mint,
        }
    }
}

pub trait GithubSessionPatProvider: Sync {
    type Token: Send;
    type Error: Send;

    fn get_github_pat<'a>(
        &'a self,
        organization_id: &'a str,
        pat_kind: PatKind,
    ) -> impl Future<Output = Option<Self::Token>> + Send + 'a;

    fn get_repository_access<'a>(
        &'a self,
        organization_id: &'a str,
        repository_id: &'a str,
    ) -> impl Future<Output = Result<Option<Self::Token>, Self::Error>> + Send + 'a;
}

pub async fn refresh_github_token<
    'a,
    P,
    Injector,
    Mint,
    MintFuture,
    RegistrationError,
    MintError,
    InjectorError,
>(
    require_injector: impl FnOnce() -> Result<Option<Injector>, RegistrationError> + Send,
    get_target: impl FnOnce() -> Option<GithubSessionPatTarget<'a, Mint>> + Send,
    get_pat_kind: impl FnOnce() -> PatKind + Send,
    provider: &P,
) -> Result<(), SessionPatRefreshError<RegistrationError, P::Error, MintError, InjectorError>>
where
    P: GithubSessionPatProvider,
    P::Token: AsRef<str> + Send,
    Injector: FnOnce(P::Token, Option<bool>) -> Result<(), InjectorError> + Send,
    Mint: FnOnce() -> MintFuture + Send + 'a,
    MintFuture: Future<Output = Result<P::Token, MintError>> + Send + 'a,
    RegistrationError: Send,
    MintError: Send,
    InjectorError: Send,
{
    let injector = require_injector().map_err(SessionPatRefreshError::Registration)?;
    let target = get_target().ok_or(SessionPatRefreshError::MissingGithubSession)?;
    let pat_kind = get_pat_kind();
    let pat = provider
        .get_github_pat(target.organization_id, pat_kind)
        .await;
    let (token, is_pat) = match pat {
        Some(token) => (token, Some(true)),
        None => match target.mint {
            Some(mint) => (mint().await.map_err(SessionPatRefreshError::Mint)?, None),
            None => {
                let token = provider
                    .get_repository_access(target.organization_id, target.repository_id)
                    .await
                    .map_err(SessionPatRefreshError::Provider)?
                    .ok_or(SessionPatRefreshError::MissingRepositoryBearerToken)?;
                if token.as_ref().is_empty() {
                    return Err(SessionPatRefreshError::MissingRepositoryBearerToken);
                }
                (token, None)
            }
        },
    };
    match injector {
        Some(injector) => injector(token, is_pat).map_err(SessionPatRefreshError::Injector),
        None => Err(SessionPatRefreshError::MissingInjectorFunction),
    }
}
