use std::borrow::Cow;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::factory_metrics_storage::SplitWindow;
use super::factory_projects::is_uuid;
use super::factory_work_item_parent::needs_legacy_card;
use super::factory_work_item_split_migration::copy_legacy_card_owned;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";

const CARD: &str = "\
    SELECT w.id IS NOT NULL AS joined, b.work_item_id, b.metadata::jsonb -> 'repository' AS repository,
           b.metadata::jsonb -> 'repositoryChoice' AS repository_choice,
           s.metadata::jsonb AS source_metadata, s.url AS source_url,
           jsonb_build_object('integrationId', s.integration_id, 'type', s.source_type) AS branch_source,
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
                IS NOT DISTINCT FROM 'true'::jsonb) AS trusted_author,
           CASE WHEN b.metadata IS NULL AND s.metadata IS NULL THEN NULL
                ELSE coalesce(b.metadata::jsonb, '{}'::jsonb) || coalesce(s.metadata::jsonb, '{}'::jsonb)
           END AS merged_metadata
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

pub(super) async fn resource_can_be_shared(
    conn: &mut PgConnection,
    org: &str,
    project: Option<&str>,
    item: &str,
) -> sqlx::Result<Option<bool>> {
    if !is_uuid(item) {
        return Ok(Some(false));
    }
    let Some(project) = project else {
        return Ok(None);
    };
    if !needs_legacy_card(conn, org, item).await? {
        let card = sqlx::query_as::<_, Card>(CARD)
            .bind(org)
            .bind(project)
            .bind(item)
            .fetch_optional(conn)
            .await?;
        return Ok(Some(card.is_some_and(card_can_be_shared)));
    }
    let legacy = load_legacy_card(conn, org, project, item).await?;
    Ok(Some(legacy.is_some_and(card_can_be_shared)))
}

fn card_can_be_shared(card: Card) -> bool {
    card.joined && !card.primary_pull_request && (!card.external_author || card.trusted_author)
}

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
const LEGACY_CARD: &str = "\
    SELECT metadata::jsonb AS metadata,
           external_source::jsonb ->> 'url' AS source_url,
           external_source::jsonb ->> 'integrationId' AS integration_id,
           external_source::jsonb ->> 'type' AS source_type
    FROM work_items WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid";

#[derive(Default, sqlx::FromRow)]
struct Card {
    joined: bool,
    work_item_id: Option<String>,
    repository: Option<Value>,
    repository_choice: Option<Value>,
    source_metadata: Option<Value>,
    branch_source: Option<Value>,
    source_url: Option<String>,
    stored_project: Option<String>,
    board: Option<String>,
    stage: Option<String>,
    primary_pull_request: bool,
    external_author: bool,
    has_pull_request: bool,
    trusted_author: bool,
    merged_metadata: Option<Value>,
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
#[derive(sqlx::FromRow)]
struct LegacyCard {
    metadata: Option<Value>,
    source_url: Option<String>,
    integration_id: Option<String>,
    source_type: Option<String>,
}

enum Read {
    Native(StatusCode, Value),
}
impl Read {
    fn error(status: StatusCode, message: &str) -> Self {
        Self::Native(status, json!({"error": message}))
    }
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path((project, card))) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Work item not found"}),
            request.headers(),
        );
    };
    match read(&storage, &project, &card).await {
        Ok(Read::Native(status, value)) => native_json(status, value, request.headers()),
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

async fn read(storage: &ProjectReads, project: &str, card: &str) -> Result<Read, sqlx::Error> {
    let pool = &storage.pool;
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
    let stored = sqlx::query_as::<_, Card>(CARD)
        .bind(LOCAL)
        .bind(project)
        .bind(card)
        .fetch_optional(&mut *conn)
        .await?;
    let card_row = match stored {
        Some(row) if row.joined => row,
        Some(_) => {
            return Ok(Read::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
            ));
        }
        None if needs_legacy_card(&mut conn, LOCAL, card).await? => {
            let Some(legacy) = load_legacy_card(&mut conn, LOCAL, project, card).await? else {
                return Ok(card_not_found());
            };
            legacy
        }
        None => return Ok(card_not_found()),
    };
    if !storage.session_repository_registered {
        return Ok(Read::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "factory_session_repository_unavailable",
        ));
    }
    let links = sqlx::query_as::<_, Link>(LINKS)
        .bind(LOCAL)
        .bind(project)
        .bind(storage.integrations)
        .fetch_all(&mut *conn)
        .await?;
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
        },
    )
}

