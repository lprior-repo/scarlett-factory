//! Read an existing card or intake decision without changing placement or history.
use axum::http::StatusCode;
use factory_github::intake_lookup::lookup_github_intake;
use futures_util::TryStreamExt;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row, postgres::PgRow};

use super::factory_intake_dry_sample::{RECENT_DECISIONS, decision_facts};
use super::factory_intake_order_compare::ArrivalBoard;
use super::factory_intake_route_edit_input::ItemKey;
use super::factory_intake_sample::{
    CARD_SQL, SOURCED_SQL, SampleError, boardless_pull_request, card_rule_facts,
    card_wire_for_facts, check_scope,
};
use super::factory_js_text::is_whitespace;
use super::github_collaborator::GithubAppAuth;
use super::github_intake_ports::GithubIntake;

pub(super) type Refusal = (StatusCode, &'static str, &'static str);
const MISSING: Refusal = (
    StatusCode::NOT_FOUND,
    "intake_item_not_found",
    "No such item in this project.",
);
const NEEDS_CARD: Refusal = (
    StatusCode::UNPROCESSABLE_ENTITY,
    "intake_event_needs_card",
    "Only a card moves on an event; pick one of the project's cards.",
);
const UNSUPPORTED: Refusal = (
    StatusCode::UNPROCESSABLE_ENTITY,
    "intake_url_unsupported",
    "Paste a GitHub or GitLab issue or pull request URL, or pick a recent item.",
);
const PROVIDER_UNAVAILABLE: Refusal = (
    StatusCode::NOT_IMPLEMENTED,
    "native_route_unavailable",
    "Native provider lookup is unavailable.",
);

const NOT_LINKED: Refusal = (
    StatusCode::UNPROCESSABLE_ENTITY,
    "not_linked",
    "That item belongs to a repository or team this project isn't linked to.",
);
const NOT_FOUND_ITEM: Refusal = (
    StatusCode::NOT_FOUND,
    "intake_item_not_found",
    "The provider has no such item, or it couldn't be read.",
);

pub(super) struct Item {
    pub(super) id: Option<String>,
    pub(super) title: String,
    pub(super) url: Option<String>,
    pub(super) facts: Map<String, Value>,
    pub(super) current: Option<Current>,
}

pub(super) struct Current {
    pub(super) board: String,
    pub(super) phase: Option<String>,
    pub(super) route: Option<String>,
    pub(super) carries_pull_request: bool,
}

pub(super) struct Catalog<'a> {
    pub(super) boards: &'a [ArrivalBoard],
    pub(super) keeps_review: bool,
    pub(super) integrations: &'a [&'a str],
    pub(super) github: Option<&'a GithubAppAuth>,
}

pub(super) async fn resolve(
    pool: &PgPool,
    org: &str,
    project: &str,
    catalog: Catalog<'_>,
    item: ItemKey<'_>,
    event: bool,
) -> Result<Result<Item, Refusal>, SampleError> {
    let raw_url = match item {
        ItemKey::Url(url) => url,
        ItemKey::Id(id) => {
            if let Some(row) = sqlx::query(CARD_SQL)
                .bind(org)
                .bind(project)
                .bind(id)
                .fetch_optional(pool)
                .await?
            {
                return Ok(Ok(card(&row, catalog.keeps_review)?));
            }
            let row = sqlx::query(
                "SELECT id::text AS id, title, url, arrival FROM factory_intake_decisions \
             WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid",
            )
            .bind(org)
            .bind(project)
            .bind(id)
            .fetch_optional(pool)
            .await?;
            return decision(pool, org, project, &catalog, row, event).await;
        }
    };
    let url = url_identity(raw_url);
    check_scope(pool, org, project).await?;
    let mut rows = sqlx::query(SOURCED_SQL).bind(org).bind(project).fetch(pool);
    while let Some(row) = rows.try_next().await? {
        let sources: Value = row.try_get("sources")?;
        let sources = sources.as_array().ok_or(SampleError::Shape)?;
        if sources
            .iter()
            .any(|source| same_url(source["url"].as_str(), &url))
        {
            return Ok(Ok(project_card(&row, sources, catalog.keeps_review)?));
        }
    }
    if event {
        return Ok(Err(NEEDS_CARD));
    }
    // Provider lookups run before saved decisions, as the original intake check does.
    let github = if catalog.integrations.contains(&"github") {
        let ports = GithubIntake {
            pool,
            auth: catalog.github,
        };
        lookup_github_intake(&ports, org, project, raw_url)
            .await
            .map_err(|failure| SampleError::GitHubLookup(failure.0))?
    } else {
        None
    };
    if let Some(found) = github.as_ref().filter(|found| found["status"] == "found") {
        return Ok(Ok(fetched(found)?));
    }
    // GitLab item reads are not native yet; GitHub reads ran above.
    if item_providers(raw_url)
        .into_iter()
        .flatten()
        .any(|provider| provider != "github" && catalog.integrations.contains(&provider))
    {
        return Ok(Err(PROVIDER_UNAVAILABLE));
    }
    let mut records = sqlx::query(RECENT_DECISIONS)
        .bind(org)
        .bind(project)
        .fetch(pool);
    while let Some(row) = records.try_next().await? {
        let stored: Option<&str> = row.try_get("url")?;
        if same_url(stored, &url)
            && let Some(arrival) = arrival(&row)?
        {
            drop(records);
            return Ok(Ok(decision_item(
                pool, org, project, &catalog, &row, &arrival,
            )
            .await?));
        }
    }
    let status = github.as_ref().and_then(|found| found["status"].as_str());
    Ok(Err(match status {
        Some("not_linked") => NOT_LINKED,
        Some("not_found") => NOT_FOUND_ITEM,
        _ => UNSUPPORTED,
    }))
}

