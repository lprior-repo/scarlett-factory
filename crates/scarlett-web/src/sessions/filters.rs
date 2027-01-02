use dioxus::prelude::*;

pub(super) trait FilterChoice: Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    fn wire(self) -> &'static str;
    fn label(self) -> &'static str;
    fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|choice| choice.wire() == value)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum SortKey {
    #[default]
    Activity,
    Updated,
    Created,
}

impl FilterChoice for SortKey {
    const ALL: &'static [Self] = &[Self::Activity, Self::Updated, Self::Created];
    fn wire(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Updated => "updated",
            Self::Created => "created",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Updated => "Last updated",
            Self::Created => "Created",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum GroupBy {
    Board,
    Status,
    Owner,
    #[default]
    Ungrouped,
}

impl FilterChoice for GroupBy {
    const ALL: &'static [Self] = &[Self::Board, Self::Status, Self::Owner, Self::Ungrouped];
    fn wire(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Status => "status",
            Self::Owner => "owner",
            Self::Ungrouped => "none",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Board => "Board",
            Self::Status => "Status",
            Self::Owner => "Owner",
            Self::Ungrouped => "No grouping",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum OwnerScope {
    #[default]
    Everyone,
    Mine,
}

impl FilterChoice for OwnerScope {
    const ALL: &'static [Self] = &[Self::Everyone, Self::Mine];
    fn wire(self) -> &'static str {
        match self {
            Self::Everyone => "all",
            Self::Mine => "mine",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Everyone => "Everyone",
            Self::Mine => "Mine",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum StatusFilter {
    #[default]
    Any,
    Waiting,
    Working,
    Initializing,
    Idle,
    Done,
}

impl FilterChoice for StatusFilter {
    const ALL: &'static [Self] = &[
        Self::Any,
        Self::Waiting,
        Self::Working,
        Self::Initializing,
        Self::Idle,
        Self::Done,
    ];
    fn wire(self) -> &'static str {
        match self {
            Self::Any => "all",
            Self::Waiting => "waiting",
            Self::Working => "working",
            Self::Initializing => "initializing",
            Self::Idle => "idle",
            Self::Done => "done",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Any => "Any status",
            Self::Waiting => "Waiting",
            Self::Working => "Working",
            Self::Initializing => "Initializing",
            Self::Idle => "Idle",
            Self::Done => "Done",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct SessionQuery {
    pub(super) sort: SortKey,
    pub(super) group_by: GroupBy,
    pub(super) owner: OwnerScope,
    pub(super) status: StatusFilter,
}

pub(super) fn choice_select<T: FilterChoice>(
    test_id: &'static str,
    label: &'static str,
    current: T,
    on_change: EventHandler<T>,
) -> Element {
    let options: Vec<Element> = T::ALL
        .iter()
        .map(|choice| {
            let choice = *choice;
            rsx! {
                option { value: "{choice.wire()}", selected: choice == current, "{choice.label()}" }
            }
        })
        .collect();
    rsx! {
        label { class: "session-filter",
            span { "{label}" }
            select {
                "data-testid": test_id,
                onchange: move |event: FormEvent| {
                    if let Some(choice) = T::parse(&event.value()) {
                        on_change.call(choice);
                    }
                },
                {options.into_iter()}
            }
        }
    }
}

pub(super) fn filter_controls(mut filters: Signal<SessionQuery>) -> Element {
    let query = filters();
    rsx! {
        div { class: "session-filters", role: "group", "aria-label": "Session filters",
            {choice_select("session-filter-sort", "Sort", query.sort, EventHandler::new(move |sort: SortKey| {
                filters.with_mut(|query| query.sort = sort);
            }))}
            {choice_select("session-filter-group", "Group", query.group_by, EventHandler::new(move |group_by: GroupBy| {
                filters.with_mut(|query| query.group_by = group_by);
            }))}
            {choice_select("session-filter-owner", "Owner", query.owner, EventHandler::new(move |owner: OwnerScope| {
                filters.with_mut(|query| query.owner = owner);
            }))}
            {choice_select("session-filter-status", "Status", query.status, EventHandler::new(move |status: StatusFilter| {
                filters.with_mut(|query| query.status = status);
            }))}
            button {
                r#type: "button",
                "data-testid": "session-filter-reset",
                disabled: query == SessionQuery::default(),
                onclick: move |_| filters.set(SessionQuery::default()),
                "Reset filters"
            }
        }
    }
}
