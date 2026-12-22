use crate::workspace::rows::{Connection, Link, Repository};

pub struct SourceControl<'a> {
    pub integration_id: &'a str,
    pub org_connections: &'a [Connection],
    pub project_links: &'a [Link],
    pub org_links: &'a [Link],
    pub repositories: &'a [Repository],
}

#[derive(Clone, Copy, Debug)]
pub struct SessionScope<'a> {
    pub factory_project_id: Option<&'a str>,
    pub project_repository_id: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedRepository<'a> {
    pub link: &'a Link,
    pub repository: &'a Repository,
    pub connection: &'a Connection,
}

pub fn resolve_environment_repositories<'a>(
    source: &SourceControl<'a>,
) -> Vec<ResolvedRepository<'a>> {
    let mut links: Vec<&Link> = source
        .project_links
        .iter()
        .filter(|link| link.in_environment)
        .collect();
    links.sort_by(|a, b| {
        a.position
            .cmp(&b.position)
            .then(a.created_at_ms.cmp(&b.created_at_ms))
    });

    links
        .into_iter()
        .filter_map(|link| {
            let connection = source.org_connections.iter().find(|c| {
                c.id == link.connection_id && c.integration_id == source.integration_id
            })?;
            let repository = source
                .repositories
                .iter()
                .find(|r| r.id == link.repository_id)?;
            Some(ResolvedRepository {
                link,
                repository,
                connection,
            })
        })
        .collect()
}

pub fn resolve_session_repositories<'a>(
    source: &SourceControl<'a>,
    session: SessionScope<'_>,
) -> Vec<ResolvedRepository<'a>> {
    let repositories = match non_empty(session.factory_project_id) {
        Some(_) => resolve_environment_repositories(source),
        None => Vec::new(),
    };
    let Some(own_id) = non_empty(session.project_repository_id) else {
        return repositories;
    };
    if repositories
        .iter()
        .any(|candidate| candidate.link.id == own_id)
    {
        return repositories;
    }
    let Some(link) = source.org_links.iter().find(|l| l.id == own_id) else {
        return repositories;
    };
    let Some(connection) = source
        .org_connections
        .iter()
        .find(|c| c.id == link.connection_id)
    else {
        return repositories;
    };
    let Some(repository) = source
        .repositories
        .iter()
        .find(|r| r.id == link.repository_id)
    else {
        return repositories;
    };
    let mut all = repositories;
    all.push(ResolvedRepository {
        link,
        repository,
        connection,
    });
    all
}

pub fn find_environment_repository<'r, 'a>(
    repositories: &'r [ResolvedRepository<'a>],
    slug: &str,
) -> Option<&'r ResolvedRepository<'a>> {
    let wanted = slug.trim().to_lowercase();
    repositories
        .iter()
        .find(|candidate| candidate.repository.slug.to_lowercase() == wanted)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}
