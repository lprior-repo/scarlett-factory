//! Resolve a session repository from the persisted local Factory card and links.

use std::borrow::Cow;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use crate::original::{self, Original};

use super::factory_projects::is_uuid;
use super::factory_work_item_parent::needs_legacy_card;
use super::{ProjectReads, native_json, plain_loopback_request};

const LOCAL: &str = "local";
const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";

// The route addresses the board placement, not the portable work item. The
// first origin (or first attached source if there is no origin) owns the signal.
const CARD: &str = "\
    SELECT w.id IS NOT NULL AS joined, b.metadata::jsonb -> 'repository' AS repository,
           b.metadata::jsonb -> 'repositoryChoice' AS repository_choice,
           s.metadata::jsonb AS source_metadata, s.url AS source_url,
           b.factory_project_id AS stored_project, b.board, b.stages ->> 0 AS stage,
           coalesce(s.source_type = 'pull-request', false) AS primary_pull_request,
           coalesce(s.integration_id = 'gitlab' OR
                    (s.integration_id = 'github' AND s.source_type <> 'dependabot-alert'), false)
               AS external_author,
           ($2::text IS NULL AND EXISTS (
               SELECT 1 FROM factory_work_item_sources a
               WHERE a.work_item_id = w.id::text AND a.source_type = 'pull-request'
           )) AS has_pull_request,
           (coalesce(s.metadata::jsonb -> 'authorTrusted', b.metadata::jsonb -> 'authorTrusted')
                IS NOT DISTINCT FROM 'true'::jsonb
            OR coalesce(s.metadata::jsonb -> 'factoryAuthored', b.metadata::jsonb -> 'factoryAuthored')
                IS NOT DISTINCT FROM 'true'::jsonb) AS trusted_author
    FROM factory_board_items b
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id
    LEFT JOIN LATERAL (
        SELECT metadata, url, integration_id, source_type FROM factory_work_item_sources
        WHERE work_item_id = w.id::text
        ORDER BY (role IS NOT DISTINCT FROM 'attached'), created_at, id LIMIT 1
    ) s ON true
    WHERE b.org_id = $1 AND ($2::text IS NULL OR b.factory_project_id = $2)
        AND b.id = $3::uuid";

// Provider selection counts links on owned connections even if their repository
// row is missing. The environment fallback uses all connections the provider
// lists, but resolves only repository rows owned by the org and provider.
const LINKS: &str = "\
    SELECT c.integration_id, ci.id IS NOT NULL AS owned_connection,
           pr.id::text AS id, r.external_id, r.slug,
           COALESCE(pr.in_environment, true) AS in_environment,
           COALESCE(pr.position, 0)::bigint AS position,
           floor(extract(epoch FROM pr.created_at) * 1000)::bigint AS created_ms
    FROM factory_project_source_control_connections c
    JOIN factory_project_repositories pr ON pr.connection_id = c.id::text
    LEFT JOIN source_control_installations ci ON ci.id::text = c.installation_id
        AND ci.org_id = $1 AND ci.integration_id = c.integration_id
    LEFT JOIN source_control_repositories r ON r.id::text = pr.repository_id AND EXISTS (
        SELECT 1 FROM source_control_installations ri WHERE ri.id::text = r.installation_id
            AND ri.org_id = $1 AND ri.integration_id = c.integration_id)
    WHERE c.factory_project_id = $2
        AND (c.integration_id = 'github' OR c.integration_id = ANY($3::text[]))";

#[derive(Default, sqlx::FromRow)]
struct Card {
    joined: bool,
    repository: Option<Value>,
    repository_choice: Option<Value>,
    source_metadata: Option<Value>,
    source_url: Option<String>,
    stored_project: Option<String>,
    board: Option<String>,
    stage: Option<String>,
    primary_pull_request: bool,
    external_author: bool,
    has_pull_request: bool,
    trusted_author: bool,
}

#[derive(sqlx::FromRow)]
struct Link {
    integration_id: String,
    owned_connection: bool,
    id: String,
    external_id: Option<String>,
    slug: Option<String>,
    in_environment: bool,
    position: i64,
    created_ms: i64,
}