fn fetched(found: &Value) -> Result<Item, SampleError> {
    Ok(Item {
        id: None,
        title: found["title"].as_str().unwrap_or_default().to_owned(),
        url: found["url"].as_str().map(str::to_owned),
        facts: found["facts"]
            .as_object()
            .ok_or(SampleError::Shape)?
            .clone(),
        current: None,
    })
}

fn card(row: &PgRow, keeps_review: bool) -> Result<Item, SampleError> {
    let sources: Value = row.try_get("sources")?;
    project_card(
        row,
        sources.as_array().ok_or(SampleError::Shape)?,
        keeps_review,
    )
}

fn project_card(row: &PgRow, sources: &[Value], keeps_review: bool) -> Result<Item, SampleError> {
    let stored: Value = row.try_get("board")?;
    let work: Value = row.try_get("work")?;
    let card = card_wire_for_facts(&stored, &work, sources)?;
    let raw_board = stored["board"].as_str();
    let aliased = (raw_board == Some("review") && !keeps_review)
        || boardless_pull_request(raw_board, sources);
    let board = if aliased {
        "work"
    } else {
        raw_board.unwrap_or("work")
    };
    let phase = match stored["stages"]
        .as_array()
        .ok_or(SampleError::Shape)?
        .as_slice()
    {
        [phase] => {
            let phase = phase.as_str().ok_or(SampleError::Shape)?;
            Some(
                if aliased && phase == "review" {
                    "pr-review"
                } else {
                    phase
                }
                .to_owned(),
            )
        }
        _ => None,
    };
    Ok(Item {
        id: Some(card["id"].as_str().ok_or(SampleError::Shape)?.to_owned()),
        title: card["title"].as_str().ok_or(SampleError::Shape)?.to_owned(),
        url: card["externalSource"]["url"].as_str().map(str::to_owned),
        facts: card_rule_facts(&card)?,
        current: Some(Current {
            board: board.to_owned(),
            phase,
            route: card["metadata"]["intakeRouteId"]
                .as_str()
                .map(str::to_owned),
            carries_pull_request: sources
                .iter()
                .any(|source| source["source_type"] == "pull-request"),
        }),
    })
}

fn arrival(row: &PgRow) -> Result<Option<Value>, sqlx::Error> {
    Ok(row
        .try_get::<Option<Value>, _>("arrival")?
        .filter(|value| !value.is_null()))
}

async fn decision(
    pool: &PgPool,
    org: &str,
    project: &str,
    catalog: &Catalog<'_>,
    row: Option<PgRow>,
    event: bool,
) -> Result<Result<Item, Refusal>, SampleError> {
    let Some(row) = row else {
        return Ok(Err(MISSING));
    };
    let Some(arrival) = arrival(&row)? else {
        return Ok(Err(MISSING));
    };
    if event {
        return Ok(Err(NEEDS_CARD));
    }
    Ok(Ok(decision_item(
        pool, org, project, catalog, &row, &arrival,
    )
    .await?))
}

async fn decision_item(
    pool: &PgPool,
    org: &str,
    project: &str,
    catalog: &Catalog<'_>,
    row: &PgRow,
    arrival: &Value,
) -> Result<Item, SampleError> {
    Ok(Item {
        id: Some(row.try_get("id")?),
        title: row.try_get("title")?,
        url: row.try_get("url")?,
        facts: decision_facts(
            pool,
            org,
            project,
            arrival,
            catalog.boards,
            catalog.keeps_review,
        )
        .await?,
        current: None,
    })
}

fn same_url(stored: Option<&str>, expected: &str) -> bool {
    stored.is_some_and(|value| url_identity(value) == expected)
}

