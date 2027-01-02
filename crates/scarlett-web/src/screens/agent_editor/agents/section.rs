use super::model::Draft;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Information,
    Instructions,
    Tools,
    Agents,
    Scorers,
    Workflows,
    Skills,
    Memory,
    Variables,
}

impl Section {
    pub(crate) const ALL: [Self; 9] = [
        Self::Information,
        Self::Instructions,
        Self::Tools,
        Self::Agents,
        Self::Scorers,
        Self::Workflows,
        Self::Skills,
        Self::Memory,
        Self::Variables,
    ];

    pub(crate) fn parse(segments: &[String]) -> Option<Self> {
        match segments {
            [] => Some(Self::Information),
            [only] => Self::ALL
                .into_iter()
                .find(|section| section.slug() == only && !only.is_empty()),
            _ => None,
        }
    }

    pub(crate) fn segments(self) -> Vec<String> {
        if self == Self::Information {
            Vec::new()
        } else {
            vec![self.slug().to_owned()]
        }
    }

    pub(crate) const fn slug(self) -> &'static str {
        match self {
            Self::Information => "",
            Self::Instructions => "instruction-blocks",
            Self::Tools => "tools",
            Self::Agents => "agents",
            Self::Scorers => "scorers",
            Self::Workflows => "workflows",
            Self::Skills => "skills",
            Self::Memory => "memory",
            Self::Variables => "variables",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Information => "Identity",
            Self::Instructions => "Instructions",
            Self::Tools => "Tools",
            Self::Agents => "Agents",
            Self::Scorers => "Scorers",
            Self::Workflows => "Workflows",
            Self::Skills => "Skills",
            Self::Memory => "Memory",
            Self::Variables => "Variables",
        }
    }

    pub(crate) fn previous(self) -> Option<Self> {
        let index = Self::ALL.iter().position(|section| *section == self)?;
        index
            .checked_sub(1)
            .and_then(|index| Self::ALL.get(index).copied())
    }

    pub(crate) fn next(self) -> Option<Self> {
        let index = Self::ALL.iter().position(|section| *section == self)?;
        Self::ALL.get(index + 1).copied()
    }

    pub(crate) fn is_done(self, draft: &Draft) -> bool {
        match self {
            Self::Information => {
                !draft.name.trim().is_empty()
                    && !draft.model.provider.is_empty()
                    && !draft.model.name.is_empty()
            }
            Self::Instructions => draft.has_instructions(),
            _ => true,
        }
    }

    pub(crate) fn required_done(draft: &Draft) -> bool {
        [Self::Information, Self::Instructions]
            .into_iter()
            .all(|section| section.is_done(draft))
    }

    pub(crate) fn summary(self, draft: &Draft) -> String {
        let counted = |count: usize, one: &str| match count {
            0 => "None selected".to_owned(),
            1 => format!("1 {one}"),
            count => format!("{count} {one}s"),
        };
        match self {
            Self::Information if self.is_done(draft) => draft.name.clone(),
            Self::Information => "Required".into(),
            Self::Instructions if !self.is_done(draft) => "Required".into(),
            Self::Instructions => counted(draft.blocks.len(), "block"),
            Self::Tools => counted(
                draft.tools.len()
                    + draft.integration_tools.len()
                    + draft
                        .mcp_clients
                        .iter()
                        .map(|client| client.selected.len())
                        .sum::<usize>(),
                "tool",
            ),
            Self::Agents => counted(draft.agents.len(), "agent"),
            Self::Scorers => counted(draft.scorers.len(), "scorer"),
            Self::Workflows => counted(draft.workflows.len(), "workflow"),
            Self::Skills => counted(draft.skills.len(), "skill"),
            Self::Memory if draft.memory.enabled || draft.memory_ref.is_some() => "Enabled".into(),
            Self::Memory => "Disabled".into(),
            Self::Variables => match draft
                .variables
                .iter()
                .filter(|variable| !variable.name.trim().is_empty())
                .count()
            {
                0 => "None defined".into(),
                count => counted(count, "variable"),
            },
        }
    }
}
