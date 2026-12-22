#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalFactoryUser {
    pub id: &'static str,
    pub organization_id: &'static str,
    pub name: &'static str,
}

pub const LOCAL_FACTORY_USER: LocalFactoryUser = LocalFactoryUser {
    id: "local",
    organization_id: "local",
    name: "Local user",
};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticatedLocalUser {
    pub id: &'static str,
    pub name: &'static str,
    pub organization_id: &'static str,
    pub organization_membership_ids: Vec<&'static str>,
}

pub fn is_loopback_hostname(hostname: &str) -> bool {
    let name = hostname.to_lowercase();
    name == "localhost"
        || name.ends_with(".localhost")
        || name == "[::1]"
        || is_ipv4_loopback(&name)
}

fn is_ipv4_loopback(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("127.") else {
        return false;
    };
    let mut parts = rest.split('.');
    for _ in 0..3 {
        let Some(part) = parts.next() else {
            return false;
        };
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
    }
    parts.next().is_none()
}

pub fn hostname_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, rest)| rest)?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if let Some(bracket_end) = authority.find(']') {
        let host = &authority[..=bracket_end];
        return (!host.is_empty()).then(|| host.to_owned());
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port))
            if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            host
        }
        _ => authority,
    };
    (!host.is_empty()).then(|| host.to_owned())
}

pub fn is_local_request(url: Option<&str>, origin: Option<&str>) -> bool {
    let Some(url) = url else {
        return false;
    };
    let Some(host) = hostname_of(url) else {
        return false;
    };
    if !is_loopback_hostname(&host) {
        return false;
    }
    let Some(origin) = origin else {
        return true;
    };
    match hostname_of(origin) {
        Some(origin_host) => is_loopback_hostname(&origin_host),
        None => false,
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LocalFactoryAuth;

impl LocalFactoryAuth {
    pub const NAME: &'static str = "local";

    pub fn authenticate_token(
        &self,
        url: Option<&str>,
        origin: Option<&str>,
    ) -> Option<AuthenticatedLocalUser> {
        if !is_local_request(url, origin) {
            return None;
        }
        Some(AuthenticatedLocalUser {
            id: LOCAL_FACTORY_USER.id,
            name: LOCAL_FACTORY_USER.name,
            organization_id: LOCAL_FACTORY_USER.organization_id,
            organization_membership_ids: vec![LOCAL_FACTORY_USER.organization_id],
        })
    }

    pub fn authorize_user(&self, user_id: &str) -> bool {
        user_id == LOCAL_FACTORY_USER.id
    }

    pub fn ensure_organization(&self, user_id: &str) -> Option<&'static str> {
        (user_id == LOCAL_FACTORY_USER.id).then_some(LOCAL_FACTORY_USER.organization_id)
    }

    pub fn is_organization_admin(&self, organization_id: &str, user_id: &str) -> bool {
        organization_id == LOCAL_FACTORY_USER.organization_id && user_id == LOCAL_FACTORY_USER.id
    }
}
