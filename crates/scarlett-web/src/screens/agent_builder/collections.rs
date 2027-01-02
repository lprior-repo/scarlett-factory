use dioxus::prelude::*;

use super::api::{BuilderClient, encode};
use super::common::{can_use_favorites, permission_denied, session_expired, visible_error};
use super::model::{
    AgentFilters, SkillFilters, StoredAgent, StoredSkill, matches_search, skill_row_path,
};
use super::{AccessContext, ScreenContext};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CollectionTab {
    Agents,
    Skills,
}

impl CollectionTab {
    fn label(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Skills => "Skills",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Skills => "skills",
        }
    }

    fn resource(self) -> &'static str {
        self.id()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CollectionKind {
    Favorites,
    Library,
}

#[derive(Clone, Debug, PartialEq)]
struct CollectionContent {
    heading: &'static str,
    description: &'static str,
    loading: &'static str,
    error: &'static str,
    empty: &'static str,
    empty_description: &'static str,
    search_label: &'static str,
    no_match: &'static str,
    no_match_description: &'static str,
}

fn content(kind: CollectionKind, tab: CollectionTab) -> CollectionContent {
    match (kind, tab) {
        (CollectionKind::Favorites, CollectionTab::Agents) => CollectionContent {
            heading: "Favorites",
            description: "Agents you've starred in Agent Builder.",
            loading: "Loading favorite agents…",
            error: "Failed to load favorite agents",
            empty: "No favorite agents yet",
            empty_description: "Star agents to keep them here for quick access.",
            search_label: "Search favorites",
            no_match: "No agents match your search",
            no_match_description: "Try a different name or description.",
        },
        (CollectionKind::Favorites, CollectionTab::Skills) => CollectionContent {
            heading: "Favorites",
            description: "Skills you've starred in Agent Builder.",
            loading: "Loading favorite skills…",
            error: "Failed to load favorite skills",
            empty: "No favorite skills yet",
            empty_description: "Star skills to keep them here for quick access.",
            search_label: "Search favorites",
            no_match: "No skills match your search",
            no_match_description: "Try a different name or description.",
        },
        (CollectionKind::Library, CollectionTab::Agents) => CollectionContent {
            heading: "Library",
            description: "Agents shared with the team library.",
            loading: "Loading library agents…",
            error: "Failed to load the library",
            empty: "No public agents yet",
            empty_description: "Mark an agent as Public to share it with the team library.",
            search_label: "Search library",
            no_match: "No agents match your search",
            no_match_description: "Try a different name or description.",
        },
        (CollectionKind::Library, CollectionTab::Skills) => CollectionContent {
            heading: "Library",
            description: "Skills shared with the team library.",
            loading: "Loading library skills…",
            error: "Failed to load the library",
            empty: "No public skills yet",
            empty_description: "Mark a skill as Public to share it with the team library.",
            search_label: "Search library",
            no_match: "No skills match your search",
            no_match_description: "Try a different name or description.",
        },
    }
}

#[derive(Clone, Debug, PartialEq)]
enum CollectionData {
    Agents(Vec<StoredAgent>),
    Skills(Vec<StoredSkill>),
}

#[derive(Clone, Debug, PartialEq)]
struct FavoriteFailure {
    message: String,
    id: String,
    skill: bool,
    favorited: bool,
}

pub fn favorites(client: BuilderClient, context: ScreenContext) -> Element {
    collection(client, context, CollectionKind::Favorites)
}

pub fn library(client: BuilderClient, context: ScreenContext) -> Element {
    collection(client, context, CollectionKind::Library)
}

