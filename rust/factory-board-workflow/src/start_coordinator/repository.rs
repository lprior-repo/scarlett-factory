//! Which repository a run works in: `session/work-item-repository.js`
//! (`resolveRunRepositoryFromIntake`) and the environment-repository walk it
//! falls back on (`session/environment-repositories.js`).

use serde_json::Value;

use super::js::{field, get, nullish, object, str_of, to_js_string, truthy};
use super::ports::{Failure, StartPorts, warn};

const CONNECTION_NOT_FOUND: &str = "SourceControlConnectionNotFoundError";
const UNNAMED_REPOSITORY_INSTRUCTION: &str = "This card names no repository.";

/// A repository linked to the Factory (`listLinkedRepositories`).
#[derive(Debug, Clone)]
struct Linked {
    project_repository_id: Value,
    external_id: Value,
    slug: String,
    in_environment: bool,
}

/// A repository a run was resolved to.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub project_repository_id: Value,
    pub slug: String,
    /// Set when the card named no repository: the environment's repository slugs.
    pub unnamed: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Resolution {
    Resolved(Resolved),
    Unlinked(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Work {
    Resolved(Resolved),
    Unlinked(String),
    Ambiguous(Vec<String>),
}

/// Everything `resolveRunRepository` is called with.
pub struct RepositoryArgs<'a> {
    pub ports: &'a dyn StartPorts,
    pub integration: &'a str,
    pub org_id: &'a Value,
    pub factory_project_id: &'a Value,
    pub item: &'a Value,
    pub bound_project_repository_id: &'a Value,
}

fn items(value: &Value, what: &str) -> Result<Vec<Value>, Failure> {
    value
        .as_array()
        .cloned()
        .ok_or_else(|| Failure::type_error(format!("{what} is not iterable")))
}

fn id_args(org_id: &Value, id: Option<Value>) -> Value {
    object(vec![("orgId", Some(org_id.clone())), ("id", id)])
}

fn list_connection(args: &RepositoryArgs, connection: &Value) -> Result<Vec<Linked>, Failure> {
    let listed = args.ports.call(
        "sourceControl.projectRepositories.list",
        object(vec![
            ("orgId", Some(args.org_id.clone())),
            ("connectionId", field(connection, "id")),
        ]),
    )?;
    let links = items(&listed, "projectRepositories")?;
    // Promise.all: every lookup is issued before the first failure surfaces.
    let fetched: Vec<Result<Value, Failure>> = links
        .iter()
        .map(|link| {
            args.ports.call(
                "sourceControl.repositories.get",
                id_args(args.org_id, field(link, "repositoryId")),
            )
        })
        .collect();
    let mut linked = Vec::new();
    for (link, repository) in links.iter().zip(fetched) {
        let repository = repository?;
        if truthy(&repository) {
            linked.push(Linked {
                project_repository_id: get(link, "id").clone(),
                external_id: get(&repository, "externalId").clone(),
                slug: str_of(get(&repository, "slug")).to_string(),
                in_environment: truthy(get(link, "inEnvironment")),
            });
        }
    }
    Ok(linked)
}

fn list_linked_repositories(args: &RepositoryArgs) -> Result<Vec<Linked>, Failure> {
    let connections = args.ports.call(
        "sourceControl.connections.list",
        object(vec![
            ("orgId", Some(args.org_id.clone())),
            ("factoryProjectId", Some(args.factory_project_id.clone())),
        ]),
    )?;
    let mut linked = Vec::new();
    for connection in items(&connections, "connections")? {
        if str_of(get(&connection, "integrationId")) != args.integration {
            continue;
        }
        match list_connection(args, &connection) {
            Ok(found) => linked.extend(found),
            Err(error) if error.name == CONNECTION_NOT_FOUND => {}
            Err(error) => return Err(error),
        }
    }
    Ok(linked)
}

/// The one link among `matches` a run can use: the only one, else the only
/// one in the environment.
fn pick_link<'a>(matches: &[&'a Linked]) -> Option<&'a Linked> {
    if let [only] = matches {
        return Some(only);
    }
    let in_environment: Vec<&&Linked> = matches.iter().filter(|m| m.in_environment).collect();
    match in_environment.as_slice() {
        [only] => Some(**only),
        _ => None,
    }
}

