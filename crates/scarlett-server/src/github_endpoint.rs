use std::{fs::File, io, path::Path, sync::Arc};

use serde::Deserialize;
use url::{Host, Position, Url};

const API_SETTING: &str = "SCARLETT_GITHUB_API_BASE";
const GIT_SETTING: &str = "SCARLETT_GITHUB_GIT_BASE";
const DEFAULT_API: &str = "https://api.github.com";
const DEFAULT_GIT: &str = "https://github.com";
const MAX_MAP_BYTES: u64 = 1024 * 1024;

#[derive(Clone)]
pub(crate) struct GithubEndpoint {
    api: Arc<str>,
    git: Arc<str>,
    web: Arc<str>,
    development: bool,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ConfigurationError {
    #[error("{0} must be a credential-free HTTPS URL; lab mode also permits explicit-port HTTP on 127.0.0.1")]
    Endpoint(&'static str),
    #[error("cannot read SCARLETT_LOCAL_REPOSITORY_MAP: {0}")]
    MapIo(#[from] io::Error),
    #[error("SCARLETT_LOCAL_REPOSITORY_MAP exceeds 1 MiB")]
    MapTooLarge,
    #[error("SCARLETT_LOCAL_REPOSITORY_MAP is invalid")]
    MapFormat,
    #[error("repository remote must be HTTPS, or match the configured loopback Git base in lab mode")]
    Remote,
}

impl Default for GithubEndpoint {
    fn default() -> Self {
        Self { api: DEFAULT_API.into(), git: DEFAULT_GIT.into(), web: DEFAULT_GIT.into(), development: false }
    }
}

impl GithubEndpoint {
    pub(crate) fn load() -> Result<Self, ConfigurationError> {
        let api = crate::launch_environment::operator_var(API_SETTING);
        let git = crate::launch_environment::operator_var(GIT_SETTING);
        let development = crate::launch_root::lab_mode()
            && crate::launch_environment::operator_var("SCARLETT_DEPLOYMENT_ID").is_none();
        Self::configured(api.as_deref(), git.as_deref(), development)
    }

    pub(crate) fn configured(api: Option<&str>, git: Option<&str>, development: bool) -> Result<Self, ConfigurationError> {
        let api = parse(api.unwrap_or(DEFAULT_API), API_SETTING, development)?;
        let api_origin = &api[..Position::BeforePath];
        let git = parse(git.unwrap_or(if api_origin == DEFAULT_API { DEFAULT_GIT } else { api_origin }), GIT_SETTING, development)?;
        let web = if api.scheme() == "http" { api_origin } else { &git[..Position::BeforePath] };
        Ok(Self {
            api: api.as_str().trim_end_matches('/').into(),
            git: git.as_str().trim_end_matches('/').into(),
            web: web.into(),
            development,
        })
    }

    pub(crate) fn api(&self) -> &str { &self.api }
    pub(crate) fn git(&self) -> &str { &self.git }
    pub(crate) fn web(&self) -> &str { &self.web }

    pub(crate) fn repository<'a>(&self, remote: &'a str) -> Option<&'a str> {
        let path = remote.strip_prefix(self.git())?.strip_prefix('/')?.trim_end_matches('/');
        let slug = path.strip_suffix(".git").unwrap_or(path);
        let (owner, name) = slug.split_once('/')?;
        valid_segment(owner, 39).then_some(())?;
        valid_segment(name, 100).then_some(slug)
    }

    pub(crate) fn pull_url(&self, slug: &str, number: u64) -> String {
        format!("{}/{slug}/pull/{number}", self.web())
    }

    pub(crate) fn pull_target<'a>(&self, raw: &'a str) -> Option<(&'a str, u64)> {
        let path = raw.strip_prefix(self.web())?.strip_prefix('/')?;
        let (slug, number) = path.rsplit_once("/pull/")?;
        let (owner, repository) = slug.split_once('/')?;
        if !valid_segment(owner, 39) || !valid_segment(repository, 100) {
            return None;
        }
        let parsed = number.parse::<u64>().ok().filter(|n| *n != 0)?;
        (raw == self.pull_url(slug, parsed)).then_some((slug, parsed))
    }

    pub(crate) fn validate_checkout_map(&self) -> Result<(), ConfigurationError> {
        let Some(path) = std::env::var_os("SCARLETT_LOCAL_REPOSITORY_MAP") else { return Ok(()) };
        self.validate_map(Path::new(&path))
    }

    fn validate_map(&self, path: &Path) -> Result<(), ConfigurationError> {
        use std::io::Read;
        #[derive(Deserialize)]
        struct Entry { remote_url: Option<String> }
        let file = File::open(path)?;
        let mut data = Vec::new();
        file.take(MAX_MAP_BYTES + 1).read_to_end(&mut data)?;
        if data.len() as u64 > MAX_MAP_BYTES { return Err(ConfigurationError::MapTooLarge); }
        let entries: Vec<Entry> = serde_json::from_slice(&data).map_err(|_| ConfigurationError::MapFormat)?;
        entries.iter().filter_map(|entry| entry.remote_url.as_deref()).try_for_each(|remote| {
            let url = parse(remote, GIT_SETTING, self.development).map_err(|_| ConfigurationError::Remote)?;
            if url.scheme() == "https" || (self.git.starts_with("http://")
                && remote.strip_prefix(self.git()).is_some_and(|path| path.starts_with('/')))
            {
                return Ok(());
            }
            Err(ConfigurationError::Remote)
        })
    }
}

fn valid_segment(segment: &str, max: usize) -> bool {
    !matches!(segment, "" | "." | "..") && segment.len() <= max
        && segment.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn parse(raw: &str, setting: &'static str, development: bool) -> Result<Url, ConfigurationError> {
    let invalid = || ConfigurationError::Endpoint(setting);
    if raw.len() > 2048 || raw.contains(['\r', '\n', '\t', '\\']) { return Err(invalid()); }
    let url = Url::parse(raw).map_err(|_| invalid())?;
    let permitted = url.scheme() == "https" || (development && url.scheme() == "http"
        && matches!(url.host(), Some(Host::Ipv4(address)) if address == std::net::Ipv4Addr::LOCALHOST)
        && url.port().is_some());
    if !permitted || !url.has_host() || !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}