enum Read {
    Native(StatusCode, Value),
    Delegate,
}

impl Read {
    fn error(status: StatusCode, message: &str) -> Self {
        Self::Native(status, json!({"error": message}))
    }
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET
        || !plain_loopback_request(&request)
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
            && !matches!(original, Original::Disabled)
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path((project, card))) = path else {
        // work-items.js:240-244 returns invalid work-item addresses as 404.
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Work item not found"}),
            request.headers(),
        );
    };
    match read(&storage.pool, &project, &card, storage.integrations).await {
        Ok(Read::Native(status, value)) => native_json(status, value, request.headers()),
        Ok(Read::Delegate) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native session repository lookup failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            )
        }
    }
}

async fn read(
    pool: &PgPool,
    project: &str,
    card: &str,
    integrations: &[&str],
) -> Result<Read, sqlx::Error> {
    let project_not_found = || Read::error(StatusCode::NOT_FOUND, "Project not found");
    let card_not_found = || Read::error(StatusCode::NOT_FOUND, "Work item not found");
    if !is_uuid(project) {
        return Ok(project_not_found());
    }
    let mut conn = pool.acquire().await?;
    if !sqlx::query_scalar::<_, bool>(PROJECT_EXISTS)
        .bind(LOCAL)
        .bind(project)
        .fetch_one(&mut *conn)
        .await?
    {
        return Ok(project_not_found());
    }
    if !is_uuid(card) {
        return Ok(card_not_found());
    }
    let Some(card_row) = sqlx::query_as::<_, Card>(CARD)
        .bind(LOCAL)
        .bind(project)
        .bind(card)
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(if needs_legacy_card(&mut conn, LOCAL, card).await? {
            Read::Delegate
        } else {
            card_not_found()
        });
    };
    if !card_row.joined {
        return Ok(Read::Delegate);
    }
    if integrations.is_empty() {
        return Ok(Read::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "factory_session_repository_unavailable",
        ));
    }
    let links = sqlx::query_as::<_, Link>(LINKS)
        .bind(LOCAL)
        .bind(project)
        .bind(integrations)
        .fetch_all(&mut *conn)
        .await?;
    // Once any integration registers this route, Factory always includes its
    // built-in GitHub storage partition, even without a configured GitHub token.
    let mut providers = links
        .iter()
        .filter(|link| link.owned_connection)
        .map(|link| link.integration_id.as_str());
    let Some(provider) = providers.next() else {
        return Ok(unlinked(
            "Factory project has no linked source-control repository.",
        ));
    };
    if providers.any(|other| other != provider) {
        return Ok(Read::Native(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error": "internal_error",
                "message": "Factory project has repositories linked through multiple source-control providers."
            }),
        ));
    }
    Ok(
        match resolve(&mut conn, &card_row, &links, provider).await? {
            Resolution::Resolved(link) => resolved(link),
            Resolution::Unlinked(hint) => unlinked(hint),
            Resolution::Ambiguous => environment(&links, provider),
            Resolution::Delegate => Read::Delegate,
        },
    )
}

pub(super) struct RunRejection {
    pub(super) code: &'static str,
    pub(super) message: String,
}

pub(super) enum RunTarget {
    Ready(Option<StoredRunCard>),
    Conflict(RunRejection),
    BoundRepositoryMissing,
    Delegate,
}

pub(super) struct StoredRunCard {
    pub(super) project: String,
    pub(super) board: Option<String>,
    pub(super) stage: Option<String>,
    pub(super) primary_pull_request: bool,
    pub(super) has_pull_request: bool,
    pub(super) externally_authored: bool,
}