fn find_repository_by_slug<'a>(linked: &'a [Linked], slug: &str) -> Option<&'a Linked> {
    let matches: Vec<&Linked> = linked.iter().filter(|l| l.slug == slug).collect();
    pick_link(&matches).or_else(|| matches.first().copied())
}

fn resolved(link: &Linked) -> Work {
    Work::Resolved(Resolved {
        project_repository_id: link.project_repository_id.clone(),
        slug: link.slug.clone(),
        unnamed: None,
    })
}

fn external_repository_id(integration: &str, metadata: &Value) -> Option<String> {
    let key = match integration {
        "github" => "githubRepositoryId",
        "gitlab" => "gitlabProjectId",
        _ => return None,
    };
    let id = get(metadata, key);
    (!nullish(id)).then(|| to_js_string(id))
}

fn other_provider_label(integration: &str, metadata: &Value) -> Option<&'static str> {
    [
        ("github", "githubRepositoryId", "GitHub"),
        ("gitlab", "gitlabProjectId", "GitLab"),
    ]
    .into_iter()
    .find(|(id, key, _)| *id != integration && !nullish(get(metadata, key)))
    .map(|(_, _, label)| label)
}

fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn item_path_follows(tail: &str) -> bool {
    let Some(after_slash) = tail.strip_prefix('/') else {
        return false;
    };
    let Some(after_kind) = ["issues", "pull", "merge_requests"]
        .iter()
        .find_map(|kind| after_slash.strip_prefix(kind))
    else {
        return false;
    };
    let Some(digits) = after_kind.strip_prefix('/') else {
        return false;
    };
    let rest = digits.trim_start_matches(|c: char| c.is_ascii_digit());
    rest.len() < digits.len() && (rest.is_empty() || rest.starts_with(['/', '?', '#']))
}

/// `repositoryNameFromUrl`: the repository path of an issue, pull request, or
/// merge request URL, read by
/// `^https?://[^/]+/(.+?)(?:/-)?/(?:issues|pull|merge_requests)/\d+(?:[/?#]|$)`.
pub fn repository_name_from_url(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    if host.is_empty() {
        return None;
    }
    for (index, ch) in path.char_indices() {
        if is_line_terminator(ch) {
            return None;
        }
        let (name, tail) = path.split_at_checked(index + ch.len_utf8())?;
        if item_path_follows(tail.strip_prefix("/-").unwrap_or(tail)) || item_path_follows(tail) {
            return Some(name.to_string());
        }
    }
    None
}

fn unlinked(hint: String) -> Result<Work, Failure> {
    Ok(Work::Unlinked(hint))
}

fn candidate_slugs(linked: &[Linked]) -> Vec<String> {
    let mut slugs: Vec<String> = linked.iter().map(|l| l.slug.clone()).collect();
    slugs.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    slugs.dedup();
    slugs
}

fn resolve_work_item_repository(
    args: &RepositoryArgs,
    linear_repository_map: &Value,
) -> Result<Work, Failure> {
    let item = args.item;
    let work_item = get(item, "workItem");
    let metadata = match get(work_item, "metadata") {
        Value::Null => &Value::Object(Default::default()),
        other => other,
    };
    let linked = list_linked_repositories(args)?;
    let signal = get(get(item, "metadata"), "repository")
        .as_str()
        .unwrap_or("");
    let external = external_repository_id(args.integration, metadata);
    let linear_project = get(metadata, "linearProjectId").as_str().unwrap_or("");
    let mapped = if linear_project.is_empty() {
        &Value::Null
    } else {
        get(linear_repository_map, linear_project)
    };
    if let Some(external) = &external {
        let wanted = Value::String(external.clone());
        let matches: Vec<&Linked> = linked.iter().filter(|l| l.external_id == wanted).collect();
        if let Some(found) = pick_link(&matches) {
            return Ok(resolved(found));
        }
    }
    if external.is_none()
        && let Some(label) = other_provider_label(args.integration, metadata)
    {
        return unlinked(format!(
            "This card comes from {label}, and no {label} repository is linked to this Factory."
        ));
    }
    if !signal.is_empty() {
        return match find_repository_by_slug(&linked, signal) {
            Some(found) => Ok(resolved(found)),
            None => unlinked(format!(
                "Repository {signal} is not linked to this Factory."
            )),
        };
    }
    if let Some(external) = &external {
        return match get(work_item, "url")
            .as_str()
            .and_then(repository_name_from_url)
        {
            Some(name) => unlinked(format!("Repository {name} is not linked to this Factory.")),
            None => unlinked(format!(
                "Source-control repository {external} is not linked to this Factory."
            )),
        };
    }
    if truthy(mapped) {
        let found = mapped
            .as_str()
            .and_then(|slug| find_repository_by_slug(&linked, slug));
        return match found {
            Some(found) => Ok(resolved(found)),
            None => unlinked(format!(
                "Mapped repository {} is not linked to this Factory.",
                to_js_string(mapped)
            )),
        };
    }
    pick_only_repository(&linked)
}

