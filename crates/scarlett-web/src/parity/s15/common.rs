use std::cell::RefCell;
use std::cmp::Ordering;

use dioxus::prelude::*;
use wasm_bindgen::JsCast;

use super::api::ClientError;
use super::models::{ScoreRow, ScorerEntry, ScorerMap, SystemPackages};
use super::{
    EMPTY_NO_MATCH, MAX_DESCRIPTION_LENGTH, MAX_NAME_LENGTH, TITLE_LOAD_FAILED,
    TITLE_LOAD_SCORERS_FAILED, TITLE_PERMISSION_DENIED, TITLE_SESSION_EXPIRED,
    VALIDATION_DESCRIPTION_TOO_LONG, VALIDATION_FORM_SUMMARY, VALIDATION_INSTRUCTIONS_REQUIRED,
    VALIDATION_MODEL_REQUIRED, VALIDATION_NAME_REQUIRED, VALIDATION_NAME_TOO_LONG,
    VALIDATION_PROVIDER_REQUIRED, VALIDATION_SAMPLING_RATE_INVALID, VALIDATION_SCORE_RANGE_INVALID,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Direction {
    #[default]
    Asc,
    Desc,
}

impl Direction {
    pub fn toggle(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScorerSort {
    #[default]
    Name,
    Source,
    Agents,
    Workflows,
}

impl ScorerSort {
    pub fn parse(value: Option<&str>) -> Self {
        Self::parse_option(value).unwrap_or(Self::Name)
    }

    pub fn parse_option(value: Option<&str>) -> Option<Self> {
        match value {
            Some("name") => Some(Self::Name),
            Some("source") => Some(Self::Source),
            Some("agents") => Some(Self::Agents),
            Some("workflows") => Some(Self::Workflows),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Source => "source",
            Self::Agents => "agents",
            Self::Workflows => "workflows",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Source => "Source",
            Self::Agents => "Agents",
            Self::Workflows => "Workflows",
        }
    }
}

pub fn score_sort_label(
    label: &str,
    key: ScoreSort,
    active: ScoreSort,
    direction: Direction,
) -> String {
    let state = if active != key {
        "not sorted, sort ascending"
    } else {
        match direction {
            Direction::Asc => "sorted ascending, sort descending",
            Direction::Desc => "sorted descending, sort ascending",
        }
    };
    format!("{label}, {state}")
}

pub fn aria_sort(key: ScoreSort, active: ScoreSort, direction: Direction) -> &'static str {
    if key != active {
        "none"
    } else {
        match direction {
            Direction::Asc => "ascending",
            Direction::Desc => "descending",
        }
    }
}

pub fn sort_label(
    label: &str,
    key: ScorerSort,
    active: Option<ScorerSort>,
    direction: Direction,
) -> String {
    let state = if active != Some(key) {
        "not sorted, sort ascending"
    } else {
        match direction {
            Direction::Asc => "sorted ascending, sort descending",
            Direction::Desc => "sorted descending, sort ascending",
        }
    };
    format!("{label}, {state}")
}

pub fn visible_scorers(
    scorers: &ScorerMap,
    search: &str,
    source: &str,
    sort: Option<ScorerSort>,
    direction: Direction,
) -> Vec<(String, ScorerEntry)> {
    let term = search.to_lowercase();
    let mut rows = scorers
        .iter()
        .filter(|(id, scorer)| {
            let config = &scorer.scorer.config;
            let matches_search = term.is_empty()
                || config.id.to_lowercase().contains(&term)
                || config
                    .name
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&term)
                || config.description.to_lowercase().contains(&term);
            (source == "all" || source.is_empty() || scorer.source == source)
                && matches_search
                && !id.is_empty()
        })
        .map(|(id, scorer)| (id.clone(), scorer.clone()))
        .collect::<Vec<_>>();
    if let Some(sort) = sort {
        rows.sort_by(|(left_id, left), (right_id, right)| {
            let ordering = match sort {
                ScorerSort::Name => scorer_name(left_id, left).cmp(&scorer_name(right_id, right)),
                ScorerSort::Source => left.source.cmp(&right.source),
                ScorerSort::Agents => left.agent_ids.len().cmp(&right.agent_ids.len()),
                ScorerSort::Workflows => left.workflow_ids.len().cmp(&right.workflow_ids.len()),
            };
            let ordering = ordering.then_with(|| left_id.cmp(right_id));
            match direction {
                Direction::Asc => ordering,
                Direction::Desc => ordering.reverse(),
            }
        });
    }
    rows
}

pub fn next_scorer_sort(
    column: ScorerSort,
    active: Option<ScorerSort>,
    direction: Direction,
) -> (ScorerSort, Direction) {
    let direction = if active == Some(column) {
        direction.toggle()
    } else {
        Direction::Asc
    };
    (column, direction)
}

pub fn scorer_name<'a>(id: &'a str, scorer: &'a ScorerEntry) -> &'a str {
    scorer
        .scorer
        .config
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(id)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScoreSort {
    #[default]
    Date,
    Score,
}

impl ScoreSort {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("score") => Self::Score,
            _ => Self::Date,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Score => "score",
        }
    }
}