fn url_identity(value: &str) -> String {
    let value = value.trim_matches(is_whitespace);
    if let Some((scheme, suffix)) = value.split_once("://")
        && ["http", "https"]
            .iter()
            .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
        && let Some((host, path)) = suffix.split_once('/')
        && !host.is_empty()
    {
        let host = host
            .get(..4)
            .filter(|prefix| prefix.eq_ignore_ascii_case("www."))
            .and_then(|_| host.get(4..))
            .filter(|host| !host.is_empty())
            .unwrap_or(host);
        for (index, character) in path.char_indices() {
            if matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                break;
            }
            if character == '/'
                && index > 0
                && let Some((family, number)) = item_suffix(&path[index + 1..])
            {
                return format!("{host}/{}/{family}/{number}", &path[..index]).to_lowercase();
            }
        }
    }
    value.trim_end_matches('/').to_lowercase()
}

fn item_suffix(value: &str) -> Option<(&'static str, &str)> {
    let gitlab = value.starts_with("-/");
    let (kind, number) = value.strip_prefix("-/").unwrap_or(value).split_once('/')?;
    let merge = kind.eq_ignore_ascii_case("merge_requests");
    if !merge
        && !["issues", "pull", "pulls", "work_items"]
            .iter()
            .any(|allowed| kind.eq_ignore_ascii_case(allowed))
    {
        return None;
    }
    let digits = number.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0
        || !number
            .as_bytes()
            .get(digits)
            .is_none_or(|c| matches!(c, b'/' | b'?' | b'#'))
    {
        return None;
    }
    let family = match (gitlab, merge) {
        (false, _) => "item",
        (true, true) => "merge_request",
        (true, false) => "issue",
    };
    Some((family, &number[..digits]))
}

/// The providers whose item regex matches this URL. Each configured provider's lookup tests its
/// own regex, so a URL can need a lookup from either; only a configured one performs it.
fn item_providers(raw: &str) -> [Option<&'static str>; 2] {
    let Some((scheme, suffix)) = raw.trim_matches(is_whitespace).split_once("://") else {
        return [None, None];
    };
    let Some((host, path)) = suffix.split_once('/') else {
        return [None, None];
    };
    if !["http", "https"]
        .iter()
        .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
    {
        return [None, None];
    }
    let segments = path.split('/').collect::<Vec<_>>();
    let github_host = host.eq_ignore_ascii_case("github.com")
        || host
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
            && host
                .get(4..)
                .is_some_and(|rest| rest.eq_ignore_ascii_case("github.com"));
    let github_item = github_host
        && matches!(
            segments.as_slice(),
            [owner, repo, kind, number, ..]
                if !owner.is_empty()
                    && !repo.is_empty()
                    && (kind.eq_ignore_ascii_case("issues") || kind.eq_ignore_ascii_case("pull"))
                    && item_number(number)
        );
    // The original's GitLab item regex accepts any host, github.com included.
    let gitlab_item = segments.windows(4).any(|window| {
        !window[0].is_empty()
            && window[1] == "-"
            && ["issues", "work_items", "merge_requests"]
                .iter()
                .any(|allowed| window[2].eq_ignore_ascii_case(allowed))
            && item_number(window[3])
    });
    [
        github_item.then_some("github"),
        gitlab_item.then_some("gitlab"),
    ]
}

/// Leading digits that end the segment or continue with a query, fragment, or path separator.
fn item_number(segment: &str) -> bool {
    let digits = segment.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0
        && segment
            .as_bytes()
            .get(digits)
            .is_none_or(|c| matches!(c, b'?' | b'#'))
}

#[cfg(test)]
mod tests {
    use super::item_providers;

    #[test]
    fn github_item_urls_need_the_github_lookup() {
        assert_eq!(
            item_providers("https://github.com/acme/app/issues/7"),
            [Some("github"), None]
        );
        assert_eq!(
            item_providers("https://WWW.GitHub.com/acme/app/pull/12"),
            [Some("github"), None]
        );
    }

    #[test]
    fn github_host_with_gitlab_item_path_can_need_the_gitlab_lookup() {
        // The original's GitLab item regex matches any host, so a GitLab-only setup still looks
        // this URL up even though it also has the GitHub item shape.
        assert_eq!(
            item_providers("https://github.com/group/-/issues/7"),
            [Some("github"), Some("gitlab")]
        );
        assert_eq!(
            item_providers("https://github.com/group/app/-/merge_requests/3?x=1"),
            [None, Some("gitlab")]
        );
    }

    #[test]
    fn urls_matching_no_provider_pattern_need_no_lookup() {
        assert_eq!(
            item_providers("https://github.com/acme/app/wiki/7"),
            [None, None]
        );
        assert_eq!(
            item_providers("ftp://gitlab.example/g/-/issues/1"),
            [None, None]
        );
        assert_eq!(
            item_providers("https://gitlab.example/g/-/issues/x1"),
            [None, None]
        );
    }
}
