use std::ffi::{OsStr, OsString};
use std::net::{Ipv4Addr, SocketAddrV4};

pub(super) fn address(
    mut arguments: impl Iterator<Item = OsString>,
) -> Result<Option<SocketAddrV4>, &'static str> {
    let Some(first) = arguments.next() else {
        return Ok(None);
    };
    if first != OsStr::new("--health-only") {
        if arguments.any(|argument| argument == OsStr::new("--health-only")) {
            return Err("--health-only must be the first argument");
        }
        return Ok(None);
    }
    let port = arguments
        .next()
        .as_deref()
        .and_then(OsStr::to_str)
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|port| *port != 0)
        .ok_or("--health-only requires an explicit nonzero loopback port")?;
    if arguments.next().is_some() {
        return Err("--health-only accepts exactly one port argument");
    }
    Ok(Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<Option<SocketAddrV4>, &'static str> {
        address(arguments.iter().map(OsString::from))
    }

    #[test]
    fn preserves_normal_startup_without_the_explicit_switch() {
        assert_eq!(parse(&[]), Ok(None));
        assert_eq!(parse(&["--other", "1111"]), Ok(None));
    }

    #[test]
    fn returns_only_a_loopback_address() {
        assert_eq!(
            parse(&["--health-only", "4112"]),
            Ok(Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 4112)))
        );
    }

    #[test]
    fn malformed_health_mode_cannot_fall_through_to_the_factory() {
        for arguments in [
            &["--health-only"][..],
            &["--health-only", "0"],
            &["--health-only", "65536"],
            &["--health-only", "0.0.0.0:4112"],
            &["--health-only", "4112", "--other"],
            &["--other", "--health-only", "4112"],
        ] {
            assert!(parse(arguments).is_err());
        }
    }
}