fn pick_only_repository(linked: &[Linked]) -> Result<Work, Failure> {
    let candidates = candidate_slugs(linked);
    if candidates.is_empty() {
        return unlinked("This Factory has no linked source-control repositories.".to_string());
    }
    if candidates.len() == 1 {
        let all: Vec<&Linked> = linked.iter().collect();
        if let Some(only) = pick_link(&all).or_else(|| linked.first()) {
            return Ok(resolved(only));
        }
    }
    Ok(Work::Ambiguous(candidates))
}

fn link_order(a: &Value, b: &Value) -> std::cmp::Ordering {
    let by_position = match (get(a, "position").as_f64(), get(b, "position").as_f64()) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => std::cmp::Ordering::Equal,
    };
    by_position.then_with(|| str_of(get(a, "createdAt")).cmp(str_of(get(b, "createdAt"))))
}

fn resolve_environment_repositories(args: &RepositoryArgs) -> Result<Vec<Value>, Failure> {
    let connections = items(
        &args.ports.call(
            "sourceControl.connections.list",
            object(vec![
                ("orgId", Some(args.org_id.clone())),
                ("factoryProjectId", Some(args.factory_project_id.clone())),
            ]),
        )?,
        "connections",
    )?;
    let connections: Vec<Value> = connections
        .into_iter()
        .filter(|c| str_of(get(c, "integrationId")) == args.integration)
        .collect();
    let listed = args.ports.call(
        "sourceControl.projectRepositories.listByProject",
        object(vec![
            ("orgId", Some(args.org_id.clone())),
            ("factoryProjectId", Some(args.factory_project_id.clone())),
        ]),
    )?;
    let mut links: Vec<Value> = items(&listed, "links")?
        .into_iter()
        .filter(|l| truthy(get(l, "inEnvironment")))
        .collect();
    links.sort_by(link_order);
    let mut resolved = Vec::new();
    for link in links {
        let connection = connections
            .iter()
            .rfind(|c| get(c, "id") == get(&link, "connectionId"));
        let repository = match connection {
            Some(_) => args.ports.call(
                "sourceControl.repositories.get",
                id_args(args.org_id, field(&link, "repositoryId")),
            )?,
            None => Value::Null,
        };
        if connection.is_none() || !truthy(&repository) {
            let reason = if connection.is_some() {
                "repository"
            } else {
                "connection"
            };
            warn(
                args.ports,
                "[Mastra Factory] Environment repository link cannot be resolved; skipping it",
                object(vec![
                    ("orgId", Some(args.org_id.clone())),
                    ("factoryProjectId", Some(args.factory_project_id.clone())),
                    ("projectRepositoryId", field(&link, "id")),
                    ("reason", Some(Value::String(reason.to_string()))),
                ]),
            )?;
            continue;
        }
        resolved.push(repository);
    }
    Ok(resolved)
}

fn bound_repository(
    args: &RepositoryArgs,
    candidates: &[String],
    environment: &[Value],
) -> Result<Resolution, Failure> {
    let bound = args.bound_project_repository_id;
    let link = args.ports.call(
        "sourceControl.projectRepositories.get",
        id_args(args.org_id, Some(bound.clone())),
    )?;
    let linked = if truthy(&link) {
        args.ports.call(
            "sourceControl.repositories.get",
            id_args(args.org_id, field(&link, "repositoryId")),
        )?
    } else {
        Value::Null
    };
    let current_links = if truthy(&link) {
        items(
            &args.ports.call(
                "sourceControl.projectRepositories.list",
                object(vec![
                    ("orgId", Some(args.org_id.clone())),
                    ("connectionId", field(&link, "connectionId")),
                ]),
            )?,
            "links",
        )?
    } else {
        Vec::new()
    };
    let slug = str_of(get(&linked, "slug"));
    if !truthy(&linked)
        || !candidates.iter().any(|c| c == slug)
        || !current_links.iter().any(|c| get(c, "id") == bound)
    {
        return Ok(Resolution::Unlinked(
            "The existing session repository is not linked to this Factory.".to_string(),
        ));
    }
    Ok(Resolution::Resolved(Resolved {
        project_repository_id: bound.clone(),
        slug: slug.to_string(),
        unnamed: Some(
            environment
                .iter()
                .map(|repository| str_of(get(repository, "slug")).to_string())
                .collect(),
        ),
    }))
}

