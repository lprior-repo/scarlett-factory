use std::{net::{IpAddr, SocketAddr}, time::Duration};

use reqwest::{ClientBuilder, Url};
use url::Host;

const MAX_ADDRESSES: usize = 16;
const DNS_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AddressPolicy {
    Public,
    Local,
    LoopbackFixture,
}

#[derive(Debug, thiserror::Error)]
pub enum AddressError {
    #[error("Invalid endpoint address")]
    Invalid,
    #[error("Endpoint resolves to a prohibited network address")]
    Refused,
    #[error("Endpoint name resolution failed")]
    Resolution,
    #[error("Endpoint name resolution timed out")]
    Timeout,
}

pub struct PinnedEndpoint {
    host: String,
    addresses: Vec<SocketAddr>,
}

impl PinnedEndpoint {
    pub fn apply(&self, builder: ClientBuilder) -> ClientBuilder {
        builder.no_proxy().redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never()).resolve_to_addrs(&self.host, &self.addresses)
    }

    pub fn address_scope(&self) -> String {
        let mut hash = blake3::Hasher::new();
        for address in &self.addresses {
            hash.update(address.to_string().as_bytes());
            hash.update(&[0]);
        }
        hash.finalize().to_hex().to_string()
    }
}

pub fn local_hostname(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    ["localhost", "local", "internal"].into_iter().any(|suffix| {
        host == suffix || host.strip_suffix(suffix).is_some_and(|prefix| prefix.ends_with('.'))
    })
}

pub fn public_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0 || a == 10 || a == 127 || a >= 224 || a == 169 && b == 254
                || a == 172 && (16..=31).contains(&b) || a == 192 && b == 168
                || a == 100 && (64..=127).contains(&b) || a == 192 && b == 0
                || a == 198 && (b == 18 || b == 19) || a == 198 && b == 51 && c == 100
                || a == 203 && b == 0 && c == 113)
        }
        IpAddr::V6(ip) => {
            let [a, b, _, _, _, _, _, _] = ip.segments();
            a & 0xe000 == 0x2000 && a != 0x2002 && !(a == 0x2001 && (b < 0x0200 || b == 0x0db8))
        }
    }
}

fn allowed(ip: IpAddr, host: &str, policy: AddressPolicy) -> bool {
    let ip = ip.to_canonical();
    if public_ip(ip) {
        return true;
    }
    match policy {
        AddressPolicy::Public => false,
        AddressPolicy::LoopbackFixture => ip.is_loopback(),
        AddressPolicy::Local => {
            let local_host = host.parse::<IpAddr>().is_ok() || local_hostname(host)
                || !host.trim_end_matches('.').contains('.');
            local_host && !ip.is_unspecified() && !ip.is_multicast()
        }
    }
}

pub async fn resolve(url: &Url, policy: AddressPolicy) -> Result<PinnedEndpoint, AddressError> {
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return Err(AddressError::Invalid);
    }
    let host = url.host_str().ok_or(AddressError::Invalid)?.trim_matches(['[', ']']);
    let port = url.port_or_known_default().ok_or(AddressError::Invalid)?;
    let addresses = match url.host().ok_or(AddressError::Invalid)? {
        Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
        Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
        Host::Domain(_) => {
            if policy == AddressPolicy::Public && local_hostname(host) {
                return Err(AddressError::Refused);
            }
            tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((host, port)))
                .await.map_err(|_| AddressError::Timeout)?
                .map_err(|_| AddressError::Resolution)?
                .take(MAX_ADDRESSES + 1).collect()
        }
    };
    pin_addresses(host, addresses, policy)
}

fn pin_addresses(host: &str, mut addresses: Vec<SocketAddr>, policy: AddressPolicy) -> Result<PinnedEndpoint, AddressError> {
    if addresses.is_empty() || addresses.len() > MAX_ADDRESSES {
        return Err(AddressError::Resolution);
    }
    if !addresses.iter().all(|address| allowed(address.ip(), host, policy)) {
        return Err(AddressError::Refused);
    }
    addresses.dedup();
    Ok(PinnedEndpoint { host: host.to_owned(), addresses })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_names_with_private_dns_answers_are_refused_even_in_local_mode() -> Result<(), Box<dyn std::error::Error>> {
        let public = "8.8.8.8:443".parse()?;
        for address in ["127.0.0.1:443", "10.0.0.1:443", "[::ffff:192.168.1.2]:443"] {
            let private = address.parse()?;
            for policy in [AddressPolicy::Public, AddressPolicy::Local] {
                assert!(matches!(pin_addresses("models.example.com", vec![public, private], policy), Err(AddressError::Refused)));
                assert!(matches!(pin_addresses("models.example.com", vec![private], policy), Err(AddressError::Refused)));
                assert!(pin_addresses("models.example.com", vec![public], policy).is_ok());
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn local_model_literal_remains_callable() -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = Url::parse(&format!("http://{}/v1/models", listener.local_addr()?))?;
        assert!(matches!(resolve(&url, AddressPolicy::Public).await, Err(AddressError::Refused)));
        let pinned = resolve(&url, AddressPolicy::Local).await?;
        let task = tokio::spawn(async move {
            let (mut peer, _) = listener.accept().await?;
            let mut request = [0; 1024];
            let count = peer.read(&mut request).await?;
            assert!(count > 0);
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await?;
            Ok::<(), std::io::Error>(())
        });
        let client = pinned.apply(reqwest::Client::builder()).timeout(Duration::from_secs(2)).build()?;
        let response = client.get(url).send().await?;
        assert_eq!(response.text().await?, "{}");
        task.await??;
        Ok(())
    }
}