async fn load_legacy_card(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
    card: &str,
) -> Result<Option<Card>, sqlx::Error> {
    sqlx::query_as::<_, LegacyCard>(LEGACY_CARD)
        .bind(org)
        .bind(project)
        .bind(card)
        .fetch_optional(&mut *conn)
        .await
        .map(|legacy| legacy.map(Card::from_legacy))
}

impl Card {
    fn from_legacy(legacy: LegacyCard) -> Self {
        let repository = legacy
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get("repository"))
            .cloned();
        let repository_choice = legacy
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get("repositoryChoice"))
            .cloned();
        let trusted_author = legacy.metadata.as_ref().is_some_and(|metadata| {
            metadata.get("authorTrusted").and_then(Value::as_bool) == Some(true)
                || metadata.get("factoryAuthored").and_then(Value::as_bool) == Some(true)
        });
        Self {
            joined: true,
            work_item_id: None,
            repository,
            repository_choice,
            source_metadata: legacy.metadata.clone(),
            branch_source: None,
            source_url: legacy.source_url,
            stored_project: None,
            board: None,
            stage: None,
            primary_pull_request: legacy.source_type.as_deref() == Some("pull-request"),
            external_author: legacy.integration_id.as_deref() == Some("gitlab")
                || legacy.integration_id.as_deref() == Some("github")
                    && legacy.source_type.as_deref() != Some("dependabot-alert"),
            has_pull_request: false,
            trusted_author,
            merged_metadata: legacy.metadata.clone(),
        }
    }
}
pub(super) struct RunRejection {
    pub(super) code: &'static str,
    pub(super) message: String,
}

pub(super) enum RunTarget {
    Ready(Box<RunCard>),
    Conflict(RunRejection),
    BoundRepositoryMissing,
    Legacy,
    Orphan(Option<String>),
}

pub(super) struct RunCard {
    pub(super) stored: Option<StoredRunCard>,
    pub(super) repository: RunRepository,
}

pub(super) struct RunRepository {
    pub(super) slug: String,
    pub(super) own_slug: String,
    pub(super) unnamed: Option<Vec<String>>,
}

impl RunRepository {
    pub(super) fn instruction(&self) -> String {
        if self.slug.is_empty() && self.own_slug.is_empty() {
            return "No repository is linked to this card. Work only in the local sandbox and do not use source-control tools.".to_owned();
        }
        let own = &self.own_slug;
        if let Some(repositories) = &self.unnamed {
            return format!(
                "This card names no repository. This session's sandbox holds {}. Before editing files, determine from the card which of them it belongs to and work in that repository's checkout; pass it as `repository` to the source_control_* tools (they default to {own}). The first push or change request records it on the card. If the card belongs to none of them, stop and say so.",
                repositories.join(", ")
            );
        }
        let slug = &self.slug;
        let elsewhere = if slug == own {
            String::new()
        } else {
            format!(
                " This session is filed under {own}, so pass `repository: {slug}` to the source_control_* tools."
            )
        };
        format!(
            "Target repository: {slug}. Before editing files or creating a pull request, verify this session's checkout matches the target repository.{elsewhere}"
        )
    }
}

async fn load_run_card(
    conn: &mut PgConnection,
    window: &SplitWindow,
    item: &str,
) -> Result<Option<Card>, sqlx::Error> {
    let lookup = || {
        sqlx::query_as::<_, Card>(CARD)
            .bind(LOCAL)
            .bind(None::<&str>)
            .bind(item)
    };
    let card = lookup().fetch_optional(&mut *conn).await?;
    if card.is_some() || !needs_legacy_card(conn, LOCAL, item).await? {
        return Ok(card);
    }
    copy_legacy_card_owned(conn, window, LOCAL, item).await?;
    lookup().fetch_optional(conn).await
}