// A manually started run is already filed under a source session. Unlike the
// picker, ambiguity keeps that link rather than choosing the environment's first.
pub(super) async fn run_target(
    conn: &mut PgConnection,
    project: &str,
    provider: &str,
    bound_link: &str,
    card_id: &str,
    new_card_metadata: Option<Value>,
) -> Result<RunTarget, sqlx::Error> {
    let card = sqlx::query_as::<_, Card>(CARD)
        .bind(LOCAL)
        .bind(None::<&str>)
        .bind(card_id)
        .fetch_optional(&mut *conn)
        .await?;
    let card = match card {
        Some(card) if card.joined => card,
        Some(_) => return Ok(RunTarget::Delegate),
        None if needs_legacy_card(conn, LOCAL, card_id).await? => return Ok(RunTarget::Delegate),
        None => Card {
            source_metadata: new_card_metadata,
            ..Card::default()
        },
    };
    let links = sqlx::query_as::<_, Link>(LINKS)
        .bind(LOCAL)
        .bind(project)
        .bind(&[provider][..])
        .fetch_all(&mut *conn)
        .await?;
    let bound_repository_exists = || {
        links.iter().any(|link| {
            link.id == bound_link
                && link.integration_id == provider
                && link.owned_connection
                && link.slug.is_some()
        })
    };
    match resolve(conn, &card, &links, provider).await? {
        Resolution::Unlinked(message) => {
            return Ok(RunTarget::Conflict(RunRejection {
                code: "repository_unlinked",
                message,
            }));
        }
        Resolution::Ambiguous if !bound_repository_exists() => {
            return Ok(RunTarget::Conflict(RunRejection {
                code: "repository_unlinked",
                message: "The existing session repository is not linked to this Factory.".into(),
            }));
        }
        Resolution::Resolved(link) if link.id != bound_link => {
            if let Some(rejection) = card.bound_link_rejection(bound_link, link) {
                return Ok(RunTarget::Conflict(rejection));
            }
            if !bound_repository_exists() {
                return Ok(RunTarget::BoundRepositoryMissing);
            }
        }
        Resolution::Delegate => return Ok(RunTarget::Delegate),
        _ => {}
    }
    Ok(RunTarget::Ready(card.stored_project.map(|project| {
        StoredRunCard {
            project,
            board: card.board,
            stage: card.stage,
            primary_pull_request: card.primary_pull_request,
            has_pull_request: card.has_pull_request,
            externally_authored: card.external_author && !card.trusted_author,
        }
    })))
}

impl Card {
    fn field(&self, key: &str) -> Option<&Value> {
        self.source_metadata
            .as_ref()
            .and_then(|value| value.get(key))
    }

    fn repository(&self) -> Option<&str> {
        self.field("repository")
            .or(self.repository.as_ref())
            .and_then(Value::as_str)
    }

    fn repository_chosen_by_run(&self, slug: &str) -> bool {
        self.repository() == Some(slug)
            && self
                .field("repositoryChoice")
                .or(self.repository_choice.as_ref())
                .and_then(|choice| choice.get("slug"))
                .and_then(Value::as_str)
                == Some(slug)
    }

    fn bound_link_rejection(&self, bound_link: &str, target: &Link) -> Option<RunRejection> {
        target
            .slug
            .as_deref()
            .filter(|slug| target.id != bound_link && !self.repository_chosen_by_run(slug))
            .map(|slug| RunRejection {
                code: "repository_mismatch",
                message: format!(
                    "This run session is bound to a different repository than {slug}."
                ),
            })
    }
}

enum Resolution<'a> {
    Resolved(&'a Link),
    Unlinked(String),
    Ambiguous,
    Delegate,
}