/// `resolveRunRepository`: where a run on the card is filed. A card that names
/// none among several repositories stays in the repository the session is
/// already bound to (the start coordinator always has one).
fn resolve_run_repository(
    args: &RepositoryArgs,
    linear_repository_map: &Value,
) -> Result<Resolution, Failure> {
    let candidates = match resolve_work_item_repository(args, linear_repository_map)? {
        Work::Ambiguous(candidates) => candidates,
        Work::Resolved(resolved) => return Ok(Resolution::Resolved(resolved)),
        Work::Unlinked(hint) => return Ok(Resolution::Unlinked(hint)),
    };
    let environment = resolve_environment_repositories(args)?;
    bound_repository(args, &candidates, &environment)
}

/// `resolveRunRepositoryFromIntake`.
pub fn resolve_run_repository_from_intake(
    args: &RepositoryArgs,
    has_intake: bool,
) -> Result<Resolution, Failure> {
    let config = if has_intake {
        args.ports.call(
            "intake.getConfig",
            object(vec![
                ("orgId", Some(args.org_id.clone())),
                ("integrationIds", Some(serde_json::json!(["linear"]))),
            ]),
        )?
    } else {
        Value::Null
    };
    let map = get(get(&config, "linear"), "repositoryByLinearProject");
    resolve_run_repository(args, map)
}

/// `repositoryChosenByRun`: the run itself recorded `slug` as the card's repository.
pub fn repository_chosen_by_run(item: &Value, slug: &str) -> bool {
    let metadata = get(item, "metadata");
    let choice = get(metadata, "repositoryChoice");
    matches!(choice, Value::Object(_) | Value::Array(_))
        && str_of(get(metadata, "repository")) == slug
        && str_of(get(choice, "slug")) == slug
}

/// `runRepositoryInstruction`: the plugin instruction naming where the run works.
pub fn run_repository_instruction(repository: &Resolved, own_slug: &str) -> String {
    if let Some(slugs) = &repository.unnamed {
        return format!(
            "{UNNAMED_REPOSITORY_INSTRUCTION} This session's sandbox holds {}. Before editing files, determine from the card which of them it belongs to and work in that repository's checkout; pass it as `repository` to the source_control_* tools (they default to {own_slug}). The first push or change request records it on the card. If the card belongs to none of them, stop and say so.",
            slugs.join(", ")
        );
    }
    let elsewhere = if repository.slug == own_slug {
        String::new()
    } else {
        format!(
            " This session is filed under {own_slug}, so pass `repository: {}` to the source_control_* tools.",
            repository.slug
        )
    };
    format!(
        "Target repository: {}. Before editing files or creating a pull request, verify this session's checkout matches the target repository.{elsewhere}",
        repository.slug
    )
}

/// `isRunRepositoryInstruction`.
pub fn is_run_repository_instruction(instruction: &str) -> bool {
    instruction.starts_with("Target repository: ")
        || instruction.starts_with(UNNAMED_REPOSITORY_INSTRUCTION)
}

/// `sessionRepositorySlug`: the slug of the repository a session is filed under.
pub fn session_repository_slug(
    ports: &dyn StartPorts,
    org_id: &Value,
    project_repository_id: &Value,
) -> Result<String, Failure> {
    let link = ports.call(
        "sourceControl.projectRepositories.get",
        id_args(org_id, Some(project_repository_id.clone())),
    )?;
    let repository = if truthy(&link) {
        ports.call(
            "sourceControl.repositories.get",
            id_args(org_id, field(&link, "repositoryId")),
        )?
    } else {
        Value::Null
    };
    if !truthy(&repository) {
        return Err(Failure::error("Factory session repository not found"));
    }
    Ok(str_of(get(&repository, "slug")).to_string())
}