pub fn sorted_scores(rows: &mut [ScoreRow], sort: ScoreSort, direction: Direction) {
    rows.sort_by(|left, right| {
        let ordering = match sort {
            ScoreSort::Date => left.created_at.cmp(&right.created_at),
            ScoreSort::Score => {
                let left_score = numeric_score(&left.score);
                let right_score = numeric_score(&right.score);
                match (left_score.is_nan(), right_score.is_nan()) {
                    (true, true) => return left.id.cmp(&right.id),
                    (true, false) => return Ordering::Greater,
                    (false, true) => return Ordering::Less,
                    (false, false) => left_score
                        .partial_cmp(&right_score)
                        .unwrap_or(Ordering::Equal),
                }
            }
        };
        let ordering = match direction {
            Direction::Asc => ordering,
            Direction::Desc => ordering.reverse(),
        };
        ordering.then_with(|| left.id.cmp(&right.id))
    });
}

pub fn numeric_score(value: &serde_json::Value) -> f64 {
    value.as_f64().unwrap_or(f64::NAN)
}

pub fn merge_score_page(rows: &mut Vec<ScoreRow>, incoming: Vec<ScoreRow>) {
    for row in incoming {
        if let Some(existing) = rows.iter_mut().find(|existing| existing.id == row.id) {
            *existing = row;
        } else {
            rows.push(row);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScorerForm {
    pub name: String,
    pub description: String,
    pub provider: String,
    pub model: String,
    pub instructions: String,
    pub min: String,
    pub max: String,
    pub ratio: bool,
    pub rate: String,
}

impl ScorerForm {
    pub fn new() -> Self {
        Self {
            min: "0".to_owned(),
            max: "1".to_owned(),
            rate: "0.5".to_owned(),
            ..Self::default()
        }
    }

    pub fn errors(&self) -> Vec<(&'static str, &'static str)> {
        let mut errors = Vec::new();
        if self.name.trim().is_empty() {
            errors.push(("name", VALIDATION_NAME_REQUIRED));
        } else if self.name.chars().count() > MAX_NAME_LENGTH {
            errors.push(("name", VALIDATION_NAME_TOO_LONG));
        }
        if self.description.chars().count() > MAX_DESCRIPTION_LENGTH {
            errors.push(("description", VALIDATION_DESCRIPTION_TOO_LONG));
        }
        if self.provider.trim().is_empty() {
            errors.push(("provider", VALIDATION_PROVIDER_REQUIRED));
        }
        if self.model.trim().is_empty() {
            errors.push(("model", VALIDATION_MODEL_REQUIRED));
        }
        if self.instructions.trim().is_empty() {
            errors.push(("instructions", VALIDATION_INSTRUCTIONS_REQUIRED));
        }
        match (self.number(&self.min), self.number(&self.max)) {
            (Some(min), Some(max)) if min.is_finite() && max.is_finite() && min <= max => {}
            _ => errors.push(("min", VALIDATION_SCORE_RANGE_INVALID)),
        }
        if self.ratio
            && !self
                .number(&self.rate)
                .is_some_and(|rate| rate.is_finite() && (0.0..=1.0).contains(&rate))
        {
            errors.push(("rate", VALIDATION_SAMPLING_RATE_INVALID));
        }
        errors
    }

    pub fn number(value: &str) -> Option<f64> {
        value.parse::<f64>().ok()
    }

    pub fn payload(&self) -> super::api::ScorerPayload {
        let rate = self.number(&self.rate);
        super::api::ScorerPayload {
            name: self.name.clone(),
            description: Some(self.description.clone()),
            scorer_type: "llm-judge".to_owned(),
            model: super::models::ModelConfig {
                provider: self.provider.clone(),
                name: self.model.clone(),
            },
            instructions: (!self.instructions.is_empty()).then(|| self.instructions.clone()),
            score_range: super::models::ScoreRange {
                min: Self::number(&self.min).unwrap_or_default(),
                max: Self::number(&self.max).unwrap_or_default(),
            },
            default_sampling: if self.ratio {
                rate.map_or(super::models::Sampling::None, |rate| {
                    super::models::Sampling::Ratio { rate }
                })
            } else {
                super::models::Sampling::None
            },
        }
    }
}

thread_local! {
    static FLASH: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn set_flash(message: &'static str) {
    FLASH.with(|flash| *flash.borrow_mut() = Some(message.to_owned()));
}

pub fn take_flash() -> Option<String> {
    FLASH.with(|flash| flash.borrow_mut().take())
}

pub fn scorer_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    for character in name.chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(character);
            separator = false;
        } else {
            separator = true;
        }
    }
    slug
}

pub fn focus(element_id: &str) {
    if let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(element_id))
        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
    {
        let _ = element.focus();
    }
}