async fn resolve<'a>(
    conn: &mut PgConnection,
    card: &Card,
    links: &'a [Link],
    integration: &str,
) -> Result<Resolution<'a>, sqlx::Error> {
    let (key, other_key, other_label) = match integration {
        "github" => ("githubRepositoryId", "gitlabProjectId", "GitLab"),
        "gitlab" => ("gitlabProjectId", "githubRepositoryId", "GitHub"),
        _ => return Ok(Resolution::Delegate),
    };
    let repositories = links.iter().filter(|link| {
        link.integration_id == integration && link.owned_connection && link.slug.is_some()
    });
    let external = match card.field(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(Cow::Borrowed(id.as_str())),
        Some(Value::Number(id)) => id
            .as_f64()
            .map(|number| Cow::Owned(ryu_js::Buffer::new().format(number).to_owned())),
        Some(Value::Bool(value)) => Some(Cow::Borrowed(if *value { "true" } else { "false" })),
        Some(_) => return Ok(Resolution::Delegate),
    };
    if let Some(external) = external.as_deref() {
        if let Some(link) = pick_link(
            repositories
                .clone()
                .filter(|link| link.external_id.as_deref() == Some(external)),
        )
        .only()
        {
            return Ok(Resolution::Resolved(link));
        }
    } else if card.field(other_key).is_some_and(|value| !value.is_null()) {
        return Ok(Resolution::Unlinked(format!(
            "This card comes from {other_label}, and no {other_label} repository is linked to this Factory."
        )));
    }
    if let Some(slug) = card.repository().filter(|slug| !slug.is_empty()) {
        return Ok(match_slug(repositories, slug, "Repository"));
    }
    if let Some(external) = external {
        return Ok(Resolution::Unlinked(
            match card
                .source_url
                .as_deref()
                .and_then(repository_name_from_url)
            {
                Some(name) => format!("Repository {name} is not linked to this Factory."),
                None => {
                    format!("Source-control repository {external} is not linked to this Factory.")
                }
            },
        ));
    }
    if let Some(project) = card
        .field("linearProjectId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        let mapped = sqlx::query_scalar::<_, Option<Value>>(
            "SELECT config::jsonb -> 'linear' -> 'repositoryByLinearProject' -> $2::text \
             FROM intake_org_settings WHERE org_id = $1",
        )
        .bind(LOCAL)
        .bind(project)
        .fetch_optional(conn)
        .await?
        .flatten();
        match mapped {
            Some(Value::String(slug)) if !slug.is_empty() => {
                return Ok(match_slug(repositories, &slug, "Mapped repository"));
            }
            None | Some(Value::String(_) | Value::Null | Value::Bool(false)) => {}
            Some(_) => return Ok(Resolution::Delegate),
        }
    }
    let Some(first) = repositories.clone().next() else {
        return Ok(Resolution::Unlinked(
            "This Factory has no linked source-control repositories.".into(),
        ));
    };
    if repositories.clone().all(|link| link.slug == first.slug) {
        return Ok(pick_link(repositories).resolve());
    }
    Ok(Resolution::Ambiguous)
}

fn match_slug<'a>(
    repositories: impl Iterator<Item = &'a Link>,
    slug: &str,
    label: &str,
) -> Resolution<'a> {
    match pick_link(repositories.filter(|link| link.slug.as_deref() == Some(slug))) {
        Pick::Missing => {
            Resolution::Unlinked(format!("{label} {slug} is not linked to this Factory."))
        }
        pick => pick.resolve(),
    }
}

enum Pick<'a> {
    Missing,
    Found(&'a Link),
    Unordered,
}

impl<'a> Pick<'a> {
    fn only(self) -> Option<&'a Link> {
        match self {
            Self::Found(link) => Some(link),
            _ => None,
        }
    }

    fn resolve(self) -> Resolution<'a> {
        self.only()
            .map_or(Resolution::Delegate, Resolution::Resolved)
    }
}

fn pick_link<'a>(mut matches: impl Iterator<Item = &'a Link>) -> Pick<'a> {
    let Some(first) = matches.next() else {
        return Pick::Missing;
    };
    let Some(second) = matches.next() else {
        return Pick::Found(first);
    };
    let mut environment = [first, second]
        .into_iter()
        .chain(matches)
        .filter(|link| link.in_environment);
    match (environment.next(), environment.next()) {
        (Some(link), None) => Pick::Found(link),
        // The original falls back to the first storage row for slug selection,
        // but the per-connection storage queries do not define that order.
        _ => Pick::Unordered,
    }
}