fn collection(client: BuilderClient, context: ScreenContext, kind: CollectionKind) -> Element {
    let mut tab = use_signal(|| CollectionTab::Agents);
    let mut query = use_signal(String::new);
    let mut reload = use_signal(|| 0_u64);
    let request_client = client.clone();
    let loaded = use_resource(move || {
        let filters = collection_filters(kind, tab());
        let client = request_client.clone();
        let revision = reload();
        async move {
            let _ = revision;
            match filters {
                CollectionFilters::Agents(filters) => client
                    .list_agents(filters)
                    .await
                    .map(|agents| CollectionData::Agents(visible_agents(kind, agents))),
                CollectionFilters::Skills(filters) => client
                    .list_skills(filters)
                    .await
                    .map(|skills| CollectionData::Skills(visible_skills(kind, skills))),
            }
        }
    });
    let mut mutation_error = use_signal(|| None::<FavoriteFailure>);
    let current_tab = tab();
    let current_query = query();
    let current_content = content(kind, current_tab);
    let resource = current_tab.resource();
    let access = context.access.clone();
    let data = if loaded.state()() == UseResourceState::Pending {
        None
    } else {
        loaded.read().clone()
    };
    let favorite_failure = mutation_error.read().clone();
    let favorite_client = client.clone();

    rsx! {
        main { class: "builder-collection", "data-testid": "{kind.test_id()}",
            header {
                h1 { "{current_content.heading}" }
                p { "{current_content.description}" }
            }
            div {
                role: "tablist",
                aria_label: "{current_content.heading} collections",
                onkeydown: move |event: Event<KeyboardData>| {
                    let next = match event.key() {
                        Key::ArrowRight | Key::ArrowDown => Some(next_tab(current_tab, true)),
                        Key::ArrowLeft | Key::ArrowUp => Some(next_tab(current_tab, false)),
                        Key::Home => Some(CollectionTab::Agents),
                        Key::End => Some(CollectionTab::Skills),
                        _ => None,
                    };
                    if let Some(next) = next {
                        event.prevent_default();
                        tab.set(next);
                        focus_tab(next);
                        mutation_error.set(None);
                    }
                },
                for candidate in [CollectionTab::Agents, CollectionTab::Skills] {
                    button {
                        key: "{candidate.label()}",
                        id: "collection-tab-{candidate.id()}",
                        r#type: "button",
                        role: "tab",
                        aria_selected: current_tab == candidate,
                        aria_controls: "collection-panel",
                        tabindex: if current_tab == candidate { "0" } else { "-1" },
                        onclick: move |_| {
                            tab.set(candidate);
                            mutation_error.set(None);
                        },
                        "{candidate.label()}"
                    }
                }
            }
            div {
                label { r#for: "collection-search", "{current_content.search_label}" }
                input {
                    id: "collection-search",
                    r#type: "search",
                    placeholder: "Search by name or description",
                    value: "{current_query}",
                    oninput: move |event| query.set(event.value()),
                }
            }
            div {
                id: "collection-panel",
                role: "tabpanel",
                aria_labelledby: "collection-tab-{current_tab.id()}",
            if let Some(failure) = favorite_failure {
                div { role: "alert", class: "error",
                    p { "Failed to update favorite: {failure.message}" }
                    button {
                        r#type: "button",
                        onclick: move |_| update_favorite(
                            favorite_client.clone(),
                            failure.id.clone(),
                            failure.skill,
                            failure.favorited,
                            reload,
                            mutation_error,
                        ),
                        "Retry"
                    }
                }
            }
            match data {
                None => rsx! { p { role: "status", "{current_content.loading}" } },
                Some(Err(error)) => rsx! {
                    section { role: "alert", class: "error",
                        if session_expired(&error) {
                            h2 { "Session expired" }
                            p { "Your session has expired. Sign in again and retry." }
                        } else if permission_denied(&error) {
                            h2 { "Permission Denied" }
                            p { "You don't have permission to access {resource}. Contact your administrator for access." }
                        } else {
                            h2 { "{current_content.error}" }
                            p { "{visible_error(&error)}" }
                        }
                        button {
                            r#type: "button",
                            onclick: move |_| {
                                mutation_error.set(None);
                                reload += 1;
                            },
                            "Retry"
                        }
                    }
                },
                Some(Ok(CollectionData::Agents(agents))) => {
                    let was_empty = agents.is_empty();
                    let filtered = agents.into_iter().filter(|agent| {
                        matches_search(agent.display_name(), agent.description.as_deref().unwrap_or_default(), &current_query)
                    }).collect::<Vec<_>>();
                    rsx! {
                        if filtered.is_empty() {
                            {empty_collection(&current_content, !current_query.trim().is_empty(), was_empty)}
                        } else {
                            ul { class: "collection-list", aria_label: "Agents",
                                for agent in filtered {
                                    li { key: "{agent.id}",
                                        {agent_row(agent, client.clone(), access.clone(), reload, mutation_error)}
                                    }
                                }
                            }
                        }
                    }
                },
                Some(Ok(CollectionData::Skills(skills))) => {
                    let was_empty = skills.is_empty();
                    let filtered = skills.into_iter().filter(|skill| {
                        matches_search(&skill.name, &skill.description, &current_query)
                    }).collect::<Vec<_>>();
                    rsx! {
                        if filtered.is_empty() {
                            {empty_collection(&current_content, !current_query.trim().is_empty(), was_empty)}
                        } else {
                            ul { class: "collection-list", aria_label: "Skills",
                                for skill in filtered {
                                    li { key: "{skill.id}",
                                        {skill_row(skill, client.clone(), access.clone(), kind, reload, mutation_error)}
                                    }
                                }
                            }
                        }
                    }
                },
            }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum CollectionFilters {
    Agents(AgentFilters),
    Skills(SkillFilters),
}

fn collection_filters(kind: CollectionKind, tab: CollectionTab) -> CollectionFilters {
    match (kind, tab) {
        (CollectionKind::Favorites, CollectionTab::Agents) => {
            CollectionFilters::Agents(AgentFilters {
                favorited_only: true,
                order_updated_desc: true,
                ..Default::default()
            })
        }
        (CollectionKind::Library, CollectionTab::Agents) => {
            CollectionFilters::Agents(AgentFilters {
                visibility: Some("public".into()),
                ..Default::default()
            })
        }
        (CollectionKind::Favorites, CollectionTab::Skills) => {
            CollectionFilters::Skills(SkillFilters {
                status: Some("published".into()),
                favorited_only: true,
                ..Default::default()
            })
        }
        (CollectionKind::Library, CollectionTab::Skills) => {
            CollectionFilters::Skills(SkillFilters {
                status: Some("published".into()),
                visibility: Some("public".into()),
                ..Default::default()
            })
        }
    }
}

fn visible_agents(kind: CollectionKind, agents: Vec<StoredAgent>) -> Vec<StoredAgent> {
    match kind {
        CollectionKind::Favorites => agents
            .into_iter()
            .filter(|agent| agent.is_favorited)
            .collect(),
        CollectionKind::Library => agents,
    }
}

fn visible_skills(kind: CollectionKind, skills: Vec<StoredSkill>) -> Vec<StoredSkill> {
    match kind {
        CollectionKind::Favorites => skills
            .into_iter()
            .filter(|skill| skill.is_favorited)
            .collect(),
        CollectionKind::Library => skills
            .into_iter()
            .filter(|skill| skill.visibility.as_deref() == Some("public"))
            .collect(),
    }
}

fn next_tab(current: CollectionTab, _forward: bool) -> CollectionTab {
    match current {
        CollectionTab::Agents => CollectionTab::Skills,
        CollectionTab::Skills => CollectionTab::Agents,
    }
}

fn focus_tab(tab: CollectionTab) {
    use wasm_bindgen::JsCast;
    let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(&format!("collection-tab-{}", tab.id())))
    else {
        return;
    };
    if let Ok(element) = element.dyn_into::<web_sys::HtmlElement>() {
        let _ = element.focus();
    }
}

impl CollectionKind {
    fn test_id(self) -> &'static str {
        match self {
            Self::Favorites => "favorite-collection",
            Self::Library => "library-collection",
        }
    }
}

fn empty_collection(content: &CollectionContent, searching: bool, was_empty: bool) -> Element {
    if searching && !was_empty {
        rsx! {
            section { class: "empty-state",
                h2 { "{content.no_match}" }
                p { "{content.no_match_description}" }
            }
        }
    } else {
        rsx! {
            section { class: "empty-state",
                h2 { "{content.empty}" }
                p { "{content.empty_description}" }
            }
        }
    }
}

fn agent_row(
    agent: StoredAgent,
    client: BuilderClient,
    access: AccessContext,
    reload: Signal<u64>,
    mutation_error: Signal<Option<FavoriteFailure>>,
) -> Element {
    let id = agent.id.clone();
    let path = format!("/agent-builder/agents/{}/view", encode(&id));
    let name = agent.display_name().to_owned();
    let description = agent
        .description
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "No description".into());
    let favorited = agent.is_favorited;
    let count = agent.favorite_count.unwrap_or_default();
    let private = agent.visibility.as_deref() == Some("private");
    let author = agent.author_label().map(str::to_owned);
    let avatar = agent.avatar_url().map(str::to_owned);
    rsx! {
        article { class: "collection-row",
            Link { to: path, class: "collection-row-link",
                if let Some(avatar) = avatar {
                    img { src: "{avatar}", alt: "", class: "collection-avatar" }
                }
                span { class: "collection-name", "{name}" }
                if private {
                    span { role: "img", aria_label: "Private agent", title: "Only visible to you", "🔒" }
                }
                span { class: "collection-description", "{description}" }
                if let Some(author) = author {
                    span { class: "collection-author", "{author}" }
                }
            }
            if can_use_favorites(&access) {
                button {
                    r#type: "button",
                    aria_label: if favorited { "Unstar agent" } else { "Star agent" },
                    aria_pressed: favorited,
                    onclick: move |_| update_favorite(
                        client.clone(),
                        id.clone(),
                        false,
                        !favorited,
                        reload,
                        mutation_error,
                    ),
                    if favorited { "★" } else { "☆" }
                    span { "{count} Star" }
                }
            }
        }
    }
}

fn skill_row(
    skill: StoredSkill,
    client: BuilderClient,
    access: AccessContext,
    kind: CollectionKind,
    reload: Signal<u64>,
    mutation_error: Signal<Option<FavoriteFailure>>,
) -> Element {
    let id = skill.id.clone();
    let path = skill_row_path(
        &skill,
        access.user_id.as_deref(),
        kind == CollectionKind::Library,
    );
    let name = skill.name.clone();
    let description = if skill.description.is_empty() {
        "No description".to_owned()
    } else {
        skill.description.clone()
    };
    let favorited = skill.is_favorited;
    let count = skill.favorite_count.unwrap_or_default();
    let private = skill.visibility.as_deref() == Some("private");
    rsx! {
        article { class: "collection-row",
            Link { to: path, class: "collection-row-link",
                span { class: "collection-name", "{name}" }
                if private {
                    span { role: "img", aria_label: "Private skill", title: "Only visible to you", "🔒" }
                }
                span { class: "collection-description", "{description}" }
            }
            if can_use_favorites(&access) {
                button {
                    r#type: "button",
                    aria_label: if favorited { "Unstar skill" } else { "Star skill" },
                    aria_pressed: favorited,
                    onclick: move |_| update_favorite(
                        client.clone(),
                        id.clone(),
                        true,
                        !favorited,
                        reload,
                        mutation_error,
                    ),
                    if favorited { "★" } else { "☆" }
                    span { "{count} Star" }
                }
            }
        }
    }
}

fn update_favorite(
    client: BuilderClient,
    id: String,
    skill: bool,
    favorited: bool,
    mut reload: Signal<u64>,
    mut failure: Signal<Option<FavoriteFailure>>,
) {
    spawn(async move {
        let result = if skill {
            client.set_skill_favorite(&id, favorited).await
        } else {
            client.set_agent_favorite(&id, favorited).await
        };
        match result {
            Ok(_) => {
                failure.set(None);
                reload += 1;
            }
            Err(error) => failure.set(Some(FavoriteFailure {
                message: visible_error(&error),
                id,
                skill,
                favorited,
            })),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::api::skills_url;
    use super::*;

    fn skills_request(kind: CollectionKind) -> String {
        let CollectionFilters::Skills(filters) = collection_filters(kind, CollectionTab::Skills)
        else {
            panic!("expected skills")
        };
        skills_url(filters)
    }

    #[test]
    fn favorite_skills_request_only_starred_published_skills() {
        let url = skills_request(CollectionKind::Favorites);
        assert!(url.starts_with("/api/stored/skills?"));
        assert!(url.contains("favoritedOnly=true"));
        assert!(url.contains("status=published"));
        assert!(!url.contains("visibility="));
        assert!(!url.contains("authorId="));
    }

    #[test]
    fn library_skills_request_only_public_published_skills() {
        let url = skills_request(CollectionKind::Library);
        assert!(url.starts_with("/api/stored/skills?"));
        assert!(url.contains("visibility=public"));
        assert!(url.contains("status=published"));
        assert!(!url.contains("favoritedOnly="));
        assert!(!url.contains("authorId="));
    }

    #[test]
    fn favorite_agent_filters_request_server_favorites_and_updated_order() {
        let filters = collection_filters(CollectionKind::Favorites, CollectionTab::Agents);
        let CollectionFilters::Agents(filters) = filters else {
            panic!("expected agents")
        };
        assert!(filters.favorited_only);
        assert!(filters.order_updated_desc);
        assert_eq!(filters.author_id, None);
    }

    #[test]
    fn library_and_skill_queries_follow_upstream_filters() {
        let CollectionFilters::Agents(agents) =
            collection_filters(CollectionKind::Library, CollectionTab::Agents)
        else {
            panic!("expected agents")
        };
        assert_eq!(agents.visibility.as_deref(), Some("public"));
        assert!(!agents.favorited_only);
        let CollectionFilters::Skills(favorites) =
            collection_filters(CollectionKind::Favorites, CollectionTab::Skills)
        else {
            panic!("expected skills")
        };
        assert!(favorites.favorited_only);
        assert_eq!(favorites.status.as_deref(), Some("published"));
        assert_eq!(favorites.visibility, None);
        let CollectionFilters::Skills(library) =
            collection_filters(CollectionKind::Library, CollectionTab::Skills)
        else {
            panic!("expected skills")
        };
        assert_eq!(library.visibility.as_deref(), Some("public"));
        assert_eq!(library.status.as_deref(), Some("published"));
        assert!(!library.favorited_only);
    }

    #[test]
    fn favorite_skills_apply_a_client_side_fallback_and_library_stays_public() {
        let skills = vec![
            StoredSkill {
                id: "favorite".into(),
                is_favorited: true,
                visibility: Some("private".into()),
                ..Default::default()
            },
            StoredSkill {
                id: "public".into(),
                is_favorited: false,
                visibility: Some("public".into()),
                ..Default::default()
            },
        ];
        let favorites = visible_skills(CollectionKind::Favorites, skills.clone());
        assert_eq!(
            favorites
                .iter()
                .map(|skill| skill.id.as_str())
                .collect::<Vec<_>>(),
            vec!["favorite"]
        );
        let library = visible_skills(CollectionKind::Library, skills);
        assert_eq!(
            library
                .iter()
                .map(|skill| skill.id.as_str())
                .collect::<Vec<_>>(),
            vec!["public"]
        );
    }

    #[test]
    fn favorite_agents_apply_a_client_side_fallback_without_filtering_library() {
        let agents = vec![
            StoredAgent {
                id: "favorite".into(),
                is_favorited: true,
                ..Default::default()
            },
            StoredAgent {
                id: "other".into(),
                is_favorited: false,
                ..Default::default()
            },
        ];
        let favorites = visible_agents(CollectionKind::Favorites, agents.clone());
        assert_eq!(
            favorites
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec!["favorite"]
        );
        let library = visible_agents(CollectionKind::Library, agents);
        assert_eq!(library.len(), 2);
    }

    #[test]
    fn arrow_navigation_wraps_in_both_directions() {
        assert_eq!(next_tab(CollectionTab::Agents, true), CollectionTab::Skills);
        assert_eq!(next_tab(CollectionTab::Skills, true), CollectionTab::Agents);
        assert_eq!(
            next_tab(CollectionTab::Agents, false),
            CollectionTab::Skills
        );
        assert_eq!(
            next_tab(CollectionTab::Skills, false),
            CollectionTab::Agents
        );
    }

    #[test]
    fn collection_search_is_case_insensitive_across_name_and_description() {
        assert!(matches_search("Weather Agent", "Forecast", "WEATHER"));
        assert!(matches_search("Weather Agent", "Forecast", " forecast "));
        assert!(!matches_search("Weather Agent", "Forecast", "railway"));
        assert!(matches_search("Weather Agent", "Forecast", ""));
    }

    #[test]
    fn collection_copy_distinguishes_favorites_library_and_tabs() {
        let favorite_agents = content(CollectionKind::Favorites, CollectionTab::Agents);
        assert_eq!(favorite_agents.error, "Failed to load favorite agents");
        assert_eq!(favorite_agents.empty, "No favorite agents yet");
        let favorite_skills = content(CollectionKind::Favorites, CollectionTab::Skills);
        assert_eq!(favorite_skills.error, "Failed to load favorite skills");
        assert_eq!(
            favorite_skills.empty_description,
            "Star skills to keep them here for quick access."
        );
        let library_agents = content(CollectionKind::Library, CollectionTab::Agents);
        assert_eq!(library_agents.error, "Failed to load the library");
        assert_eq!(library_agents.empty, "No public agents yet");
        let library_skills = content(CollectionKind::Library, CollectionTab::Skills);
        assert_eq!(library_skills.empty, "No public skills yet");
    }
}
