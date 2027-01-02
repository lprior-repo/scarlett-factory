#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Mcp,
    Prompt,
    Scorer,
}

impl Kind {
    pub(super) const ALL: [Self; 3] = [Self::Mcp, Self::Prompt, Self::Scorer];

    pub(super) const fn stored_resource(
        self,
    ) -> super::super::parity::mastra::stored_scope::StoredResource {
        match self {
            Self::Mcp => super::super::parity::mastra::stored_scope::StoredResource::McpClients,
            Self::Prompt => {
                super::super::parity::mastra::stored_scope::StoredResource::PromptBlocks
            }
            Self::Scorer => super::super::parity::mastra::stored_scope::StoredResource::Scorers,
        }
    }

    pub(super) fn from_path(path: &str) -> Option<(Self, &str)> {
        Self::ALL.into_iter().find_map(|kind| {
            path.strip_prefix(kind.root())
                .filter(|tail| tail.is_empty() || tail.starts_with('/'))
                .map(|tail| (kind, tail))
        })
    }

    pub(super) const fn root(self) -> &'static str {
        match self {
            Self::Mcp => "/api/stored/mcp-clients",
            Self::Prompt => "/api/stored/prompt-blocks",
            Self::Scorer => "/api/stored/scorers",
        }
    }

    pub(super) const fn table(self) -> &'static str {
        match self {
            Self::Mcp => "scarlett_mcp_clients",
            Self::Prompt => "scarlett_prompt_blocks",
            Self::Scorer => "scarlett_scorer_definitions",
        }
    }

    pub(super) const fn versions(self) -> &'static str {
        match self {
            Self::Mcp => "scarlett_mcp_client_versions",
            Self::Prompt => "scarlett_prompt_block_versions",
            Self::Scorer => "scarlett_scorer_definition_versions",
        }
    }

    pub(super) const fn parent_column(self) -> &'static str {
        match self {
            Self::Mcp => "mcpClientId",
            Self::Prompt => "blockId",
            Self::Scorer => "scorerDefinitionId",
        }
    }

    pub(super) const fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Mcp => &["name", "description", "servers"],
            Self::Prompt => &[
                "name",
                "description",
                "content",
                "rules",
                "requestContextSchema",
            ],
            Self::Scorer => &[
                "name",
                "description",
                "type",
                "model",
                "instructions",
                "scoreRange",
                "presetConfig",
                "defaultSampling",
            ],
        }
    }

    pub(super) const fn snapshot_fields(self) -> &'static [&'static str] {
        match self {
            Self::Prompt => &["name", "description", "content", "rules"],
            Self::Mcp | Self::Scorer => self.fields(),
        }
    }

    pub(super) const fn collection_key(self) -> &'static str {
        match self {
            Self::Mcp => "mcpClients",
            Self::Prompt => "promptBlocks",
            Self::Scorer => "scorerDefinitions",
        }
    }

    pub(super) const fn title(self) -> &'static str {
        match self {
            Self::Mcp => "MCP client",
            Self::Prompt => "Prompt block",
            Self::Scorer => "Scorer definition",
        }
    }

    pub(super) const fn noun(self) -> &'static str {
        match self {
            Self::Mcp => "MCP client",
            Self::Prompt => "prompt block",
            Self::Scorer => "scorer definition",
        }
    }

    pub(super) const fn version_title(self) -> &'static str {
        match self {
            Self::Mcp => "MCP client",
            Self::Prompt => "Prompt block",
            Self::Scorer => "Scorer",
        }
    }

    pub(super) const fn version_noun(self) -> &'static str {
        match self {
            Self::Mcp => "MCP client",
            Self::Prompt => "prompt block",
            Self::Scorer => "scorer",
        }
    }

    pub(super) const fn list_default_status(self) -> Option<&'static str> {
        match self {
            Self::Mcp | Self::Scorer => Some("published"),
            Self::Prompt => None,
        }
    }
}