fn environment(links: &[Link], integration: &str) -> Read {
    let candidates = links.iter().filter(|link| {
        link.integration_id == integration && link.in_environment && link.slug.is_some()
    });
    let order = |link: &Link| (link.position, link.created_ms);
    let Some(primary) = candidates.clone().min_by_key(|link| order(link)) else {
        return unlinked("None of the repositories linked to this Factory is in its environment.");
    };
    if candidates
        .filter(|link| order(link) == order(primary))
        .nth(1)
        .is_some()
    {
        return Read::Delegate;
    }
    resolved(primary)
}

fn repository_name_from_url(url: &str) -> Option<&str> {
    let (host, path) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?
        .split_once('/')?;
    if host.is_empty() {
        return None;
    }
    let end = path
        .find(['\n', '\r', '\u{2028}', '\u{2029}'])
        .unwrap_or(path.len());
    for (start, _) in path[..end]
        .match_indices('/')
        .filter(|(start, _)| *start != 0)
    {
        let repository = &path[..start];
        let Some((kind, rest)) = path[start + 1..].split_once('/') else {
            break;
        };
        if !matches!(kind, "issues" | "pull" | "merge_requests") {
            continue;
        }
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits != 0 && matches!(rest.as_bytes().get(digits), None | Some(b'/' | b'?' | b'#')) {
            return Some(
                repository
                    .strip_suffix("/-")
                    .filter(|repository| !repository.is_empty())
                    .unwrap_or(repository),
            );
        }
    }
    None
}

fn resolved(link: &Link) -> Read {
    Read::Native(
        StatusCode::OK,
        json!({"status": "resolved", "projectRepositoryId": link.id, "slug": link.slug}),
    )
}

fn unlinked(hint: impl Into<Value>) -> Read {
    Read::Native(
        StatusCode::OK,
        json!({"status": "unlinked", "hint": hint.into()}),
    )
}

#[cfg(test)]
mod tests {
    use super::{Card, Link, repository_name_from_url};
    use serde_json::json;

    #[test]
    fn existing_session_keeps_its_link_for_a_repository_chosen_by_a_run() {
        let beta = Link {
            integration_id: "github".into(),
            owned_connection: true,
            id: "beta-link".into(),
            external_id: Some("5002".into()),
            slug: Some("acme/beta".into()),
            in_environment: true,
            position: 2,
            created_ms: 0,
        };
        let mut card = Card {
            joined: true,
            repository: Some(json!("acme/beta")),
            repository_choice: Some(json!({"slug":"acme/beta"})),
            ..Card::default()
        };

        // An existing session on alpha can keep working on a card that another
        // run chose to file under beta.
        assert!(card.bound_link_rejection("alpha-link", &beta).is_none());

        // A stale choice for a different repository does not grant that exception.
        card.repository_choice = Some(json!({"slug":"acme/gamma"}));
        let rejection = card.bound_link_rejection("alpha-link", &beta);
        assert_eq!(
            rejection.as_ref().map(|v| v.code),
            Some("repository_mismatch")
        );
        assert_eq!(
            rejection.as_ref().map(|v| v.message.as_str()),
            Some("This run session is bound to a different repository than acme/beta.")
        );
        assert!(card.bound_link_rejection("beta-link", &beta).is_none());
    }

    #[test]
    fn provider_item_urls_preserve_repository_paths() {
        for (url, expected) in [
            (
                "https://fixture.invalid/group/sub/repo/-/merge_requests/42?tab=diff",
                Some("group/sub/repo"),
            ),
            (
                "http://fixture.invalid/org/issues/repo/issues/7#comment",
                Some("org/issues/repo"),
            ),
            (
                "https://fixture.invalid/org/repo/pull/2/files",
                Some("org/repo"),
            ),
            ("https://fixture.invalid/org/repo/issues/2abc", None),
            ("ftp://fixture.invalid/org/repo/issues/2", None),
            ("https://fixture.invalid/org/\nrepo/issues/2", None),
        ] {
            assert_eq!(repository_name_from_url(url), expected, "{url}");
        }
    }
}
