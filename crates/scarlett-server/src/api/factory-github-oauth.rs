use super::*;
use crate::launch_environment::var;
use crate::units::factory_oauth_random::random_uuid;

pub(super) async fn start(storage: &ProjectReads) -> Option<String> {
    let app = storage.github_app.as_ref()?;
    let client = var("GITHUB_APP_CLIENT_ID").filter(|s| !s.is_empty())?;
    var("GITHUB_APP_CLIENT_SECRET").filter(|s| !s.is_empty())?;
    let mut url = url::Url::parse("https://github.com/apps/").ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().extend([
        app.slug.as_str(),
        "installations",
        "new",
    ]);
    let state = random_uuid();
    sqlx::query("INSERT INTO oauth_login_sessions (session_id,org_id,user_id,provider,kind,pending,expires_at,created_at) VALUES ($1,'local','local','github','authorization-code',$2,now()+interval '10 minutes',now())")
        .bind(&state).bind(json!({"client":client,"slug":app.slug})).execute(&storage.pool).await.ok()?;
    url.query_pairs_mut().append_pair("state", &state);
    Some(url.into())
}

fn params(query: &str) -> Option<(String, String, u64)> {
    if query.len() > 8192 {
        return None;
    }
    let mut state = None;
    let mut code = None;
    let mut id = None;
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        match k.as_ref() {
            "state" if state.is_none() => state = Some(uuid::Uuid::parse_str(&v).ok()?.to_string()),
            "code" if code.is_none() && !v.is_empty() => code = Some(v.into_owned()),
            "installation_id" if id.is_none() => id = Some(v.parse::<u64>().ok()?),
            "error" | "state" | "code" | "installation_id" => return None,
            _ => {}
        }
    }
    Some((
        state?,
        code?,
        id.filter(|n| (1..=9_007_199_254_740_991).contains(n))?,
    ))
}

pub(super) async fn complete(
    storage: &ProjectReads,
    query: &str,
) -> Option<(String, String, String)> {
    let app = storage.github_app.as_ref()?;
    let (state, code, id) = params(query)?;
    let client = var("GITHUB_APP_CLIENT_ID")?;
    let secret = var("GITHUB_APP_CLIENT_SECRET")?;
    sqlx::query_scalar::<_,bool>("DELETE FROM oauth_login_sessions WHERE session_id=$1 AND org_id='local' AND user_id='local' AND provider='github' AND kind='authorization-code' AND expires_at>now() AND pending=$2 RETURNING true")
        .bind(state).bind(json!({"client":client,"slug":app.slug})).fetch_optional(&storage.pool).await.ok()??;
    app.authorized_installation(&client, &secret, &code, id)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn github_oauth_rejects_ambiguous_or_incomplete_callbacks() {
        let query = format!("state={}&code=example&installation_id=37", random_uuid());
        assert_eq!(params(&query).map(|p| p.2), Some(37));
        for suffix in [
            "&code=other",
            "&error=denied",
            "&installation_id=99",
            "&state=bad",
        ] {
            assert!(params(&format!("{query}{suffix}")).is_none());
        }
        assert!(params("code=example&installation_id=37").is_none());
    }
}
