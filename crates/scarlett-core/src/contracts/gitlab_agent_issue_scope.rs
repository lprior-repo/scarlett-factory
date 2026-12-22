#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IssueReferenceConstraints<'a> {
    pub project_id: Option<&'a str>,
    pub project_path: Option<&'a str>,
    pub connection_id: Option<&'a str>,
    pub host: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IssueLocatorConstraints<'a> {
    pub project_path: Option<&'a str>,
    pub host: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkedRepository<'a> {
    pub connection_id: &'a str,
    pub connection_host: Option<&'a str>,
    pub project_id: &'a str,
    pub project_path: &'a str,
}

pub fn choose_linked_repository<'a>(
    reference: IssueReferenceConstraints<'_>,
    locator: Option<IssueLocatorConstraints<'_>>,
    candidates: &'a [LinkedRepository<'a>],
    mut compare_connection_ids: impl FnMut(&str, &str) -> std::cmp::Ordering,
) -> Option<&'a LinkedRepository<'a>> {
    candidates
        .iter()
        .filter(|candidate| matches_reference(reference, candidate))
        .filter(|candidate| locator.is_none_or(|scope| matches_locator(scope, candidate)))
        .min_by(|left, right| compare_connection_ids(left.connection_id, right.connection_id))
}

fn matches_reference(
    scope: IssueReferenceConstraints<'_>,
    candidate: &LinkedRepository<'_>,
) -> bool {
    scope
        .project_id
        .filter(|value| !value.is_empty())
        .is_none_or(|project_id| project_id == candidate.project_id)
        && matches_path(scope.project_path, candidate.project_path)
        && scope
            .connection_id
            .filter(|value| !value.is_empty())
            .is_none_or(|connection_id| connection_id == candidate.connection_id)
        && matches_host(scope.host, candidate.connection_host)
}

fn matches_locator(scope: IssueLocatorConstraints<'_>, candidate: &LinkedRepository<'_>) -> bool {
    matches_path(scope.project_path, candidate.project_path)
        && matches_host(scope.host, candidate.connection_host)
}

fn matches_path(scope_path: Option<&str>, candidate_path: &str) -> bool {
    scope_path
        .filter(|value| !value.is_empty())
        .is_none_or(|path| normalize_path(path) == normalize_path(candidate_path))
}

fn matches_host(scope_host: Option<&str>, candidate_host: Option<&str>) -> bool {
    scope_host
        .filter(|value| !value.is_empty())
        .is_none_or(|host| {
            candidate_host.is_some_and(|value| {
                crate::contracts::gitlab_reference::normalize_gitlab_host(host)
                    == crate::contracts::gitlab_reference::normalize_gitlab_host(value)
            })
        })
}

fn normalize_path(path: &str) -> String {
    path.trim_matches('/').to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{
        IssueLocatorConstraints, IssueReferenceConstraints, LinkedRepository,
        choose_linked_repository,
    };
    use std::cmp::Ordering;

    const CANDIDATES: [LinkedRepository<'_>; 3] = [
        LinkedRepository {
            connection_id: "zeta",
            connection_host: Some("https://gitlab.example."),
            project_id: "42",
            project_path: "Team/Repo",
        },
        LinkedRepository {
            connection_id: "alpha",
            connection_host: Some("https://gitlab.example"),
            project_id: "42",
            project_path: "team/repo/",
        },
        LinkedRepository {
            connection_id: "beta",
            connection_host: Some("https://other.example"),
            project_id: "43",
            project_path: "team/other",
        },
    ];

    fn lexical(left: &str, right: &str) -> Ordering {
        left.cmp(right)
    }
    fn reverse_lexical(left: &str, right: &str) -> Ordering {
        right.cmp(left)
    }

    #[test]
    fn rejects_cross_linked_field_mismatches() {
        let reference = IssueReferenceConstraints {
            project_id: Some("42"),
            project_path: Some("team/repo"),
            connection_id: Some("alpha"),
            host: Some("https://gitlab.example"),
        };
        let mismatched_locator = IssueLocatorConstraints {
            project_path: Some("team/other"),
            ..IssueLocatorConstraints::default()
        };

        assert!(
            choose_linked_repository(reference, Some(mismatched_locator), &CANDIDATES, lexical)
                .is_none()
        );
    }

    #[test]
    fn normalizes_paths_and_hosts_but_preserves_provider_id_exactness() {
        let reference = IssueReferenceConstraints {
            project_id: Some("42"),
            project_path: Some("/TEAM/Repo/"),
            host: Some("HTTPS://GITLAB.EXAMPLE."),
            ..IssueReferenceConstraints::default()
        };

        let selected = choose_linked_repository(reference, None, &CANDIDATES, lexical);
        assert_eq!(selected.map(|row| row.connection_id), Some("alpha"));

        let wrong_project_id = IssueReferenceConstraints {
            project_id: Some("042"),
            ..reference
        };
        assert!(choose_linked_repository(wrong_project_id, None, &CANDIDATES, lexical).is_none());
    }

    #[test]
    fn truthy_reference_and_locator_predicates_intersect_before_precedence() {
        let reference = IssueReferenceConstraints {
            project_id: Some("42"),
            project_path: Some("team/repo"),
            ..IssueReferenceConstraints::default()
        };
        let locator = IssueLocatorConstraints {
            host: Some("https://gitlab.example"),
            project_path: Some("/TEAM/REPO/"),
        };

        let selected = choose_linked_repository(reference, Some(locator), &CANDIDATES, lexical);
        assert_eq!(selected.map(|row| row.connection_id), Some("alpha"));

        let empty_fields_are_ignored = IssueReferenceConstraints {
            project_id: Some(""),
            project_path: Some(""),
            connection_id: Some(""),
            host: Some(""),
        };
        assert_eq!(
            choose_linked_repository(empty_fields_are_ignored, None, &CANDIDATES, lexical)
                .map(|row| row.connection_id),
            Some("alpha")
        );
    }

    #[test]
    fn comparator_sets_winner_and_equal_ids_keep_first_candidate() {
        let reference = IssueReferenceConstraints {
            project_id: Some("42"),
            ..IssueReferenceConstraints::default()
        };
        let selected = choose_linked_repository(reference, None, &CANDIDATES, lexical);
        assert_eq!(selected.map(|row| row.connection_id), Some("alpha"));
        let reverse_selected =
            choose_linked_repository(reference, None, &CANDIDATES, reverse_lexical);
        assert_eq!(reverse_selected.map(|row| row.connection_id), Some("zeta"));

        let tied = [
            LinkedRepository {
                connection_id: "same",
                connection_host: None,
                project_id: "first",
                project_path: "first",
            },
            LinkedRepository {
                connection_id: "same",
                connection_host: None,
                project_id: "second",
                project_path: "second",
            },
        ];
        let any = IssueReferenceConstraints::default();
        let first = choose_linked_repository(any, None, &tied, lexical);
        assert_eq!(first.map(|row| row.project_id), Some("first"));
    }
}
