use std::net::SocketAddr;

use crate::request_view::RequestView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionMetadata {
    peer: SocketAddr,
    local: SocketAddr,
}

impl ConnectionMetadata {
    pub fn new(peer: SocketAddr, local: SocketAddr) -> Self {
        Self { peer, local }
    }

    pub fn peer(self) -> SocketAddr {
        self.peer
    }

    pub fn local(self) -> SocketAddr {
        self.local
    }

    pub fn is_loopback(self) -> bool {
        self.peer.ip().is_loopback() && self.local.ip().is_loopback()
    }
}

#[cfg(test)]
pub(crate) fn loopback() -> ConnectionMetadata {
    ConnectionMetadata::new(
        SocketAddr::from(([127, 0, 0, 1], 50_000)),
        SocketAddr::from(([127, 0, 0, 1], 4_111)),
    )
}

pub fn local_operator<'a>(view: impl Into<RequestView<'a>>) -> bool {
    let view = view.into();
    if view.headers.keys().any(|name| {
        matches!(
            name.as_str(),
            "forwarded" | "x-forwarded-for" | "x-forwarded-host" | "x-forwarded-proto"
        )
    }) {
        return false;
    }
    view.extensions
        .get::<ConnectionMetadata>()
        .is_some_and(|metadata| metadata.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    use axum::body::Body;
    use axum::extract::Request;

    fn request(peer: IpAddr, local: IpAddr) -> Request {
        let mut built = Request::new(Body::empty());
        built.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(peer, 12345),
            SocketAddr::new(local, 4111),
        ));
        built
    }

    #[test]
    fn only_real_loopback_connections_are_local_operators() {
        assert!(local_operator(&request(
            "127.0.0.1".parse().unwrap(),
            "::1".parse().unwrap()
        )));
        assert!(!local_operator(&request(
            "192.0.2.1".parse().unwrap(),
            "127.0.0.1".parse().unwrap()
        )));
        assert!(!local_operator(&request(
            "127.0.0.1".parse().unwrap(),
            "192.0.2.1".parse().unwrap()
        )));
    }

    #[test]
    fn forwarded_headers_cannot_create_a_local_operator() {
        let mut forwarded_request =
            request("127.0.0.1".parse().unwrap(), "127.0.0.1".parse().unwrap());
        forwarded_request
            .headers_mut()
            .insert("x-forwarded-for", "127.0.0.1".parse().unwrap());
        assert!(!local_operator(&forwarded_request));
        let mut remote_request =
            request("192.0.2.1".parse().unwrap(), "127.0.0.1".parse().unwrap());
        remote_request.headers_mut().insert(
            "forwarded",
            "for=127.0.0.1;host=localhost;proto=http".parse().unwrap(),
        );
        assert!(!local_operator(&remote_request));
    }

    #[test]
    fn request_parts_carry_the_same_operator_decision() {
        let request = request("127.0.0.1".parse().unwrap(), "127.0.0.1".parse().unwrap());
        let (parts, _) = request.into_parts();
        assert!(local_operator(&parts));
    }
}
