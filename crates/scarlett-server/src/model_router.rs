//! Settings for the model router hosted in this process.

use scarlett_router::{
    embedded::{Config, Embedded},
    plan::Tuning,
};
use std::{net::SocketAddr, path::PathBuf, time::Duration};

const LISTEN: &str = "SCARLETT_ROUTER_LISTEN";
const LOCAL: &str = "SCARLETT_ROUTER_LOCAL";
const URL: &str = "SCARLETT_TURN_PROVIDER_URL";
const KEY: &str = "SCARLETT_TURN_PROVIDER_KEY";
const MODEL: &str = "SCARLETT_TURN_MODEL";
const GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
struct Settings {
    listen: SocketAddr,
    local: bool,
}

impl Settings {
    fn endpoint(&self) -> String {
        format!("http://{}/v1", self.listen)
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn settings(read: impl Fn(&str) -> Option<String>) -> Result<Option<Settings>, String> {
    let Some(listen) = read(LISTEN) else {
        return Ok(None);
    };
    let listen: SocketAddr = listen
        .trim()
        .parse()
        .map_err(|error| format!("{LISTEN} is invalid: {error}"))?;
    // Funding policies name the endpoint, so a random port cannot work.
    if !listen.ip().is_loopback() || listen.port() == 0 {
        return Err(format!(
            "{LISTEN} needs a loopback address and a fixed port, such as 127.0.0.1:11410"
        ));
    }
    let local = match read(LOCAL).as_deref().map(str::trim) {
        None | Some("0" | "false") => false,
        Some("1" | "true") => true,
        Some(other) => return Err(format!("{LOCAL} must be true or false, not {other}")),
    };
    let settings = Settings { listen, local };
    let endpoint = settings.endpoint();
    if let Some(url) = read(URL)
        && url.trim().trim_end_matches('/') != endpoint
    {
        return Err(format!(
            "{LISTEN} sends turns to {endpoint}, but {URL} is {url}; remove one of them"
        ));
    }
    if !local && read(KEY).is_none() {
        return Err(format!(
            "{LISTEN} needs a Surplus key in {KEY}, or {LOCAL}=true to use local GPUs"
        ));
    }
    Ok(Some(settings))
}

/// The base URL turns call. `start` has already refused invalid settings.
pub(crate) fn turn_provider_url() -> Option<String> {
    match settings(var) {
        Ok(Some(settings)) => Some(settings.endpoint()),
        Ok(None) => var(URL),
        Err(_) => None,
    }
}

pub(crate) fn turn_model() -> Option<String> {
    var(MODEL).or_else(|| var(LISTEN).map(|_| "auto".to_owned()))
}

/// Starts the router when `SCARLETT_ROUTER_LISTEN` is set.
pub(crate) async fn start() -> Result<Option<Embedded>, std::io::Error> {
    let Some(Settings { listen, local }) = settings(var).map_err(std::io::Error::other)? else {
        return Ok(None);
    };
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| std::io::Error::other(format!("{LISTEN} needs HOME for its score cache")))?;
    let router = Embedded::start(Config {
        listen,
        state_dir: home.join(".cache/scarlett/model-router"),
        tuning: Tuning {
            no_local: !local,
            ..Tuning::default()
        },
        grace: GRACE,
    })
    .await
    .map_err(|error| std::io::Error::other(format!("{error:#}")))?;
    eprintln!("Model router listening on {}", router.base_url());
    Ok(Some(router))
}

#[cfg(test)]
#[path = "model_router_tests.rs"]
mod tests;