fn ready(card: Card, repository: RunRepository) -> RunTarget {
    RunTarget::Ready(Box::new(RunCard {
        stored: card.stored_project.map(|project| StoredRunCard {
            project,
            board: card.board,
            stage: card.stage,
            primary_pull_request: card.primary_pull_request,
            has_pull_request: card.has_pull_request,
            externally_authored: card.external_author && !card.trusted_author,
            branch_source: card.branch_source,
            metadata: card.merged_metadata,
        }),
        repository,
    }))
}

pub(super) async fn local_run_target(
    conn: &mut PgConnection,
    window: &SplitWindow,
    project: &str,
    item: &str,
) -> Result<RunTarget, sqlx::Error> {
    let card = load_run_card(conn, window, item).await?;
    let Some(card) =
        card.filter(|card| card.joined && card.stored_project.as_deref() == Some(project))
    else {
        return Ok(RunTarget::Orphan(None));
    };
    if card
        .repository
        .as_ref()
        .is_some_and(|value| !value.is_null())
        || card
            .repository_choice
            .as_ref()
            .is_some_and(|value| !value.is_null())
    {
        return Ok(RunTarget::Conflict(RunRejection {
            code: "repository_unlinked",
            message: "This work item names a repository, but the Factory project has no linked repository.".into(),
        }));
    }
    Ok(ready(
        card,
        RunRepository {
            slug: String::new(),
            own_slug: String::new(),
            unnamed: None,
        },
    ))
}

pub(super) struct StoredRunCard {
    pub(super) project: String,
    pub(super) board: Option<String>,
    pub(super) stage: Option<String>,
    pub(super) primary_pull_request: bool,
    pub(super) has_pull_request: bool,
    pub(super) externally_authored: bool,
    pub(super) branch_source: Option<Value>,
    pub(super) metadata: Option<Value>,
}

pub(super) struct CardSeed<'a> {
    pub(super) id: &'a str,
    pub(super) metadata: Option<&'a Value>,
    pub(super) copy_attempted: bool,
}

pub(super) async fn run_target(
    conn: &mut PgConnection,
    window: &SplitWindow,
    project: &str,
    provider: &str,
    bound_link: &str,
    seed: CardSeed<'_>,
) -> Result<RunTarget, sqlx::Error> {
    let card = load_run_card(conn, window, seed.id).await?;
    let card = match card {
        Some(card) if card.joined => card,
        Some(card) => {
            let missing = card
                .work_item_id
                .filter(|_| card.stored_project.as_deref() == Some(project));
            return Ok(RunTarget::Orphan(missing));
        }
        None if !seed.copy_attempted && needs_legacy_card(conn, LOCAL, seed.id).await? => {
            return Ok(RunTarget::Legacy);
        }
        None => Card {
            source_metadata: seed.metadata.cloned(),
            ..Card::default()
        },
    };
    let links = sqlx::query_as::<_, Link>(LINKS)
        .bind(LOCAL)
        .bind(project)
        .bind(&[provider][..])
        .fetch_all(&mut *conn)
        .await?;
    let bound_slug = links
        .iter()
        .find(|link| {
            link.id == bound_link
                && link.integration_id == provider
                && link.owned_connection
                && link.slug.is_some()
        })
        .and_then(|link| link.slug.clone());
    let repository = match resolve(conn, &card, &links, provider).await? {
        Resolution::Unlinked(message) => {
            return Ok(RunTarget::Conflict(RunRejection {
                code: "repository_unlinked",
                message,
            }));
        }
        Resolution::Ambiguous => {
            let Some(slug) = bound_slug else {
                return Ok(RunTarget::Conflict(RunRejection {
                    code: "repository_unlinked",
                    message: "The existing session repository is not linked to this Factory."
                        .into(),
                }));
            };
            RunRepository {
                own_slug: slug.clone(),
                slug,
                unnamed: Some(environment_slugs(&links, provider)),
            }
        }
        Resolution::Resolved(link) if link.id != bound_link => {
            if let Some(rejection) = card.bound_link_rejection(bound_link, link) {
                return Ok(RunTarget::Conflict(rejection));
            }
            let Some(own_slug) = bound_slug else {
                return Ok(RunTarget::BoundRepositoryMissing);
            };
            RunRepository {
                slug: link.slug.clone().unwrap_or_default(),
                own_slug,
                unnamed: None,
            }
        }
        Resolution::Resolved(link) => {
            let slug = link.slug.clone().unwrap_or_default();
            RunRepository {
                own_slug: slug.clone(),
                slug,
                unnamed: None,
            }
        }
    };
    Ok(ready(card, repository))
}