#[component]
pub fn PageTitle(id: &'static str, title: String) -> Element {
    rsx! {
        h1 {
            id,
            tabindex: -1,
            onmounted: move |_| focus(id),
            "{title}"
        }
    }
}

#[component]
pub fn ResourceError(
    error: ClientError,
    resource: &'static str,
    onretry: EventHandler<()>,
) -> Element {
    let (title, message) = match error.status() {
        Some(401) => (
            TITLE_SESSION_EXPIRED,
            "Your session has expired. Please log in again to continue.".to_owned(),
        ),
        Some(403) => (
            TITLE_PERMISSION_DENIED,
            format!(
                "You don't have permission to access {resource}. Contact your administrator for access."
            ),
        ),
        _ if resource == "scorers" => (TITLE_LOAD_SCORERS_FAILED, error.to_string()),
        _ => (TITLE_LOAD_FAILED, error.to_string()),
    };
    rsx! {
        section { class: "s15-state", role: "alert",
            h2 { "{title}" }
            p { "{message}" }
            if error.status() == Some(401) {
                a { class: "s15-button", href: "/dioxus/signin", "Log in" }
            }
            button { r#type: "button", onclick: move |_| onretry.call(()), "Retry" }
        }
    }
}

#[component]
pub fn ManagementGate(packages: SystemPackages, children: Element) -> Element {
    if packages.cms_enabled {
        children
    } else {
        rsx! {
            section { class: "s15-state", role: "alert",
                h2 { "Scorer management is unavailable" }
                p { "The server has disabled stored scorer management." }
            }
        }
    }
}

#[component]
pub fn Notice(message: String, #[props(default)] error: bool) -> Element {
    rsx! {
        p {
            class: if error { "s15-notice s15-error" } else { "s15-notice" },
            role: if error { "alert" } else { "status" },
            "{message}"
        }
    }
}

#[component]
pub fn EmptyFilters(onclear: EventHandler<()>) -> Element {
    rsx! {
        div { class: "s15-state",
            p { "{EMPTY_NO_MATCH}" }
            button { r#type: "button", onclick: move |_| onclear.call(()), "Clear filters" }
        }
    }
}

#[component]
pub fn FieldError(field: &'static str, errors: Vec<(&'static str, &'static str)>) -> Element {
    let message = errors
        .iter()
        .find(|(name, _)| *name == field)
        .map(|(_, message)| *message);
    rsx! {
        if let Some(message) = message {
            p { id: "{field}-error", class: "s15-field-error", role: "alert", "{message}" }
        }
    }
}

pub fn invalid(field: &str, errors: &[(&'static str, &'static str)]) -> bool {
    errors.iter().any(|(name, _)| *name == field)
}

pub fn form_summary(errors: &[(&'static str, &'static str)]) -> Option<&'static str> {
    (!errors.is_empty()).then_some(VALIDATION_FORM_SUMMARY)
}

#[cfg(test)]
mod tests {
    use dioxus::core::{DynamicNode, NoOpMutations, TemplateNode};
    use serde_json::json;

    use super::super::models::{Scorer, ScorerConfig};
    use super::*;

    #[derive(Clone, PartialEq, Props)]
    struct ManagementGateProps {
        cms_enabled: bool,
    }

    #[component]
    fn ManagementGateFixture(props: ManagementGateProps) -> Element {
        let packages: SystemPackages =
            serde_json::from_value(json!({"cmsEnabled": props.cms_enabled}))
                .unwrap_or(SystemPackages { cms_enabled: false });
        ManagementGate {
            packages,
            children: rsx! { button { "Create scorer" } },
        }
    }

    fn management_gate_text(cms_enabled: bool) -> Vec<String> {
        let mut dom =
            VirtualDom::new_with_props(ManagementGateFixture, ManagementGateProps { cms_enabled });
        dom.rebuild(&mut NoOpMutations);
        let root = dom.base_scope().root_node();
        let mut nodes: Vec<_> = root
            .template
            .roots
            .iter()
            .map(|node| (root, node))
            .collect();
        let mut text = Vec::new();
        while let Some((vnode, node)) = nodes.pop() {
            match node {
                TemplateNode::Text { text: value } => text.push((*value).to_owned()),
                TemplateNode::Element { children, .. } => {
                    nodes.extend(children.iter().map(|child| (vnode, child)));
                }
                TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                    DynamicNode::Text(value) => text.push(value.value.clone()),
                    DynamicNode::Placeholder(_) => {}
                    DynamicNode::Fragment(fragment) => {
                        nodes.extend(fragment.iter().flat_map(|child| {
                            child.template.roots.iter().map(move |node| (child, node))
                        }))
                    }
                    DynamicNode::Component(component) => {
                        if let Some(child) = component.mounted_scope(*id, vnode, &dom) {
                            let child = child.root_node();
                            nodes.extend(child.template.roots.iter().map(|node| (child, node)));
                        }
                    }
                },
            }
        }
        text
    }

    #[test]
    fn payload_preserves_an_intentionally_cleared_description() {
        let form = ScorerForm {
            name: "Tone".to_owned(),
            provider: "openai".to_owned(),
            model: "gpt".to_owned(),
            instructions: "Judge tone".to_owned(),
            ..ScorerForm::new()
        };
        assert_eq!(form.payload().description.as_deref(), Some(""));
    }

    #[test]
    fn management_gate_follows_server_cms_flag() {
        let enabled = management_gate_text(true);
        assert!(enabled.iter().any(|text| text == "Create scorer"));
        assert!(!enabled.iter().any(|text| text.contains("unavailable")));
        let disabled = management_gate_text(false);
        assert!(!disabled.iter().any(|text| text == "Create scorer"));
        assert!(
            disabled
                .iter()
                .any(|text| text == "Scorer management is unavailable")
        );
    }

    fn entry(id: &str, name: Option<&str>, source: &str, agents: usize) -> ScorerEntry {
        ScorerEntry {
            scorer: Scorer {
                config: ScorerConfig {
                    id: id.to_owned(),
                    name: name.map(str::to_owned),
                    description: String::new(),
                    scorer_type: None,
                },
            },
            sampling: None,
            agent_ids: (0..agents).map(|index| index.to_string()).collect(),
            agent_names: vec![],
            workflow_ids: vec![],
            is_registered: false,
            source: source.to_owned(),
        }
    }

    #[test]
    fn filters_by_name_id_and_source_then_sorts() {
        let scorers = ScorerMap::from([
            (
                "quality".to_owned(),
                entry("quality", Some("Quality"), "code", 2),
            ),
            (
                "tone".to_owned(),
                entry("tone", Some("Tone judge"), "stored", 1),
            ),
        ]);
        let rows = visible_scorers(
            &scorers,
            "TONE",
            "all",
            Some(ScorerSort::Name),
            Direction::Asc,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "tone");
        let rows = visible_scorers(
            &scorers,
            "",
            "stored",
            Some(ScorerSort::Agents),
            Direction::Desc,
        );
        assert_eq!(rows[0].0, "tone");
        let rows = visible_scorers(
            &scorers,
            "",
            "all",
            Some(ScorerSort::Agents),
            Direction::Desc,
        );
        assert_eq!(rows[0].0, "quality");
    }

    #[test]
    fn missing_sort_preserves_insertion_order_and_ignores_direction() {
        let scorers = ScorerMap::from([
            ("z-id".to_owned(), entry("z-id", Some("Alpha"), "code", 0)),
            ("a-id".to_owned(), entry("a-id", Some("Zulu"), "stored", 0)),
        ]);
        assert_eq!(ScorerSort::parse(None), ScorerSort::Name);
        assert_eq!(ScorerSort::parse(Some("unknown")), ScorerSort::Name);
        assert_eq!(ScorerSort::parse_option(None), None);
        assert_eq!(ScorerSort::parse_option(Some("unknown")), None);
        for direction in [Direction::Asc, Direction::Desc] {
            let rows = visible_scorers(&scorers, "", "all", None, direction);
            assert_eq!(
                rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
                ["z-id", "a-id"]
            );
        }
        let rows = visible_scorers(&scorers, "", "all", Some(ScorerSort::Name), Direction::Asc);
        assert_eq!(
            rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
            ["z-id", "a-id"]
        );
        let rows = visible_scorers(&scorers, "", "all", Some(ScorerSort::Name), Direction::Desc);
        assert_eq!(
            rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
            ["a-id", "z-id"]
        );
    }

    #[test]
    fn first_name_click_sorts_ascending_and_second_descending() {
        let scorers = ScorerMap::from([
            ("z-id".to_owned(), entry("z-id", Some("Alpha"), "code", 0)),
            ("a-id".to_owned(), entry("a-id", Some("Zulu"), "stored", 0)),
        ]);
        let (column, direction) =
            next_scorer_sort(ScorerSort::Name, Some(ScorerSort::Name), Direction::Desc);
        assert_eq!((column, direction), (ScorerSort::Name, Direction::Asc));
        let rows = visible_scorers(&scorers, "", "all", Some(column), direction);
        assert_eq!(
            rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
            ["z-id", "a-id"]
        );
        let (column, direction) =
            next_scorer_sort(ScorerSort::Name, Some(ScorerSort::Name), direction);
        assert_eq!((column, direction), (ScorerSort::Name, Direction::Desc));
        let rows = visible_scorers(&scorers, "", "all", Some(column), direction);
        assert_eq!(
            rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
            ["a-id", "z-id"]
        );
    }

    #[test]
    fn sort_accessibility_label_cycles() {
        assert_eq!(
            sort_label(
                "Name",
                ScorerSort::Name,
                Some(ScorerSort::Name),
                Direction::Asc
            ),
            "Name, sorted ascending, sort descending"
        );
        assert_eq!(
            sort_label(
                "Name",
                ScorerSort::Name,
                Some(ScorerSort::Name),
                Direction::Desc
            ),
            "Name, sorted descending, sort ascending"
        );
        assert_eq!(
            sort_label("Name", ScorerSort::Name, None, Direction::Asc),
            "Name, not sorted, sort ascending"
        );
    }

    #[test]
    fn score_sort_accessibility_tracks_the_selected_column() {
        assert_eq!(
            score_sort_label("Score", ScoreSort::Score, ScoreSort::Date, Direction::Asc),
            "Score, not sorted, sort ascending"
        );
        assert_eq!(
            score_sort_label("Score", ScoreSort::Score, ScoreSort::Score, Direction::Desc),
            "Score, sorted descending, sort ascending"
        );
        assert_eq!(
            aria_sort(ScoreSort::Date, ScoreSort::Score, Direction::Asc),
            "none"
        );
        assert_eq!(
            aria_sort(ScoreSort::Score, ScoreSort::Score, Direction::Desc),
            "descending"
        );
    }

    #[test]
    fn validation_and_payload_match_consumer_contract() {
        let form = ScorerForm::new();
        assert_eq!(form.errors().len(), 4);
        let mut form = ScorerForm {
            name: "Tone judge".to_owned(),
            provider: "openai".to_owned(),
            model: "gpt-5-mini".to_owned(),
            instructions: "Rate tone".to_owned(),
            ratio: true,
            rate: "0.5".to_owned(),
            min: "0".to_owned(),
            max: "1".to_owned(),
            ..ScorerForm::new()
        };
        assert!(form.errors().is_empty());
        let payload = form.payload();
        assert_eq!(payload.score_range.min, 0.0);
        assert_eq!(payload.score_range.max, 1.0);
        assert_eq!(
            payload.default_sampling,
            super::super::models::Sampling::Ratio { rate: 0.5 }
        );
        form.min = "5".to_owned();
        assert!(
            form.errors()
                .contains(&("min", VALIDATION_SCORE_RANGE_INVALID))
        );
        form.min = "0".to_owned();
        form.rate = "not-a-number".to_owned();
        assert!(
            form.errors()
                .contains(&("rate", VALIDATION_SAMPLING_RATE_INVALID))
        );
        form.rate = "1.5".to_owned();
        assert!(
            form.errors()
                .contains(&("rate", VALIDATION_SAMPLING_RATE_INVALID))
        );
        form.rate = "0.5".to_owned();
        form.min = "NaN".to_owned();
        assert!(
            form.errors()
                .contains(&("min", VALIDATION_SCORE_RANGE_INVALID))
        );
    }

    #[test]
    fn slug_matches_upstream_ascii_rules() {
        assert_eq!(scorer_slug(" Tone  Judge! "), "tone-judge");
        assert_eq!(scorer_slug("a__b--c"), "a-b-c");
        assert_eq!(scorer_slug("!!!"), "");
    }

    #[test]
    fn search_includes_description() {
        let mut scorer = entry("quality", Some("Quality"), "code", 0);
        scorer.scorer.config.description = "Detects subtle tone problems".to_owned();
        let scorers = ScorerMap::from([("quality".to_owned(), scorer)]);
        let rows = visible_scorers(
            &scorers,
            "SUBTLE",
            "all",
            Some(ScorerSort::Name),
            Direction::Asc,
        );
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn non_numeric_scores_sort_last_with_id_tiebreak_in_both_directions() {
        let row = |id: &str, score: serde_json::Value| ScoreRow {
            id: id.to_owned(),
            score,
            ..ScoreRow::default()
        };
        for direction in [Direction::Asc, Direction::Desc] {
            let mut rows = vec![
                row("nan-z", json!(null)),
                row("number", json!(2)),
                row("nan-a", json!("not numeric")),
            ];
            sorted_scores(&mut rows, ScoreSort::Score, direction);
            assert_eq!(
                rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
                ["number", "nan-a", "nan-z"]
            );
        }
    }

    #[test]
    fn score_pages_deduplicate_by_id() {
        let first = ScoreRow {
            id: "one".to_owned(),
            score: json!(1),
            ..ScoreRow::default()
        };
        let updated = ScoreRow {
            id: "one".to_owned(),
            score: json!(2),
            ..ScoreRow::default()
        };
        let second = ScoreRow {
            id: "two".to_owned(),
            ..ScoreRow::default()
        };
        let mut rows = vec![first];
        merge_score_page(&mut rows, vec![updated, second]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].score, json!(2));
    }
}
