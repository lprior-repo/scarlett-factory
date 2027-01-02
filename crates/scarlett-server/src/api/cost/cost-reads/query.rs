use std::str::FromStr;

use axum::http::Uri;
use chrono::{DateTime, SecondsFormat, Utc};
use jiff::Timestamp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Summary,
    Models,
    Runs,
}

#[derive(Debug)]
pub(super) struct Query {
    pub(super) from: DateTime<Utc>,
    pub(super) to: DateTime<Utc>,
    pub(super) provider: Option<String>,
    pub(super) status: Option<String>,
    pub(super) run_kind: Option<String>,
    pub(super) before: Option<String>,
    pub(super) limit: usize,
}

impl Query {
    pub(super) fn from_key(&self) -> String {
        self.from.to_rfc3339_opts(SecondsFormat::AutoSi, true)
    }

    pub(super) fn to_key(&self) -> String {
        self.to.to_rfc3339_opts(SecondsFormat::AutoSi, true)
    }
}

fn timestamp(value: &str) -> Result<DateTime<Utc>, ()> {
    let value = Timestamp::from_str(value).map_err(|_| ())?;
    let nanoseconds = value.subsec_nanosecond().cast_unsigned();
    DateTime::from_timestamp(value.as_second(), nanoseconds).ok_or(())
}

fn parse(uri: &Uri, kind: Kind) -> Result<Query, ()> {
    let raw = uri.query().unwrap_or_default();
    if raw.len() > 2048 {
        return Err(());
    }
    let values = form_urlencoded::parse(raw.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect::<Vec<_>>();
    let allowed: &[&str] = match kind {
        Kind::Summary => &["from", "to"],
        Kind::Models => &["from", "to", "provider", "before", "limit"],
        Kind::Runs => &["from", "to", "status", "runKind", "before", "limit"],
    };
    if values.iter().any(|(key, _)| !allowed.contains(&key.as_str())) {
        return Err(());
    }
    let get = |name: &str| -> Result<Option<String>, ()> {
        let mut matches = values.iter().filter(|(key, _)| key == name);
        let value = matches.next().map(|(_, value)| value.clone());
        if matches.next().is_some() || value.as_deref() == Some("") {
            return Err(());
        }
        Ok(value)
    };
    let from = timestamp(&get("from")?.ok_or(())?)?;
    let to = timestamp(&get("to")?.ok_or(())?)?;
    if from >= to {
        return Err(());
    }
    let provider = get("provider")?;
    if provider.as_ref().is_some_and(|value| {
        value.len() > 256 || value.trim().is_empty() || value.chars().any(char::is_control)
    }) {
        return Err(());
    }
    let status = get("status")?;
    if status.as_ref().is_some_and(|value| {
        !matches!(
            value.as_str(),
            "running" | "success" | "failed" | "halted" | "cancelled"
        )
    }) {
        return Err(());
    }
    let run_kind = get("runKind")?;
    if run_kind
        .as_ref()
        .is_some_and(|value| !matches!(value.as_str(), "factory" | "workflow"))
    {
        return Err(());
    }
    let limit = match get("limit")? {
        Some(value) => {
            if value.len() > 3 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(());
            }
            let limit = value.parse::<usize>().map_err(|_| ())?;
            if !(1..=100).contains(&limit) {
                return Err(());
            }
            limit
        }
        None => 25,
    };
    Ok(Query {
        from,
        to,
        provider,
        status,
        run_kind,
        before: get("before")?,
        limit,
    })
}

pub(super) fn summary(uri: &Uri) -> Result<Query, ()> {
    parse(uri, Kind::Summary)
}

pub(super) fn models(uri: &Uri) -> Result<Query, ()> {
    parse(uri, Kind::Models)
}

pub(super) fn runs(uri: &Uri) -> Result<Query, ()> {
    parse(uri, Kind::Runs)
}