fn environment_slugs(links: &[Link], integration: &str) -> Vec<String> {
    let mut candidates = links
        .iter()
        .filter(|link| link.integration_id == integration && link.in_environment)
        .filter_map(|link| Some((link.position, link.created_ms, link.slug.clone()?)))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|(position, created_ms, _)| (*position, *created_ms));
    candidates.into_iter().map(|(_, _, slug)| slug).collect()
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
}

async fn resolve<'a>(
    conn: &mut PgConnection,
    card: &Card,
    links: &'a [Link],
    integration: &str,
) -> Result<Resolution<'a>, sqlx::Error> {
    let key = match integration {
        "github" => Some("githubRepositoryId"),
        "gitlab" => Some("gitlabProjectId"),
        _ => None,
    };
    let repositories = links.iter().filter(|link| {
        link.integration_id == integration && link.owned_connection && link.slug.is_some()
    });
    let external = key
        .and_then(|key| card.field(key))
        .and_then(|value| match value {
            Value::Null => None,
            Value::String(id) => Some(Cow::Borrowed(id.as_str())),
            Value::Number(id) => id
                .as_f64()
                .map(|number| Cow::Owned(ryu_js::Buffer::new().format(number).to_owned())),
            Value::Bool(value) => Some(Cow::Borrowed(if *value { "true" } else { "false" })),
            value => Some(Cow::Owned(js_string(value))),
        });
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
    } else if let Some(other_label) = other_provider_label(card, integration) {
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
        if let Some(mapped) = mapped.filter(js_truthy) {
            let slug = js_string(&mapped);
            return Ok(match_slug(repositories, &slug, "Mapped repository"));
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
fn other_provider_label(card: &Card, integration: &str) -> Option<&'static str> {
    [
        ("github", "githubRepositoryId", "GitHub"),
        ("gitlab", "gitlabProjectId", "GitLab"),
    ]
    .into_iter()
    .find(|(provider, key, _)| {
        *provider != integration && card.field(key).is_some_and(|value| !value.is_null())
    })
    .map(|(_, _, label)| label)
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.as_f64().map_or_else(
            || value.to_string(),
            |number| ryu_js::Buffer::new().format(number).to_owned(),
        ),
        Value::String(value) => value.clone(),
        Value::Array(values) => values
            .iter()
            .map(|value| {
                if value.is_null() {
                    String::new()
                } else {
                    js_string(value)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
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
    Unordered(&'a Link),
}

impl<'a> Pick<'a> {
    fn only(self) -> Option<&'a Link> {
        match self {
            Self::Found(link) => Some(link),
            Self::Missing | Self::Unordered(_) => None,
        }
    }

    fn resolve(self) -> Resolution<'a> {
        match self {
            Self::Missing => Resolution::Ambiguous,
            Self::Found(link) | Self::Unordered(link) => Resolution::Resolved(link),
        }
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
        _ => Pick::Unordered(first),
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
    use super::{Card, LegacyCard, Link, repository_name_from_url};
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

        assert!(card.bound_link_rejection("alpha-link", &beta).is_none());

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
    #[test]
    fn legacy_card_source_and_repository_metadata_survive_native_projection() {
        let card = Card::from_legacy(LegacyCard {
            metadata: Some(json!({
                "repository":"acme/alpha",
                "repositoryChoice":{"slug":"acme/alpha"},
                "githubRepositoryId":9001,
                "authorTrusted":true
            })),
            source_url: Some("https://github.com/acme/alpha/pull/4".into()),
            integration_id: Some("github".into()),
            source_type: Some("pull-request".into()),
        });

        assert_eq!(card.repository(), Some("acme/alpha"));
        assert_eq!(
            card.repository_choice.as_ref(),
            Some(&json!({"slug":"acme/alpha"}))
        );
        assert_eq!(
            card.source_url.as_deref(),
            Some("https://github.com/acme/alpha/pull/4")
        );
        assert_eq!(card.field("githubRepositoryId"), Some(&json!(9001)));
        assert!(card.primary_pull_request);
        assert!(card.external_author);
        assert!(card.trusted_author);
    }
}
