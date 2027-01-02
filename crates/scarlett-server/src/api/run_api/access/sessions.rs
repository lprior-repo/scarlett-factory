use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use cookie::Key;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    AccessIdentity, AccessPrincipal, AuthError, AuthMethod, SESSION_COOKIE_NAME, api_error,
    parse_cookies,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionCookie {
    pub v: u8,
    pub login: String,
    pub auth_method: AuthMethod,
    pub identity: AccessIdentity,
    pub name: String,
    pub email: String,
    pub avatar_url: String,
    pub user_url: String,
    pub iat: i64,
    pub exp: i64,
}

impl SessionCookie {
    pub fn dev(now: Timestamp) -> Result<Self, jiff::Error> {
        let expires_at = now.checked_add(jiff::SignedDuration::from_hours(30 * 24))?;
        Ok(Self {
            v: 2,
            login: "dev".to_owned(),
            auth_method: AuthMethod::DevToken,
            identity: AccessIdentity::new("run_api:dev", "dev"),
            name: "Development User".to_owned(),
            email: "dev@localhost".to_owned(),
            avatar_url: "/images/logo.svg".to_owned(),
            user_url: String::new(),
            iat: now.as_second(),
            exp: expires_at.as_second(),
        })
    }

    pub fn principal(&self) -> AccessPrincipal {
        AccessPrincipal {
            identity: self.identity.clone(),
            login: self.login.clone(),
            auth_method: self.auth_method,
            name: self.name.clone(),
            email: self.email.clone(),
            avatar_url: self.avatar_url.clone(),
            user_url: self.user_url.clone(),
        }
    }

    pub fn browser_entry(&self) -> Result<super::SessionEntry, Response> {
        let created_at = timestamp(self.iat)?;
        let expires_at = timestamp(self.exp)?;
        Ok(super::SessionEntry {
            id: "browser:current".to_owned(),
            kind: "browser",
            current: true,
            provider: self.auth_method.as_str(),
            login: self.login.clone(),
            label: "This browser",
            user_agent: None,
            created_at,
            last_seen_at: created_at,
            expires_at,
            revocable: false,
        })
    }
}

fn timestamp(value: i64) -> Result<Timestamp, Response> {
    Timestamp::from_second(value).map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Authenticated session timestamp is out of range.",
            None,
        )
    })
}

pub fn read_private_session(
    headers: &HeaderMap,
    key: &Key,
    now: Timestamp,
) -> Option<SessionCookie> {
    let jar = parse_cookies(headers);
    let cookie = jar.private(key).get(SESSION_COOKIE_NAME)?;
    let session: SessionCookie = serde_json::from_str(cookie.value()).ok()?;
    if session.v != 2
        || session.exp <= now.as_second()
        || session.identity.issuer.is_empty()
        || session.identity.subject.is_empty()
    {
        return None;
    }
    Some(session)
}

pub fn auth_me(principal: &AccessPrincipal, demo_mode: bool) -> Value {
    json!({
        "user": {
            "login": principal.login,
            "name": principal.name,
            "email": principal.email,
            "idpIssuer": principal.identity.issuer,
            "idpSubject": principal.identity.subject,
            "avatarUrl": principal.avatar_url,
            "userUrl": principal.user_url,
        },
        "provider": principal.auth_method.as_str(),
        "demoMode": demo_mode,
    })
}

impl AuthError {
    pub fn into_response(self) -> Response {
        match self {
            Self::Missing => api_error(StatusCode::UNAUTHORIZED, "Authentication required.", None),
            Self::Invalid => api_error(
                StatusCode::UNAUTHORIZED,
                "Authentication required.",
                Some("access_token_invalid"),
            ),
            Self::Expired => api_error(
                StatusCode::UNAUTHORIZED,
                "Authentication required.",
                Some("access_token_expired"),
            ),
            Self::Revoked => api_error(
                StatusCode::UNAUTHORIZED,
                "Authentication required.",
                Some("unauthorized"),
            ),
            Self::Store => api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Credential lookup failed",
                None,
            ),
            Self::ProfileMissing => api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Authenticated user profile missing.",
                None,
            ),
        }
    }
}
