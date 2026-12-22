use std::{error::Error, io, net::IpAddr, str::FromStr};

use sqlx::postgres::PgConnectOptions;

pub(crate) fn disposable_database_options(
    opt_in: Option<String>,
    database_url: Option<String>,
    opt_in_name: &str,
    database_url_name: &str,
) -> Result<PgConnectOptions, Box<dyn Error + Send + Sync>> {
    if opt_in.as_deref() != Some("yes") {
        return Err(io::Error::other(format!(
            "refusing to run without {opt_in_name}=yes and {database_url_name}"
        ))
        .into());
    }
    let url = database_url.ok_or_else(|| {
        io::Error::other(format!(
            "{database_url_name} must name a disposable PostgreSQL cluster"
        ))
    })?;
    if url.trim().is_empty() {
        return Err(io::Error::other(format!(
            "{database_url_name} must name an admin database on a disposable PostgreSQL cluster"
        ))
        .into());
    }
    let options = PgConnectOptions::from_str(&url)?;
    let host = options.get_host();
    let ip_host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if host != "localhost"
        && !ip_host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
    {
        return Err(
            io::Error::other(format!("refusing non-loopback PostgreSQL host {host:?}")).into(),
        );
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::disposable_database_options;

    const FLAG: &str = "TRIAL_DISPOSABLE_DB";
    const URL: &str = "TRIAL_DATABASE_URL";

    fn options(opt_in: Option<&str>, url: Option<&str>) -> bool {
        disposable_database_options(opt_in.map(str::to_owned), url.map(str::to_owned), FLAG, URL)
            .is_ok()
    }

    #[test]
    fn rejects_absent_or_wrong_opt_in_and_missing_or_empty_url() {
        assert!(!options(None, Some("postgres://user@localhost/postgres")));
        assert!(!options(
            Some("true"),
            Some("postgres://user@localhost/postgres")
        ));
        assert!(!options(Some("yes"), None));
        assert!(!options(Some("yes"), Some("  ")));
    }

    #[test]
    fn rejects_non_loopback_ipv4_ipv6_and_hostnames() {
        assert!(!options(
            Some("yes"),
            Some("postgres://user@192.0.2.4/postgres")
        ));
        assert!(!options(
            Some("yes"),
            Some("postgres://user@[2001:db8::1]/postgres")
        ));
        assert!(!options(
            Some("yes"),
            Some("postgres://user@db.example.test/postgres")
        ));
    }

    #[test]
    fn accepts_localhost_and_loopback_ipv4_and_ipv6() {
        assert!(options(
            Some("yes"),
            Some("postgres://user@localhost/postgres")
        ));
        assert!(options(
            Some("yes"),
            Some("postgres://user@127.0.0.1/postgres")
        ));
        assert!(options(Some("yes"), Some("postgres://user@[::1]/postgres")));
    }
}
